//! Library folder scanning and the App Store id → file index.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ipa::{read_ipa, IpaMeta};

/// Every `.ipa` in `dir`, newest first, with metadata read from the archive.
pub fn scan(dir: &Path) -> Vec<IpaMeta> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .map(|e| e.eq_ignore_ascii_case("ipa"))
                    .unwrap_or(false)
        })
        .collect();
    paths.sort();
    for path in paths {
        out.push(read_ipa(&path));
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// `id → [file, …]` index, persisted as `library.json` in the config folder.
///
/// The index lets the UI tell which App Store app a local `.ipa` belongs to.
/// Entries for files that no longer exist are pruned when the index is read.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LibraryIndex {
    #[serde(default)]
    pub by_id: BTreeMap<String, Vec<String>>,
}

impl LibraryIndex {
    pub fn path() -> PathBuf {
        crate::paths::config_dir().join("library.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), text);
        }
    }

    pub fn add(&mut self, id: &str, file: &str) {
        if id.is_empty() || file.is_empty() {
            return;
        }
        let files = self.by_id.entry(id.to_string()).or_default();
        if !files.iter().any(|existing| existing == file) {
            files.push(file.to_string());
        }
    }

    /// Drop files that no longer exist and return both directions of the map.
    pub fn snapshot(&mut self, dir: &Path) -> (BTreeMap<String, Vec<String>>, BTreeMap<String, String>) {
        let mut by_id = BTreeMap::new();
        let mut by_file = BTreeMap::new();
        let mut changed = false;
        for (id, files) in &self.by_id {
            let keep: Vec<String> = files
                .iter()
                .filter(|file| dir.join(file).is_file())
                .cloned()
                .collect();
            if keep.len() != files.len() {
                changed = true;
            }
            if !keep.is_empty() {
                for file in &keep {
                    by_file.insert(file.clone(), id.clone());
                }
                by_id.insert(id.clone(), keep);
            }
        }
        if changed {
            self.by_id = by_id.clone();
            self.save();
        }
        (by_id, by_file)
    }
}

pub fn total_bytes(files: &[IpaMeta]) -> u64 {
    files.iter().map(|f| f.size).sum()
}

/// `1.2 ГБ` style formatting used across the UI.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["Б", "КБ", "МБ", "ГБ"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} Б")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
