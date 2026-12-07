//! The application catalog.
//!
//! `catalog.txt` is a curated list of Russian App Store applications grouped
//! by category. Line format:
//!
//! ```text
//! ## Категория
//! Название (маскировка): 1234567890 | синоним, синоним | 2024-01-31 | https://icon
//! ```
//!
//! After the id, pipe-separated fields may appear in any order: search
//! synonyms (comma separated), an ISO date of when the entry was added, and
//! an icon URL. The parenthesised part of the name is the "store name" — the
//! app's real App Store title when the visible name is a disguise.

use serde::{Deserialize, Serialize};

use crate::search::{query_variants, score_keys, skel};

/// One catalog row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// Name without the parenthesised store title.
    pub brand: String,
    /// Real App Store title when the entry is a disguise; empty for originals.
    #[serde(rename = "storeAs", skip_serializing_if = "String::is_empty")]
    pub store_as: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub added: String,
    /// `catalog`, `list` or `custom`.
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,

    /// Extra search words from the catalog line (not exposed over the API).
    #[serde(skip)]
    pub synonyms: Vec<String>,
    #[serde(skip)]
    keys: Vec<String>,
}

impl Entry {
    fn build_keys(&mut self) {
        self.keys.clear();
        let mut sources: Vec<&str> = vec![&self.name, &self.brand, &self.store_as];
        sources.extend(self.synonyms.iter().map(String::as_str));
        for raw in sources {
            let k = skel(raw);
            if !k.is_empty() {
                self.keys.push(k);
            }
        }
    }

    /// Skeleton keys, rebuilt on demand for entries restored from a cache.
    pub fn keys(&self) -> Vec<String> {
        if self.keys.is_empty() {
            let mut copy = self.clone();
            copy.build_keys();
            copy.keys
        } else {
            self.keys.clone()
        }
    }
}

/// A search result.
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub id: String,
    pub name: String,
    pub brand: String,
    #[serde(rename = "storeAs", skip_serializing_if = "String::is_empty")]
    pub store_as: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub category: String,
    pub source: String,
    pub score: u32,
}

/// Catalog grouped by category for the browse screen.
#[derive(Debug, Clone, Serialize)]
pub struct Category {
    pub name: String,
    pub count: usize,
}

/// Parsed catalog: curated entries, the IPA_Downloader list and categories.
#[derive(Debug, Default, Clone)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub list: Vec<Entry>,
    pub categories: Vec<String>,
}

fn parse_parens(name: &str) -> Option<(&str, &str)> {
    // The left side is lazy, i.e. the *first* '(' wins; the right group is
    // greedy up to the last ')'.
    let open = name.find('(')?;
    if !name.ends_with(')') || open == 0 {
        return None;
    }
    Some((name[..open].trim(), name[open + 1..name.len() - 1].trim()))
}

/// Split a catalog name into (brand, store title), treating «Оригинал» as no
/// disguise. Shared with the search handler for App Store link hits.
pub fn name_parts(name: &str) -> (String, String) {
    match parse_parens(name) {
        Some((brand, store)) if !store.eq_ignore_ascii_case("оригинал") => {
            (brand.to_string(), store.to_string())
        }
        Some((brand, _)) => (brand.to_string(), String::new()),
        None => (name.to_string(), String::new()),
    }
}

fn looks_like_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..].iter().all(u8::is_ascii_digit)
}

/// Parse one `name: id | extras` line.
fn parse_line(line: &str, category: &str, source: &str) -> Option<Entry> {
    // Split at the first colon whose right-hand side starts with the numeric id
    // (names may themselves contain a colon).
    let (name, rest) = line
        .char_indices()
        .filter(|(_, c)| *c == ':')
        .find_map(|(idx, _)| {
            let tail = line[idx + 1..].trim();
            let digits: String = tail
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            (digits.len() >= 6).then(|| (line[..idx].trim(), tail))
        })?;

    let mut parts = rest.split('|');
    let id_part = parts.next()?.trim();
    // The list format may append the bundle id after the numeric id.
    let id: String = id_part
        .split_whitespace()
        .next()
        .unwrap_or("")
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if id.len() < 6 || name.is_empty() {
        return None;
    }

    let (brand, store_as) = name_parts(name);

    let mut entry = Entry {
        id,
        name: name.to_string(),
        brand,
        store_as,
        category: category.to_string(),
        added: String::new(),
        source: source.to_string(),
        icon: String::new(),
        synonyms: Vec::new(),
        keys: Vec::new(),
    };

    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if looks_like_date(part) {
            entry.added = part.to_string();
        } else if part.starts_with("http://") || part.starts_with("https://") {
            entry.icon = part.to_string();
        } else {
            for word in part.split(',') {
                let word = word.trim();
                if !word.is_empty() {
                    entry.synonyms.push(word.to_string());
                }
            }
        }
    }
    entry.build_keys();
    Some(entry)
}

