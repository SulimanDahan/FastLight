//! Shared file-entry representation and NTFS path reconstruction.
//!
//! Entries contain the NTFS file-reference numbers needed to reconstruct paths
//! from the parent-reference graph returned by the MFT enumerator.

use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub size: Option<u64>,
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
    use super::{build_paths, format_file_size, FileEntry};

    fn entry(name: &str, file_reference: u64, parent_reference: u64) -> FileEntry {
        FileEntry {
            name: name.to_owned(),
            path: String::new(),
            size: None,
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
    fn reconstructs_paths_when_mft_records_are_out_of_order() {
        let entries = vec![entry("file.txt", 11, 10), entry("Documents", 10, 5)];
        let entries = build_paths(entries, "C:");

        assert_eq!(entries[0].path, "C:\\Documents\\file.txt");
        assert_eq!(entries[1].path, "C:\\Documents");
    }
}
