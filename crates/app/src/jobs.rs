//! Background jobs: downloads, installs and anything else that streams output.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub id: String,
    /// `download`, `install`, `login`.
    pub kind: String,
    pub title: String,
    /// `running`, `done`, `error`.
    pub state: String,
    /// 0..=100, or -1 when the tool does not report progress.
    pub percent: i32,
    pub detail: String,
    pub log: Vec<String>,
    #[serde(rename = "startedAt")]
    pub started_at: u64,
    /// App Store id, when the job belongs to one app (downloads).
    #[serde(rename = "appId", skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    /// Device name the download should be installed on afterwards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn new_job(kind: &str, title: &str) -> Job {
    Job {
        id: format!("{}-{}", kind, now_ms()),
        kind: kind.to_string(),
        title: title.to_string(),
        state: "running".to_string(),
        percent: -1,
        detail: "Готовим…".to_string(),
        log: Vec::new(),
        started_at: now_ms(),
        app_id: None,
        target: None,
    }
}

impl crate::state::AppState {
    pub fn push_job(&self, job: Job) -> Job {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        // Keep the drawer finite; finished jobs fall off after 40 entries.
        if jobs.len() > 40 {
            jobs.retain(|j| j.state == "running");
        }
        jobs.push(job.clone());
        job
    }

    pub fn job_line(&self, id: &str, line: &str) {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = jobs.iter_mut().find(|j| j.id == id) {
            if let Some(pct) = parse_percent(line) {
                job.percent = pct;
            }
            job.detail = line.chars().take(200).collect();
            job.log.push(line.to_string());
            if job.log.len() > 200 {
                job.log.remove(0);
            }
        }
    }

    pub fn finish_job(&self, id: &str, ok: bool, detail: &str) {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = jobs.iter_mut().find(|j| j.id == id) {
            job.state = if ok { "done" } else { "error" }.to_string();
            job.percent = if ok { 100 } else { job.percent };
            job.detail = detail.to_string();
            job.log.push(detail.to_string());
        }
    }

    pub fn jobs_snapshot(&self) -> Vec<Job> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Pull a percentage out of tool output (`45%`, `45 %`, `[45%]`).
pub fn parse_percent(line: &str) -> Option<i32> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(\d{1,3})\s?%").unwrap());
    let caps = re.captures(line)?;
    caps.get(1)?.as_str().parse::<i32>().ok().filter(|v| *v <= 100)
}
