//! Shared file-entry representation and NTFS path reconstruction.
//!
//! Entries contain the NTFS file-reference numbers needed to reconstruct paths
//! from the parent-reference graph returned by the MFT enumerator.

use std::{
    collections::HashMap,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub is_directory: bool,
    pub file_reference: u64,
    pub parent_reference: u64,
}

/// Formats a byte count using binary units for display in the result list.
pub fn format_file_size(size: Option<u64>) -> String {
    let Some(size) = size else {
        return "—".to_owned();
    };

    let units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{size} {}", units[unit])
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

/// Formats a modification time as an unambiguous UTC timestamp.
pub fn format_modified_time(modified: Option<SystemTime>) -> String {
    let Some(seconds) = modified
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
    else {
        return "—".to_owned();
    };

    let days = (seconds / 86_400) as i64;
    let day_seconds = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = day_seconds / 3_600;
    let minute = day_seconds % 3_600 / 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted_days = days + 719_468;
    let era = if shifted_days >= 0 {
        shifted_days
    } else {
        shifted_days - 146_096
    } / 146_097;
    let day_of_era = shifted_days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    (year, month, day)
}

/// Reconstructs full Windows paths from NTFS file and parent references.
pub fn build_paths(mut entries: Vec<FileEntry>, volume: &str) -> Vec<FileEntry> {
    let parents = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.file_reference, index))
        .collect::<HashMap<_, _>>();
    let mut resolved = HashMap::<u64, String>::with_capacity(entries.len());
    let mut visited = vec![0usize; entries.len()];
    let mut chain = Vec::new();

    for index in 0..entries.len() {
        let reference = entries[index].file_reference;
        if let Some(path) = resolved.get(&reference) {
            entries[index].path = path.clone();
            continue;
        }

        chain.clear();
        let generation = index + 1;
        let mut current = reference;
        while current != 5 && !resolved.contains_key(&current) {
            let Some(&parent_index) = parents.get(&current) else {
                break;
            };
            if visited[parent_index] == generation {
                break;
            }
            visited[parent_index] = generation;
            chain.push(parent_index);
            current = entries[parent_index].parent_reference;
        }
        let mut path = resolved
            .get(&current)
            .cloned()
            .unwrap_or_else(|| volume.to_owned());
        for parent_index in chain.iter().rev().copied() {
            let entry = &entries[parent_index];
            if !entry.name.is_empty() {
                path.push('\\');
                path.push_str(&entry.name);
            }
            resolved.insert(entry.file_reference, path.clone());
        }
        entries[index].path = resolved
            .get(&reference)
            .cloned()
            .unwrap_or_else(|| volume.to_owned());
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::{build_paths, format_file_size, format_modified_time, FileEntry};
    use std::time::{Duration, UNIX_EPOCH};

    fn entry(name: &str, file_reference: u64, parent_reference: u64) -> FileEntry {
        FileEntry {
            name: name.to_owned(),
            path: String::new(),
            size: None,
            modified: None,
            is_directory: true,
            file_reference,
            parent_reference,
        }
    }

    #[test]
    fn formats_file_sizes_in_binary_units() {
        assert_eq!(format_file_size(Some(0)), "0 B");
        assert_eq!(format_file_size(Some(1536)), "1.5 KiB");
        assert_eq!(format_file_size(None), "—");
    }

    #[test]
    fn formats_modification_times_in_utc() {
        assert_eq!(
            format_modified_time(Some(UNIX_EPOCH + Duration::from_secs(0))),
            "1970-01-01 00:00 UTC"
        );
    }

    #[test]
    fn reconstructs_paths_when_mft_records_are_out_of_order() {
        let entries = vec![entry("file.txt", 11, 10), entry("Documents", 10, 5)];
        let entries = build_paths(entries, "C:");

        assert_eq!(entries[0].path, "C:\\Documents\\file.txt");
        assert_eq!(entries[1].path, "C:\\Documents");
    }
}
