//! Reading metadata out of `.ipa` archives.
//!
//! An IPA is a zip with `Payload/<App>.app/Info.plist`. The plist can be XML
//! or Apple's binary format; the `plist` crate handles both.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::Serialize;

/// What the library screen shows for one file.
#[derive(Debug, Clone, Serialize, Default)]
pub struct IpaMeta {
    pub file: String,
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    pub build: String,
    #[serde(rename = "minOS")]
    pub min_os: String,
    pub platform: String,
    pub size: u64,
    /// App Store id, filled in from the library index (not the plist).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// File modification time, seconds since the epoch.
    #[serde(rename = "mod", skip_serializing_if = "is_zero")]
    pub modified: i64,
    /// Set when the archive could not be read; the file still appears in the list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

fn is_info_plist(name: &str) -> bool {
    name.starts_with("Payload/") && name.ends_with(".app/Info.plist") && name.matches('/').count() == 2
}

fn plist_string(dict: &plist::Dictionary, key: &str) -> String {
    match dict.get(key) {
        Some(plist::Value::String(s)) => s.clone(),
        Some(plist::Value::Integer(i)) => i.to_string(),
        Some(plist::Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_string().map(str::to_string))
            .collect::<Vec<_>>()
            .join(","),
        _ => String::new(),
    }
}

/// Read `Info.plist` from an IPA and extract the fields the UI needs.
pub fn read_ipa(path: &Path) -> IpaMeta {
    let metadata = std::fs::metadata(path).ok();
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut meta = IpaMeta {
        // Fall back to the file stem when the plist is unreadable; start from
        // that and overwrite it with the plist name.
        name: file_name.trim_end_matches(".ipa").to_string(),
        file: file_name,
        size: metadata.as_ref().map(|m| m.len()).unwrap_or(0),
        modified: metadata
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0),
        ..Default::default()
    };

    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            meta.error = Some(e.to_string());
            return meta;
        }
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(a) => a,
        Err(e) => {
            meta.error = Some(e.to_string());
            return meta;
        }
    };

    let mut raw = Vec::new();
    let mut found = false;
    for i in 0..archive.len() {
        let mut entry = match archive.by_index(i) {
            Ok(e) => e,
            Err(_) => continue,
        };
        if !is_info_plist(entry.name()) {
            continue;
        }
        let _ = entry.by_ref().take(8 * 1024 * 1024).read_to_end(&mut raw);
        found = true;
        break;
    }
    if !found {
        meta.error = Some("в архиве нет Info.plist".into());
        return meta;
    }

    let value: plist::Value = match plist::from_bytes(&raw) {
        Ok(v) => v,
        Err(e) => {
            meta.error = Some(format!("Info.plist не читается: {e}"));
            return meta;
        }
    };
    let Some(dict) = value.as_dictionary() else {
        meta.error = Some("Info.plist не словарь".into());
        return meta;
    };

    meta.name = first_non_empty(&[
        plist_string(dict, "CFBundleDisplayName"),
        plist_string(dict, "CFBundleName"),
    ]);
    meta.bundle_id = plist_string(dict, "CFBundleIdentifier");
    // Fall back to the build number when the short version is empty, and
    // normalise `DTPlatformName` to a human platform name.
    meta.version = first_non_empty(&[
        plist_string(dict, "CFBundleShortVersionString"),
        plist_string(dict, "CFBundleVersion"),
    ]);
    meta.build = plist_string(dict, "CFBundleVersion");
    meta.min_os = plist_string(dict, "MinimumOSVersion");
    meta.platform = platform_name(&first_non_empty(&[
        plist_string(dict, "DTPlatformName"),
        plist_string(dict, "CFBundleSupportedPlatforms"),
    ]));
    if meta.name.is_empty() {
        meta.name = meta.file.trim_end_matches(".ipa").to_string();
    }
    meta
}

/// First non-empty (after trimming) value.
fn first_non_empty(values: &[String]) -> String {
    values
        .iter()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
        .unwrap_or("")
        .to_string()
}

/// Map `DTPlatformName` / `CFBundleSupportedPlatforms` to the name the UI and
/// the final file name use. Unknown or empty values become `iOS`.
fn platform_name(value: &str) -> String {
    match value.trim().to_lowercase().as_str() {
        "iphoneos" => "iOS",
        "appletvos" => "tvOS",
        "macosx" => "macOS",
        "watchos" => "watchOS",
        "xros" => "visionOS",
        _ => "iOS",
    }
    .to_string()
}

/// Build the output file name:
/// `Название_Версия_Платформа_МинОС+_аккаунт.ipa`.
///
/// The first non-empty of `app_name` / `meta.name` / `"App"` is used, then bad
/// file-name characters are dropped and spaces around hyphens collapsed. The
/// result is whitespace-joined with `_`.
pub fn final_name(app_name: &str, meta: &IpaMeta, account: &str) -> String {
    static BAD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static DASH: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let bad = BAD.get_or_init(|| regex::Regex::new(r#"[\\/:*?"<>|]"#).unwrap());
    let dash = DASH.get_or_init(|| regex::Regex::new(r"\s*-\s*").unwrap());

    let first = if !app_name.is_empty() {
        app_name
    } else if !meta.name.is_empty() {
        &meta.name
    } else {
        "App"
    };
    let cleaned = bad.replace_all(first, "");
    let cleaned = dash.replace_all(&cleaned, "-");

    let version = if meta.version.is_empty() { "0" } else { &meta.version };
    let platform = if meta.platform.is_empty() { "iOS" } else { &meta.platform };
    let min_os = format!("{}+", if meta.min_os.is_empty() { "0" } else { &meta.min_os });

    let mut parts = vec![
        cleaned.to_string(),
        version.to_string(),
        platform.to_string(),
        min_os,
    ];
    if !account.is_empty() {
        parts.push(account.to_string());
    }
    let joined = parts.join("_");
    let fields: Vec<&str> = joined.split_whitespace().collect();
    format!("{}.ipa", fields.join("_"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_name_uses_metadata_and_account() {
        let meta = IpaMeta {
            version: "1.2.3".into(),
            platform: "iOS".into(),
            min_os: "15.0".into(),
            ..Default::default()
        };
        assert_eq!(
            final_name("My App", &meta, "a@b.com"),
            "My_App_1.2.3_iOS_15.0+_a@b.com.ipa"
        );
    }

    #[test]
    fn final_name_falls_back_and_drops_bad_chars() {
        let meta = IpaMeta::default();
        assert_eq!(final_name("A/B: C", &meta, ""), "AB_C_0_iOS_0+.ipa");
    }

    #[test]
    fn final_name_collapses_hyphen_spacing() {
        let meta = IpaMeta {
            name: "Foo  -  Bar".into(),
            ..Default::default()
        };
        assert_eq!(final_name("", &meta, ""), "Foo-Bar_0_iOS_0+.ipa");
    }

    #[test]
    fn platform_names_are_normalized() {
        assert_eq!(platform_name("iphoneos"), "iOS");
        assert_eq!(platform_name("AppleTVOS"), "tvOS");
        assert_eq!(platform_name("xros"), "visionOS");
        assert_eq!(platform_name(""), "iOS");
    }
}