/// Parse a whole catalog file.
pub fn parse_entries(text: &str, source: &str) -> (Vec<Entry>, Vec<String>) {
    let mut entries = Vec::new();
    let mut categories: Vec<String> = Vec::new();
    let mut category = String::new();

    for raw in text.lines() {
        let line = raw.trim_start_matches('\u{feff}').trim();
        if line.starts_with("##") {
            category = line.trim_start_matches('#').trim().to_string();
            categories.push(category.clone());
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(e) = parse_line(line, &category, source) {
            entries.push(e);
        }
    }
    (entries, categories)
}

impl Catalog {
    pub fn new(catalog_text: &str, list_text: &str, custom_text: Option<&str>) -> Self {
        let (entries, categories) = parse_entries(catalog_text, "catalog");
        let (mut list, _) = parse_entries(list_text, "list");

        // Synonyms from the curated catalog also improve the list entries,
        // but only when the list entry has none of its own.
        for e in &mut list {
            if !e.synonyms.is_empty() {
                continue;
            }
            if let Some(src) = entries.iter().find(|c| c.id == e.id) {
                if !src.synonyms.is_empty() {
                    e.synonyms = src.synonyms.clone();
                    e.build_keys();
                }
            }
        }
        if let Some(custom) = custom_text {
            let (mut own, _) = parse_entries(custom, "custom");
            own.extend(list);
            list = own;
        }

        Self {
            entries,
            list,
            categories,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.list.is_empty()
    }

    pub fn name_by_id(&self, id: &str) -> Option<&str> {
        self.entries
            .iter()
            .chain(self.list.iter())
            .find(|e| e.id == id)
            .map(|e| e.name.as_str())
    }

    pub fn categories_with_counts(&self) -> Vec<Category> {
        let mut out: Vec<Category> = Vec::new();
        for e in &self.entries {
            let name = if e.category.is_empty() {
                "Прочее".to_string()
            } else {
                e.category.clone()
            };
            match out.iter_mut().find(|c| c.name == name) {
                Some(c) => c.count += 1,
                None => out.push(Category { name, count: 1 }),
            }
        }
        out
    }

    /// Browse entries, optionally filtered by category and substring.
    pub fn browse(&self, category: Option<&str>, needle: Option<&str>, limit: usize) -> Vec<&Entry> {
        let category = category.filter(|c| !c.is_empty());
        let needle = needle.map(|n| n.to_lowercase()).filter(|n| !n.is_empty());
        self.entries
            .iter()
            .filter(|e| category.map_or(true, |c| e.category == c))
            .filter(|e| {
                needle.as_ref().map_or(true, |n| {
                    e.name.to_lowercase().contains(n)
                        || e.brand.to_lowercase().contains(n)
                        || e.store_as.to_lowercase().contains(n)
                })
            })
            .take(limit)
            .collect()
    }

    /// Fuzzy search over the catalog and the extra list.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        let variants = query_variants(query);
        if variants.is_empty() {
            return Vec::new();
        }
        let mut seen: Vec<&str> = Vec::new();
        let mut hits: Vec<Hit> = Vec::new();

        for e in self.entries.iter().chain(self.list.iter()) {
            if seen.contains(&e.id.as_str()) {
                continue;
            }
            let mut sc = score_keys(&e.keys(), &variants);
            if sc == 0 {
                continue;
            }
            seen.push(&e.id);
            if e.source == "catalog" {
                sc += 2;
            }
            if e.store_as.is_empty() {
                sc += 1;
            }
            hits.push(Hit {
                id: e.id.clone(),
                name: e.name.clone(),
                brand: e.brand.clone(),
                store_as: e.store_as.clone(),
                category: e.category.clone(),
                source: e.source.clone(),
                score: sc,
            });
        }
        hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
        hits.truncate(limit);
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\u{feff}# header\n## Банки\nТ-Банк (Прибыли): 353127685 | тбанк, alfa | 2024-05-01\nСбербанк: 1553926438\n";

    #[test]
    fn parses_entries_and_categories() {
        let (entries, cats) = parse_entries(SAMPLE, "catalog");
        assert_eq!(entries.len(), 2);
        assert_eq!(cats, vec!["Банки"]);
        assert_eq!(entries[0].id, "353127685");
        assert_eq!(entries[0].brand, "Т-Банк");
        assert_eq!(entries[0].store_as, "Прибыли");
        assert_eq!(entries[0].added, "2024-05-01");
        assert_eq!(entries[1].store_as, "");
    }

    #[test]
    fn empty_category_means_all() {
        let cat = Catalog::new(SAMPLE, "", None);
        assert_eq!(cat.browse(Some(""), None, 10).len(), 2);
        assert_eq!(cat.browse(None, None, 10).len(), 2);
        assert_eq!(cat.browse(Some("Банки"), None, 10).len(), 2);
        assert_eq!(cat.browse(Some("Нет такой"), None, 10).len(), 0);
    }

    #[test]
    fn finds_typos_and_layouts() {
        // `nbymrjaa` is the QWERTY-for-ЙЦУКЕН form of «тинькофф», so the
        // fixture needs that app for the layout branch to have a target.
        const SEARCH_SAMPLE: &str = "\
## Банки
Т-Банк: 353127685 | тбанк
Сбербанк: 1553926438
Тинькофф: 1234567890 | тинькоф
";
        let cat = Catalog::new(SEARCH_SAMPLE, "", None);
        for q in ["тбанк", "tbank", "nbymrjaa", "сбербнак", "sber"] {
            assert!(!cat.search(q, 5).is_empty(), "no hit for {q}");
        }
        assert!(cat.search("втб", 5).is_empty());
    }
}
