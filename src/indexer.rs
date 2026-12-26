//! Shared file-entry representation and NTFS path reconstruction.
//!
//! Entries contain the NTFS file-reference numbers needed to reconstruct paths
//! from the parent-reference graph returned by the MFT enumerator.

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
        .map(|entry| {
            (
                entry.file_reference,
                (entry.name.clone(), entry.parent_reference),
            )
        })
        .collect::<std::collections::HashMap<_, _>>();
    let mut resolved = std::collections::HashMap::<u64, String>::new();
    for entry in &mut entries {
        if let Some(path) = resolved.get(&entry.file_reference) {
            entry.path = path.clone();
            continue;
        }
        let mut chain = Vec::new();
        let mut current = entry.file_reference;
        let mut seen = std::collections::HashSet::new();
        while !resolved.contains_key(&current) && current != 5 && seen.insert(current) {
            let Some((name, parent)) = parents.get(&current) else {
                break;
            };
            chain.push((current, name.clone()));
            current = *parent;
        }
        let mut path = resolved
            .get(&current)
            .cloned()
            .unwrap_or_else(|| volume.to_owned());
        for (reference, name) in chain.into_iter().rev() {
            if !name.is_empty() {
                path.push('\\');
                path.push_str(&name);
            }
            resolved.insert(reference, path.clone());
        }
        entry.path = resolved
            .get(&entry.file_reference)
            .cloned()
            .unwrap_or_else(|| volume.to_owned());
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::format_file_size;

    #[test]
    fn formats_file_sizes_in_binary_units() {
        assert_eq!(format_file_size(Some(0)), "0 B");
        assert_eq!(format_file_size(Some(1536)), "1.5 KiB");
        assert_eq!(format_file_size(None), "—");
    }
}
