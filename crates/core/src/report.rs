//! The support report shown in "Настройки → Отчёт".
//!
//! It contains no password, no full e-mail and no home directory: the caller
//! passes text that already went through `secret::scrub`.

use crate::secret::scrub;

pub struct CheckLine {
    pub title: String,
    pub state: String,
    pub detail: String,
}

pub struct ReportInput {
    pub app_version: String,
    pub os: String,
    pub library_dir: String,
    pub log_dir: String,
    pub checks: Vec<CheckLine>,
    pub log_tail: Vec<String>,
}

pub fn build(input: ReportInput) -> String {
    let mut out = String::new();
    out.push_str(&format!("flipa RS {}\n", input.app_version));
    out.push_str(&format!("{}\n\n", input.os));
    out.push_str(&format!("Библиотека: {}\n", input.library_dir));
    out.push_str(&format!("Журнал: {}\n\n", input.log_dir));

    out.push_str("Проверки:\n");
    for check in &input.checks {
        out.push_str(&format!("[{}] {} — {}\n", check.state, check.title, check.detail));
    }

    if !input.log_tail.is_empty() {
        out.push_str("\n--- Журнал ---\n");
        for line in &input.log_tail {
            out.push_str(line);
            out.push('\n');
        }
    }
    scrub(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_has_no_email_local_part() {
        let text = build(ReportInput {
            app_version: "0.1.0".into(),
            os: "Windows".into(),
            library_dir: "C:\\Users\\ivan\\Documents".into(),
            log_dir: "C:\\Users\\ivan\\Documents\\log".into(),
            checks: vec![CheckLine {
                title: "Apple ID".into(),
                state: "ok".into(),
                detail: "ivan.petrov@icloud.com".into(),
            }],
            log_tail: vec!["password=secret".into()],
        });
        assert!(!text.contains("ivan.petrov@"));
        assert!(text.contains("@icloud.com"));
    }
}
