use crate::indexer::FileEntry;
use fst::{automaton::Str, Automaton, IntoStreamer, Map, MapBuilder, Streamer};
use std::collections::{BTreeMap, HashSet};

pub struct SearchIndex {
    entries: Vec<FileEntry>,
    trigrams: BTreeMap<String, Vec<usize>>,
    prefix_fst: Option<Map<Vec<u8>>>,
    fst_ids: Vec<usize>,
}

impl Default for SearchIndex {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            trigrams: BTreeMap::new(),
            prefix_fst: None,
            fst_ids: Vec::new(),
        }
    }
}

impl SearchIndex {
    pub fn replace(&mut self, entries: Vec<FileEntry>) {
        self.entries = entries;
        self.trigrams.clear();
        let mut keys = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let mut key = normalize(&entry.name).into_bytes();
                key.push(0);
                key.extend_from_slice(&(index as u64).to_be_bytes());
                (key, index)
            })
            .collect::<Vec<_>>();
        keys.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut fst_bytes = Vec::new();
        let mut builder = MapBuilder::new(&mut fst_bytes).expect("in-memory FST builder");
        self.fst_ids.clear();
        for (key, index) in keys {
            builder
                .insert(key, self.fst_ids.len() as u64)
                .expect("sorted FST key");
            self.fst_ids.push(index);
        }
        builder.finish().expect("finish in-memory FST");
        self.prefix_fst = Map::new(fst_bytes).ok();
        for (index, entry) in self.entries.iter().enumerate() {
            let normalized = normalize(&entry.name);
            for gram in normalized.chars().collect::<Vec<_>>().windows(3) {
                self.trigrams
                    .entry(gram.iter().copied().collect())
                    .or_default()
                    .push(index);
            }
        }
    }

    pub fn results(&self, query: &str, limit: usize) -> Vec<FileEntry> {
        let query = normalize(query.trim());
        if query.is_empty() {
            return Vec::new();
        }

        let mut candidates = if query.contains('*') || query.contains('?') {
            (0..self.entries.len()).collect::<Vec<_>>()
        } else if let Some(fst) = &self.prefix_fst {
            let automaton = Str::new(&query).starts_with();
            let mut stream = fst.search(automaton).into_stream();
            let mut matches = Vec::new();
            while let Some((_key, value)) = stream.next() {
                if let Some(index) = self.fst_ids.get(value as usize) {
                    matches.push(*index);
                }
            }
            let substring = self.trigram_candidates(&query);
            if query.chars().count() >= 3 {
                matches.extend(substring);
            } else {
                matches.extend(
                    (0..self.entries.len())
                        .filter(|index| normalize(&self.entries[*index].name).contains(&query)),
                );
            }
            matches
        } else if query.chars().count() >= 3 {
            self.trigram_candidates(&query)
        } else {
            (0..self.entries.len()).collect()
        };

        candidates.sort_unstable();
        candidates.dedup();
        candidates
            .into_iter()
            .filter_map(|index| {
                let entry = self.entries.get(index)?;
                let name = normalize(&entry.name);
                (wildcard_match(&query, &name)
                    || (!query.contains('*') && !query.contains('?') && name.contains(&query)))
                .then(|| entry.clone())
            })
            .take(limit)
            .collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn trigram_candidates(&self, query: &str) -> Vec<usize> {
        let grams = query
            .chars()
            .collect::<Vec<_>>()
            .windows(3)
            .map(|gram| gram.iter().copied().collect::<String>())
            .collect::<Vec<_>>();
        let mut lists = grams.iter().filter_map(|gram| self.trigrams.get(gram));
        if let Some(first) = lists.next() {
            let mut ids = first.iter().copied().collect::<HashSet<_>>();
            for list in lists {
                let next = list.iter().copied().collect::<HashSet<_>>();
                ids.retain(|id| next.contains(id));
            }
            ids.into_iter().collect()
        } else {
            Vec::new()
        }
    }
}

pub fn normalize(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for ch in text.chars().flat_map(char::to_lowercase) {
        match ch {
            '\u{064B}'..='\u{065F}' | '\u{0670}' | '\u{06D6}'..='\u{06ED}' => {}
            'أ' | 'إ' | 'آ' | 'ٱ' => result.push('ا'),
            'ى' => result.push('ي'),
            'ة' => result.push('ه'),
            'ؤ' => result.push('و'),
            'ئ' => result.push('ي'),
            other => result.push(other),
        }
    }
    result
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern = pattern.chars().collect::<Vec<_>>();
    let text = text.chars().collect::<Vec<_>>();
    let (mut p, mut t, mut star, mut retry) = (0, 0, None, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            retry = t;
        } else if let Some(star_at) = star {
            p = star_at + 1;
            retry += 1;
            t = retry;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> FileEntry {
        FileEntry {
            name: name.to_owned(),
            path: format!("C:\\Files\\{name}"),
            file_reference: 0,
            parent_reference: 0,
        }
    }

    #[test]
    fn arabic_search_ignores_diacritics_and_normalizes_alef() {
        let mut index = SearchIndex::default();
        index.replace(vec![entry("أَحْمَد.pdf")]);
        assert_eq!(index.results("احمد", 10).len(), 1);
    }

    #[test]
    fn mixed_language_filename_matches_each_script() {
        let mut index = SearchIndex::default();
        index.replace(vec![entry("تقرير Report 2024.pdf")]);
        assert_eq!(index.results("تقرير", 10).len(), 1);
        assert_eq!(index.results("Report", 10).len(), 1);
    }

    #[test]
    fn chinese_and_cyrillic_names_are_searchable() {
        let mut index = SearchIndex::default();
        index.replace(vec![entry("报告.pdf"), entry("Привет.txt")]);
        assert_eq!(index.results("报", 10).len(), 1);
        assert_eq!(index.results("привет", 10).len(), 1);
    }

    #[test]
    fn wildcard_search_matches_file_names() {
        let mut index = SearchIndex::default();
        index.replace(vec![entry("report.pdf"), entry("report.txt")]);
        let result = index.results("*.pdf", 10);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "report.pdf");
    }
}
