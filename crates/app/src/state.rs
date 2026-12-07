//! Shared application state.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};

use flipa_core::catalog::Catalog;
use flipa_core::library::LibraryIndex;

use crate::jobs::Job;
use crate::login::LoginSession;

pub type Shared = Arc<AppState>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(rename = "autoUpdate")]
    pub auto_update: bool,
    #[serde(rename = "reportEnabled")]
    pub report_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_update: true,
            report_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Account {
    pub logged_in: bool,
    pub email: String,
    pub name: String,
    pub storefront: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Device {
    pub udid: String,
    pub name: String,
    pub model: String,
    pub ios: String,
    pub connected: bool,
    pub network: bool,
    #[serde(default)]
    pub wifi: bool,
    pub trusted: bool,
    #[serde(default)]
    pub free: u64,
    #[serde(default)]
    pub total: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ToolStatus {
    pub found: bool,
    pub version: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ToolsStatus {
    pub ipatool: ToolStatus,
    pub installer: ToolStatus,
    pub usbmuxd: ToolStatus,
}

pub struct AppState {
    pub token: String,
    pub version: String,
    pub started: Instant,
    pub config_dir: PathBuf,
    pub library_dir: PathBuf,
    pub log_dir: PathBuf,

    pub catalog: RwLock<Catalog>,
    pub settings: Mutex<Settings>,
    pub library_index: Mutex<LibraryIndex>,
    pub jobs: std::sync::Mutex<Vec<Job>>,
    pub account: Mutex<Account>,
    pub login: Mutex<Option<LoginSession>>,
    pub devices: Mutex<Option<(Instant, Vec<Device>)>>,
    pub tools: Mutex<Option<(Instant, ToolsStatus)>>,
    pub tools_install: Mutex<crate::tools_install::ToolInstall>,
    pub quit: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

impl AppState {
    pub fn new(token: String, quit: tokio::sync::oneshot::Sender<()>) -> Shared {
        let settings = load_settings();
        Arc::new(Self {
            token,
            version: env!("CARGO_PKG_VERSION").to_string(),
            started: Instant::now(),
            config_dir: flipa_core::paths::config_dir(),
            library_dir: flipa_core::paths::library_dir(),
            log_dir: flipa_core::paths::log_dir(),
            catalog: RwLock::new(Catalog::default()),
            settings: Mutex::new(settings),
            library_index: Mutex::new(LibraryIndex::load()),
            jobs: std::sync::Mutex::new(Vec::new()),
            account: Mutex::new(Account::default()),
            login: Mutex::new(None),
            devices: Mutex::new(None),
            tools: Mutex::new(None),
            tools_install: Mutex::new(crate::tools_install::ToolInstall::default()),
            quit: Mutex::new(Some(quit)),
        })
    }
}

fn settings_path() -> PathBuf {
    flipa_core::paths::config_dir().join("settings.json")
}

pub fn load_settings() -> Settings {
    std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &Settings) {
    let path = settings_path();
    if let Ok(text) = serde_json::to_string_pretty(settings) {
        let _ = std::fs::write(path, text);
    }
}
