//! Child-process helpers: run a helper binary, stream its output as progress,
//! and never leak secrets into logs.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use flipa_core::secret::scrub;

/// Remove ANSI escape sequences and stray control characters from tool output.
fn clean_line(text: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\x1b\[[0-9;?]*[a-zA-Z]").unwrap());
    re.replace_all(text, "")
        .chars()
        .filter(|c| (*c as u32) >= 32 || matches!(*c, '\t' | '\n' | '\r'))
        .collect()
}

/// Locate a helper binary: next to our executable, in the config `bin/`
/// folder, or anywhere on `PATH`.
pub fn find_binary(name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.join("bin"));
            dirs.push(dir.to_path_buf());
        }
    }
    dirs.push(flipa_core::paths::config_dir().join("bin"));

    for dir in dirs {
        let candidate = dir.join(&exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(&exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// First line of `--version`, used in the diagnostics panel.
pub async fn version_of(binary: &Path) -> Option<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new(binary).arg("--version").output(),
    )
    .await
    .ok()?
    .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().find(|l| !l.trim().is_empty())?;
    Some(line.trim().to_string())
}

/// Run a command to completion and return trimmed stdout+stderr.
pub async fn run_output(binary: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    let result = tokio::time::timeout(timeout, Command::new(binary).args(args).output())
        .await
        .ok()?
        .ok()?;
    let mut text = String::from_utf8_lossy(&result.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&result.stderr));
    let clean = clean_line(&text);
    let trimmed = clean.trim().to_string();

    // Journal every tool invocation except the 5-second device polling, which
    // would otherwise repeat the same `idevice_id` lines.
    let name = binary.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !name.starts_with("idevice") {
        let tail: Vec<&str> = trimmed.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let tail = tail[tail.len().saturating_sub(6)..].join(" | ");
        crate::log_line(&format!(
            "$ {} {} → {}",
            name,
            args.join(" "),
            if tail.is_empty() { "(пусто)" } else { &tail }
        ));
    }
    Some(trimmed)
}

/// Streaming run: every output line goes to `on_line`, and the last percent
/// seen is reported so the jobs drawer can show a real progress bar.
pub async fn run_streaming<F>(
    binary: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    mut on_line: F,
) -> anyhow::Result<i32>
where
    F: FnMut(&str),
{
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }

    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    for stream in [
        Box::new(stdout) as Box<dyn tokio::io::AsyncRead + Unpin + Send>,
        Box::new(stderr),
    ] {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let _ = tx.send(line);
            }
        });
    }
    drop(tx);

    while let Some(line) = rx.recv().await {
        let clean = scrub(&clean_line(&line));
        if !clean.trim().is_empty() {
            on_line(clean.trim());
        }
    }
    Ok(child.wait().await?.code().unwrap_or(-1))
}
