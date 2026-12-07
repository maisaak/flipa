//! Apple ID sign-in.
//!
//! On Windows there is no interactive terminal: the app calls
//! `auth login -e <mail> -p <pass> --debug` once, reads Apple's `failureType`
//! and `customerMessage`, and — when Apple asks for a two-factor code — calls
//! `auth login … --auth-code <code>` a second time.
//!
//! The password is registered as a secret so it never reaches the log. The
//! login itself runs in the background so the window can poll
//! `/api/login-status` instead of holding one long request.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::process::Command;

use flipa_core::secret::{add_secret, scrub};

use crate::jobs::now_ms;
use crate::state::Shared;
use crate::tools::{auth_info, ipatool};

const WRONG_PASSWORD: &str = "Неверный пароль Apple ID — Apple его не приняла, поэтому и код не придёт. Проверь раскладку и Caps Lock или войди с этим паролем на icloud.com.";
const NO_ANSWER: &str =
    "Apple не ответила на вход. Проверьте интернет, VPN и попробуйте ещё раз через минуту.";

#[derive(Debug, Clone, Serialize)]
pub struct LoginStatus {
    pub id: String,
    pub running: bool,
    pub elapsed: u64,
    #[serde(skip_serializing_if = "is_false")]
    pub gone: bool,
    pub ok: bool,
    #[serde(rename = "needCode")]
    pub need_code: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl LoginStatus {
    fn gone(id: &str) -> Self {
        Self {
            id: id.to_string(),
            running: false,
            elapsed: 0,
            gone: true,
            ok: false,
            need_code: false,
            error: None,
            hint: None,
        }
    }
}

pub struct LoginSession {
    pub id: String,
    pub email: String,
    /// Kept only while Apple is waiting for the two-factor code.
    password: Option<String>,
    pub started: Instant,
    pub running: bool,
    pub ok: bool,
    pub need_code: bool,
    pub error: Option<String>,
    pub hint: Option<String>,
}

impl LoginSession {
    fn snapshot(&self) -> LoginStatus {
        LoginStatus {
            id: self.id.clone(),
            running: self.running,
            elapsed: self.started.elapsed().as_secs(),
            gone: false,
            ok: self.ok,
            need_code: self.need_code,
            error: self.error.clone(),
            hint: self.hint.clone(),
        }
    }
}

/// Start a background login. Returns the id the window polls.
pub async fn start(state: Shared, email: String, password: String) -> Result<String, String> {
    let Some(bin) = ipatool() else {
        return Err("Не найден ipatool — вход в Apple ID невозможен".into());
    };
    add_secret(&password);

    let id = format!("login-{}", now_ms());
    let session = LoginSession {
        id: id.clone(),
        email: email.clone(),
        password: Some(password.clone()),
        started: Instant::now(),
        running: true,
        ok: false,
        need_code: false,
        error: None,
        hint: None,
    };
    // A new login replaces (and thereby cancels) the previous one.
    *state.login.lock().await = Some(session);

    let task_id = id.clone();
    tokio::spawn(async move {
        run_login(state, bin, email, password, task_id).await;
    });
    Ok(id)
}

async fn run_login(state: Shared, bin: PathBuf, email: String, password: String, id: String) {
    add_secret(&password);

    // First pass: `--debug` so Apple's failure fields are visible.
    let debug = attempt(&bin, &email, &password, None, true).await;
    match debug {
        None => {
            set_result(&state, &id, false, false, Some(NO_ANSWER.to_string()), Some(NO_ANSWER.to_string())).await;
            return;
        }
        Some(text) if text.trim().is_empty() => {
            set_result(&state, &id, false, false, Some(NO_ANSWER.to_string()), Some(NO_ANSWER.to_string())).await;
            return;
        }
        Some(text) if !unknown_option(&text) => {
            let (failure, message) = apple_failure(&text);
            crate::log_line(&format!(
                "вход: ответ Apple (failureType={failure:?}, сообщение={message:?})"
            ));
            if !failure.is_empty() || bad_password(&message) {
                set_result(&state, &id, false, false, Some("Bad login".to_string()), Some(WRONG_PASSWORD.into()))
                    .await;
                return;
            }
            if finish_ok(&state, &id, &email).await {
                return;
            }
            if asks_for_code(&text) {
                // Keep the session (and password) open until the code arrives.
                set_result(&state, &id, false, true, None, None).await;
                return;
            }
            let mut detail = filter_err_lines(&text);
            if detail.trim().is_empty() && !message.is_empty() {
                detail = message;
            }
            let detail = scrub(&last_lines(&detail, 3));
            set_result(
                &state,
                &id,
                false,
                false,
                Some(if detail.is_empty() { NO_ANSWER.to_string() } else { detail }),
                None,
            )
            .await;
            return;
        }
        // `--debug` is unknown to this ipatool: fall through to the plain call.
        Some(_) => {}
    }

    // Second pass for old ipatool builds: no `--debug`.
    let Some(out) = attempt(&bin, &email, &password, None, false).await else {
        set_result(&state, &id, false, false, Some(NO_ANSWER.to_string()), Some(NO_ANSWER.to_string())).await;
        return;
    };
    if out.trim().is_empty() {
        set_result(&state, &id, false, false, Some(NO_ANSWER.to_string()), Some(NO_ANSWER.to_string())).await;
        return;
    }
    if finish_ok(&state, &id, &email).await {
        return;
    }
    if asks_for_code(&out) {
        set_result(&state, &id, false, true, None, None).await;
        return;
    }
    let detail = scrub(&last_lines(&out.replace("Enter password:", ""), 4));
    set_result(
        &state,
        &id,
        false,
        false,
        Some(if detail.is_empty() { NO_ANSWER.to_string() } else { detail }),
        None,
    )
    .await;
}

/// Finish the second factor: run `auth login … --auth-code`.
pub async fn submit_code(state: Shared, id: &str, code: &str) -> Result<LoginStatus, String> {
    let (bin, email, password) = {
        let guard = state.login.lock().await;
        let Some(session) = guard.as_ref() else {
            return Err("Вход не начат".into());
        };
        if session.id != id {
            return Err("Сессия входа устарела".into());
        }
        if !session.need_code {
            return Err("Apple не запрашивала код".into());
        }
        let Some(password) = session.password.clone() else {
            return Err("Сессия входа закрыта".into());
        };
        let Some(bin) = ipatool() else {
            return Err("Не найден ipatool".into());
        };
        (bin, session.email.clone(), password)
    };
    add_secret(code);

    // The password is no longer needed once the code is being checked.
    {
        let mut guard = state.login.lock().await;
        if let Some(session) = guard.as_mut() {
            session.password = None;
            session.need_code = false;
        }
    }

    let out = attempt(&bin, &email, &password, Some(code.trim()), false).await;
    let Some(out) = out else {
        return Ok(store_result(&state, id, false, false, Some(NO_ANSWER.to_string()), Some(NO_ANSWER.to_string()))
            .await
            .unwrap_or_else(|| LoginStatus::gone(id)));
    };

    if finish_ok(&state, id, &email).await {
        return current(&state, id).await.ok_or_else(|| "Сессия входа закрыта".to_string());
    }

    let detail = scrub(&last_lines(&out.replace("Enter password:", ""), 4));
    Ok(store_result(
        &state,
        id,
        false,
        false,
        Some(if detail.is_empty() { NO_ANSWER.to_string() } else { detail }),
        None,
    )
    .await
    .unwrap_or_else(|| LoginStatus::gone(id)))
}

pub async fn status(state: &Shared, id: &str) -> LoginStatus {
    current(state, id).await.unwrap_or_else(|| LoginStatus::gone(id))
}

async fn current(state: &Shared, id: &str) -> Option<LoginStatus> {
    let guard = state.login.lock().await;
    guard.as_ref().filter(|s| s.id == id).map(LoginSession::snapshot)
}

/// Verify the login by asking ipatool who is signed in. On success writes the
/// `~/.ipatool/login` marker and runs `kbsync --refresh`.
async fn finish_ok(state: &Shared, id: &str, email: &str) -> bool {
    let account = auth_info().await;
    if !account.logged_in || !account.email.eq_ignore_ascii_case(email) {
        return false;
    }
    write_login_marker();
    if let Some(bin) = ipatool() {
        let _ = crate::proc::run_output(&bin, &["kbsync", "--refresh"], Duration::from_secs(30)).await;
    }
    *state.account.lock().await = account;
    set_result(state, id, true, false, None, None).await;
    crate::log_line("вход выполнен");
    true
}

async fn set_result(
    state: &Shared,
    id: &str,
    ok: bool,
    need_code: bool,
    error: Option<String>,
    hint: Option<String>,
) {
    let _ = store_result(state, id, ok, need_code, error, hint).await;
}

async fn store_result(
    state: &Shared,
    id: &str,
    ok: bool,
    need_code: bool,
    error: Option<String>,
    hint: Option<String>,
) -> Option<LoginStatus> {
    let mut guard = state.login.lock().await;
    let session = guard.as_mut()?;
    if session.id != id {
        return None;
    }
    session.ok = ok;
    session.need_code = need_code;
    session.running = need_code;
    session.error = error;
    session.hint = hint;
    if !need_code {
        session.password = None;
    }
    Some(session.snapshot())
}

/// One `ipatool auth login` invocation. `None` means the process could not be
/// started or did not finish in time.
async fn attempt(
    bin: &Path,
    email: &str,
    password: &str,
    code: Option<&str>,
    debug: bool,
) -> Option<String> {
    let mut args: Vec<&str> = vec!["auth", "login", "-e", email, "-p", password];
    if let Some(code) = code {
        args.push("--auth-code");
        args.push(code);
    }
    if debug {
        args.push("--debug");
    }
    let output = tokio::time::timeout(
        Duration::from_secs(180),
        Command::new(bin).args(&args).stdin(Stdio::null()).output(),
    )
    .await
    .ok()?
    .ok()?;

    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Some(clean_output(&text))
}

fn clean_output(text: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\x1b\[[0-9;?]*[a-zA-Z]").unwrap());
    re.replace_all(text, "")
        .replace('\r', "\n")
        .replace('\x00', "")
}

fn unknown_option(text: &str) -> bool {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)(unknown|unrecognized|invalid) (option|argument|flag)|following arguments were not expected|run with --help",
        )
        .unwrap()
    });
    re.is_match(text)
}

