//! Query normalisation and fuzzy matching.
//!
//! The catalog is Russian, but people type Latin transliterations ("tbank"),
//! the wrong keyboard layout ("nbymrjaa") or misspell ("тинькоф"). We reduce
//! every name and every query to a lowercase Cyrillic "skeleton" without
//! spaces, punctuation or doubled letters, then compare skeletons exactly,
//! by prefix, by substring and finally by edit distance.

/// Latin digraphs/letters mapped to their Cyrillic reading, longest first.
const LAT2CYR: &[(&str, &str)] = &[
    ("shch", "ш"),
    ("sch", "ш"),
    ("sh", "ш"),
    ("ch", "ч"),
    ("zh", "ж"),
    ("kh", "х"),
    ("ts", "ц"),
    ("yu", "ю"),
    ("ya", "я"),
    ("yo", "е"),
    ("ye", "е"),
    ("ph", "ф"),
    ("ck", "к"),
    ("ee", "и"),
    ("oo", "у"),
    ("a", "а"),
    ("b", "б"),
    ("c", "к"),
    ("d", "д"),
    ("e", "е"),
    ("f", "ф"),
    ("g", "г"),
    ("h", "х"),
    ("i", "и"),
    ("j", "ж"),
    ("k", "к"),
    ("l", "л"),
    ("m", "м"),
    ("n", "н"),
    ("o", "о"),
    ("p", "п"),
    ("q", "к"),
    ("r", "р"),
    ("s", "с"),
    ("t", "т"),
    ("u", "у"),
    ("v", "в"),
    ("w", "в"),
    ("x", "кс"),
    ("y", "и"),
    ("z", "з"),
];

/// Cyrillic letters that are folded away to make spellings comparable.
fn fold_cyrillic(c: char) -> Option<&'static str> {
    Some(match c {
        'ё' => "е",
        'й' => "и",
        'ы' => "и",
        'ь' => "",
        'ъ' => "",
        'э' => "е",
        'щ' => "ш",
        _ => return None,
    })
}

/// `skel("T-Bank") == skel("тинькофф") == "тбанк"`-style canonical form.
pub fn skel(input: &str) -> String {
    let lower: Vec<char> = input.to_lowercase().chars().collect();
    let mut out = String::with_capacity(lower.len());
    let mut i = 0;
    while i < lower.len() {
        let c = lower[i];
        let mut matched = false;
        if c.is_ascii_alphabetic() {
            for (from, to) in LAT2CYR {
                let len = from.chars().count();
                if i + len <= lower.len()
                    && lower[i..i + len].iter().copied().eq(from.chars())
                {
                    out.push_str(to);
                    i += len;
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            continue;
        }
        i += 1;
        if let Some(rep) = fold_cyrillic(c) {
            out.push_str(rep);
        } else if c.is_alphanumeric() {
            out.push(c);
        }
    }

    // Doubled letters collapse: «тинькофф» and «тинькоф» must agree.
    let mut collapsed = String::with_capacity(out.len());
    let mut prev: Option<char> = None;
    for c in out.chars() {
        if Some(c) != prev {
            collapsed.push(c);
        }
        prev = Some(c);
    }
    collapsed
}

const LAYOUT_EN: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
const LAYOUT_RU: &str = "йцукенгшщзхъфывапролджэячсмитьбюё";

/// Fix text typed in the wrong keyboard layout: `nbymrjaa` → `тинькофф`.
pub fn swap_layout(input: &str) -> String {
    let en: Vec<char> = LAYOUT_EN.chars().collect();
    let ru: Vec<char> = LAYOUT_RU.chars().collect();
    let mut out = String::with_capacity(input.len());
    for c in input.to_lowercase().chars() {
        match en.iter().position(|&x| x == c) {
            Some(i) if i < ru.len() => out.push(ru[i]),
            _ => match ru.iter().position(|&x| x == c) {
                Some(i) if i < en.len() => out.push(en[i]),
                _ => out.push(c),
            },
        }
    }
    out
}

/// Sellers' algorithm: minimum edits so that `query` occurs somewhere in
/// `target`. Used for "тинькоф" → "тинькофф", "сбербнак" → "сбербанк".
pub fn approx_substring(query: &[char], target: &[char]) -> usize {
    let m = query.len();
    if m == 0 {
        return 0;
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut cur = vec![0usize; m + 1];
    let mut best = prev[m];
    for j in 1..=target.len() {
        cur[0] = 0;
        for i in 1..=m {
            let cost = usize::from(query[i - 1] != target[j - 1]);
            let mut v = prev[i - 1] + cost;
            v = v.min(prev[i] + 1);
            v = v.min(cur[i - 1] + 1);
            cur[i] = v;
        }
        best = best.min(cur[m]);
        std::mem::swap(&mut prev, &mut cur);
    }
    best
}

/// Skeleton variants of a query: as typed, and with the layout swapped.
pub fn query_variants(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for candidate in [query.to_string(), swap_layout(query)] {
        let k = skel(&candidate);
        if k.chars().count() >= 2 && !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

/// Score a list of skeletons against query variants.
///
/// `keys[0]` is the app's own name, so a hit there is worth a little more.
pub fn score_keys(keys: &[String], variants: &[String]) -> u32 {
    let mut best = 0u32;
    for (vi, variant) in variants.iter().enumerate() {
        let penalty = (vi as u32) * 5;
        let vr: Vec<char> = variant.chars().collect();
        let allow = match vr.len() {
            7..=usize::MAX => 2,
            4..=6 => 1,
            _ => 0,
        };
        for (ki, key) in keys.iter().enumerate() {
            let sc = if key == variant {
                100
            } else if key.starts_with(variant.as_str()) {
                85
            } else if key.contains(variant.as_str()) {
                70
            } else if allow > 0 {
                let k: Vec<char> = key.chars().collect();
                let d = approx_substring(&vr, &k);
                if d <= allow {
                    50 - (d as u32) * 10
                } else {
                    0
                }
            } else {
                0
            };
            let sc = if ki == 0 && sc > 0 { sc + 3 } else { sc };
            if sc > penalty {
                best = best.max(sc - penalty);
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skeleton_equivalences() {
        assert_eq!(skel("T-Bank"), skel("т банк"));
        assert_eq!(skel("тинькофф"), skel("тинькоф"));
        assert_eq!(skel("Tinkoff"), "тинкоф");
        assert_eq!(skel("ВТБ"), "втб");
        // Spaces vanish, but only *consecutive* duplicates collapse.
        assert_eq!(skel("Go  Go"), "гого");
    }

    #[test]
    fn layout_swap() {
        assert_eq!(swap_layout("nbymrjaa"), "тинькофф");
        assert_eq!(swap_layout("ыиук"), "sber");
    }

    #[test]
    fn typos_match() {
        assert!(score_keys(&[skel("сбербанк")], &query_variants("сбербнак")) > 0);
        assert!(score_keys(&[skel("тинькофф")], &query_variants("тинькоф")) > 0);
        assert_eq!(score_keys(&[skel("озон")], &query_variants("втб")), 0);
    }
}
