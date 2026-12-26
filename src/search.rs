//! In-memory filename search indexing.
//!
//! The search index combines an immutable FST for normalized prefix lookups
//! with a trigram map for substring candidates. Searches may be cancelled
//! cooperatively while they are building or filtering candidate entries.

use crate::indexer::FileEntry;
use fst::{automaton::Str, Automaton, IntoStreamer, Map, MapBuilder, Streamer};
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicBool, Ordering},
};

/// An in-memory filename index used for cancellable UI searches.
pub struct SearchIndex {
    entries: Vec<FileEntry>,
    trigrams: HashMap<String, Vec<usize>>,
    prefix_fst: Option<Map<Vec<u8>>>,
    fst_ids: Vec<usize>,
}

impl Default for SearchIndex {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            trigrams: HashMap::new(),
            prefix_fst: None,
            fst_ids: Vec::new(),
        }
    }
}

impl SearchIndex {
    /// Replaces the complete entry set and rebuilds its FST and trigram indexes.
    pub fn replace(&mut self, entries: Vec<FileEntry>) {
        self.entries = entries;
        self.trigrams.clear();
        let normalized_names = self
            .entries
            .iter()
            .map(|entry| normalize(&entry.name))
            .collect::<Vec<_>>();
        let mut keys = normalized_names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let mut key = Vec::with_capacity(name.len() + 9);
                key.extend_from_slice(name.as_bytes());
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
        for (index, normalized) in normalized_names.iter().enumerate() {
            for gram in normalized.chars().collect::<Vec<_>>().windows(3) {
                self.trigrams
                    .entry(gram.iter().copied().collect())
                    .or_default()
                    .push(index);
            }
        }
    }

    /// Returns up to `limit` matching entries, or an empty result for an empty query.
    pub fn results(&self, query: &str, limit: usize) -> Vec<FileEntry> {
        self.results_cancellable(query, limit, &AtomicBool::new(false))
            .unwrap_or_default()
    }

    /// Runs a search that can be cancelled by setting the shared atomic flag.
    pub fn results_cancellable(
        &self,
        query: &str,
        limit: usize,
        cancelled: &AtomicBool,
    ) -> Option<Vec<FileEntry>> {
        let query = normalize(query.trim());
        if query.is_empty() || limit == 0 {
            return Some(Vec::new());
        }

        let mut candidates = if query.contains('*') || query.contains('?') {
            let mut candidates = Vec::with_capacity(self.entries.len());
            for index in 0..self.entries.len() {
                if index % 256 == 0 && cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                candidates.push(index);
            }
            candidates
        } else if let Some(fst) = &self.prefix_fst {
            let automaton = Str::new(&query).starts_with();
            let mut stream = fst.search(automaton).into_stream();
            let mut matches = Vec::new();
            while let Some((_key, value)) = stream.next() {
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                if let Some(index) = self.fst_ids.get(value as usize) {
                    matches.push(*index);
                }
            }
            let substring = self.trigram_candidates(&query, cancelled)?;
            if query.chars().count() >= 3 {
                for (index, candidate) in substring.into_iter().enumerate() {
                    if index % 256 == 0 && cancelled.load(Ordering::Relaxed) {
                        return None;
                    }
                    matches.push(candidate);
                }
            } else {
                for (index, entry) in self.entries.iter().enumerate() {
                    if index % 256 == 0 && cancelled.load(Ordering::Relaxed) {
                        return None;
                    }
                    if normalize(&entry.name).contains(&query) {
                        matches.push(index);
                    }
                }
            }
            matches
        } else if query.chars().count() >= 3 {
            self.trigram_candidates(&query, cancelled)?
        } else {
            let mut candidates = Vec::with_capacity(self.entries.len());
            for index in 0..self.entries.len() {
                if index % 256 == 0 && cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                candidates.push(index);
            }
            candidates
        };

        candidates.sort_unstable();
        candidates.dedup();
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }

        let mut results = Vec::new();
        for (position, index) in candidates.into_iter().enumerate() {
            if position % 256 == 0 && cancelled.load(Ordering::Relaxed) {
                return None;
            }
            let Some(entry) = self.entries.get(index) else {
                continue;
            };
            let name = normalize(&entry.name);
            if wildcard_match(&query, &name)
                || (!query.contains('*') && !query.contains('?') && name.contains(&query))
            {
                results.push(entry.clone());
                if results.len() == limit {
                    break;
                }
            }
        }
        Some(results)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn trigram_candidates(&self, query: &str, cancelled: &AtomicBool) -> Option<Vec<usize>> {
        let grams = query
            .chars()
            .collect::<Vec<_>>()
            .windows(3)
            .map(|gram| gram.iter().copied().collect::<String>())
            .collect::<Vec<_>>();
        let mut lists = grams.iter().filter_map(|gram| self.trigrams.get(gram));
        if let Some(first) = lists.next() {
            let mut ids = HashSet::with_capacity(first.len());
            for (index, id) in first.iter().enumerate() {
                if index % 256 == 0 && cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                ids.insert(*id);
            }
            for list in lists {
                let mut intersection = HashSet::new();
                for (index, id) in list.iter().enumerate() {
                    if index % 256 == 0 && cancelled.load(Ordering::Relaxed) {
                        return None;
                    }
                    if ids.contains(id) {
                        intersection.insert(*id);
                    }
                }
                ids = intersection;
            }
            Some(ids.into_iter().collect())
        } else {
            Some(Vec::new())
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
            size: None,
            modified: None,
            is_directory: false,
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
    fn japanese_and_korean_names_are_searchable() {
        let mut index = SearchIndex::default();
        index.replace(vec![entry("ファイル検索.txt"), entry("문서검색.txt")]);
        assert_eq!(index.results("ファイル", 10).len(), 1);
        assert_eq!(index.results("문서검", 10).len(), 1);
        assert_eq!(index.results("검색", 10).len(), 1);
    }

    #[test]
    fn wildcard_search_matches_file_names() {
        let mut index = SearchIndex::default();
        index.replace(vec![entry("report.pdf"), entry("report.txt")]);
        let result = index.results("*.pdf", 10);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "report.pdf");
    }

    #[test]
    fn canceled_search_stops_before_matching() {
        let mut index = SearchIndex::default();
        index.replace(vec![entry("report.pdf")]);
        let cancelled = AtomicBool::new(true);
        assert!(index
            .results_cancellable("report", 10, &cancelled)
            .is_none());
    }
}
