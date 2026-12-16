#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub file_reference: u64,
    pub parent_reference: u64,
}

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
