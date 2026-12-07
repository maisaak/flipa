//! Where the app keeps its files.
//!
//! Downloads and logs live next to the user's documents. Helper binaries
//! (`ipatool`, `idevice*`) are notoriously unhappy with non-ASCII paths, so
//! tools get a separate work directory that is guaranteed to be plain Latin.

use std::path::PathBuf;

pub const APP_FOLDER: &str = "flipa";
pub const LIBRARY_FOLDER: &str = "Моя библиотека IPA";
pub const LOG_FOLDER: &str = "Журнал";

/// `Documents/flipa`
pub fn data_dir() -> PathBuf {
    dirs::document_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_FOLDER)
}

/// `Documents/flipa/Моя библиотека IPA`
pub fn library_dir() -> PathBuf {
    data_dir().join(LIBRARY_FOLDER)
}

/// `Documents/flipa/Журнал`
pub fn log_dir() -> PathBuf {
    data_dir().join(LOG_FOLDER)
}

/// Per-user config (window state, settings, caches, instance token).
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("flipa")
}

/// Create the directories the app needs and return them.
pub fn ensure_dirs() -> std::io::Result<()> {
    for dir in [data_dir(), library_dir(), log_dir(), config_dir()] {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

fn is_ascii_path(p: &PathBuf) -> bool {
    p.to_string_lossy().is_ascii()
}

fn writable(dir: &PathBuf) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write-test");
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// A directory with an ASCII-only path, for spawning helper binaries.
///
/// On a Windows account named `C:\Users\Иван\…` the temp directory itself is
/// non-ASCII, so we fall back to `%ProgramData%` and then `%PUBLIC%`.
pub fn tool_work_dir() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    candidates.push(std::env::temp_dir());
    if let Ok(pd) = std::env::var("ProgramData") {
        candidates.push(PathBuf::from(pd).join("Flipa").join("tmp"));
    }
    if let Ok(pubdir) = std::env::var("PUBLIC") {
        candidates.push(PathBuf::from(pubdir).join("Flipa").join("tmp"));
    }
    for candidate in candidates {
        if is_ascii_path(&candidate) && writable(&candidate) {
            return candidate;
        }
    }
    std::env::temp_dir()
}

/// Temp directory for a helper: `preferred` when its path is ASCII, else the
/// safe work directory.
pub fn tool_base(preferred: &PathBuf) -> PathBuf {
    if is_ascii_path(preferred) && writable(preferred) {
        preferred.clone()
    } else {
        tool_work_dir()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_paths_are_nested() {
        assert!(library_dir().starts_with(data_dir()));
        assert!(log_dir().starts_with(data_dir()));
    }

    #[test]
    fn tool_dir_is_ascii() {
        assert!(tool_work_dir().to_string_lossy().is_ascii());
    }
}
