//! Secrets that must never reach a log file or a support report.
//!
//! Apple ID passwords, verification codes, the Telegram bot token and the
//! session token are registered here and replaced with `•••` everywhere text
//! is written or sent.

use std::sync::{Mutex, OnceLock};

use regex::Regex;

fn registry() -> &'static Mutex<Vec<String>> {
    static REGISTRY: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Vec::new()))
}

/// Remember a value so it is scrubbed from all later output.
pub fn add_secret(value: &str) {
    let value = value.trim();
    if value.len() < 4 {
        return;
    }
    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.iter().any(|s| s == value) {
        guard.push(value.to_string());
    }
}

fn email_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([A-Za-z0-9._%+\-])([A-Za-z0-9._%+\-]*)@([A-Za-z0-9.\-]+\.[A-Za-z]{2,})").unwrap())
}

fn cli_password_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)((?:-p|--password|-a|--auth-code|--keychain-passphrase)\s+)\S+").unwrap()
    })
}

/// Mask `someone@example.com` as `s•••@example.com`.
pub fn mask_emails(text: &str) -> String {
    email_re()
        .replace_all(text, |caps: &regex::Captures| {
            let first = &caps[1];
            format!("{first}•••@{}", &caps[3])
        })
        .into_owned()
}

/// Remove every registered secret, password-looking CLI argument and e-mail
/// local part from `text`.
pub fn scrub(text: &str) -> String {
    let mut out = text.to_string();
    {
        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        for secret in guard.iter() {
            if !secret.is_empty() {
                out = out.replace(secret.as_str(), "•••");
            }
        }
    }
    out = cli_password_re().replace_all(&out, "${1}•••").into_owned();
    mask_emails(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_registered_secrets_and_emails() {
        add_secret("hunter2-secret");
        let out = scrub("pass hunter2-secret for ivan.petrov@icloud.com");
        assert!(!out.contains("hunter2-secret"));
        assert!(!out.contains("ivan.petrov"));
        assert!(out.contains("@icloud.com"));
    }

    #[test]
    fn scrubs_cli_passwords() {
        let out = scrub("ipatool auth login -p p@ssw0rd --verbose");
        assert!(!out.contains("p@ssw0rd"));
    }
}
