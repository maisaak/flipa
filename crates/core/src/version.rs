//! Version comparison and App Store link parsing.

/// `1.4.41` → `[1, 4, 41]`
pub fn parse_version(input: &str) -> Vec<u32> {
    input
        .trim()
        .trim_start_matches('v')
        .split('.')
        .map(|part| {
            part.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u32>()
                .unwrap_or(0)
        })
        .collect()
}

/// `is_newer("1.4.41", "1.4.26") == true`
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let a = parse_version(candidate);
    let b = parse_version(current);
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

/// Pull the numeric id out of an App Store link:
/// `https://apps.apple.com/ru/app/max/id6739530834` → `6739530834`.
///
/// Recognises an `/id<digits>` path on apps.apple.com or itunes.apple.com,
/// and the `?id=` query form for any apple.com URL.
pub fn id_from_link(input: &str) -> Option<String> {
    static STORE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static PARAM: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let store = STORE.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:apps\.apple\.com|itunes\.apple\.com)\S*?/id(\d{6,})").unwrap()
    });
    let param =
        PARAM.get_or_init(|| regex::Regex::new(r"(?i)[?&]id=(\d{6,})").unwrap());
    if let Some(caps) = store.captures(input) {
        return Some(caps[1].to_string());
    }
    if input.to_lowercase().contains("apple.com") {
        if let Some(caps) = param.captures(input) {
            return Some(caps[1].to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("1.4.41", "1.4.26"));
        assert!(is_newer("v2.0", "1.99.99"));
        assert!(!is_newer("1.4.41", "1.4.41"));
        assert!(!is_newer("1.4", "1.4.1"));
    }

    #[test]
    fn parses_links() {
        assert_eq!(
            id_from_link("https://apps.apple.com/ru/app/max/id6739530834").as_deref(),
            Some("6739530834")
        );
        assert_eq!(
            id_from_link("https://apps.apple.com/ru/app/id6812428354?l=en").as_deref(),
            Some("6812428354")
        );
        assert_eq!(
            id_from_link("https://itunes.apple.com/app/max/id6739530834").as_deref(),
            Some("6739530834")
        );
        assert_eq!(
            id_from_link("https://apps.apple.com/ru/app?mt=8&id=6812428354").as_deref(),
            Some("6812428354")
        );
        assert_eq!(id_from_link("просто текст"), None);
    }
}