fn apple_failure(text: &str) -> (String, String) {
    static FAILURE: OnceLock<regex::Regex> = OnceLock::new();
    static MESSAGE: OnceLock<regex::Regex> = OnceLock::new();
    let failure = FAILURE.get_or_init(|| {
        regex::Regex::new(
            r#"failureType(?:</key>\s*<string>|"\s*[:=]\s*"|\s*[:=]\s*)([^<"\n,}]*)"#,
        )
        .unwrap()
    });
    let message = MESSAGE.get_or_init(|| {
        regex::Regex::new(
            r#"customerMessage(?:</key>\s*<string>|"\s*[:=]\s*"|\s*[:=]\s*)([^<"\n}]*)"#,
        )
        .unwrap()
    });
    let last = |re: &regex::Regex| {
        re.captures_iter(text)
            .last()
            .map(|caps| caps[1].trim().to_string())
            .unwrap_or_default()
    };
    (last(failure), last(message))
}

fn bad_password(message: &str) -> bool {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?i)incorrect|неправильн|неверн").unwrap());
    re.is_match(message)
}

fn filter_err_lines(text: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"(?i)^(error|err\b)|bad login|failed|rejected|unrecognized").unwrap()
    });
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && line.len() < 300 && re.is_match(line))
        .collect::<Vec<_>>()
        .join("\n")
}

fn asks_for_code(text: &str) -> bool {
    let low = text.to_lowercase();
    low.contains("two-factor")
        || low.contains("auth-code")
        || low.contains("2fa")
        || low.contains("verification code")
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

fn ipatool_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .map(|home| home.join(".ipatool"))
}

fn write_login_marker() {
    if let Some(dir) = ipatool_home() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("login"), b"");
    }
}
