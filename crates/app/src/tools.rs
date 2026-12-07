//! Wrappers around the helper binaries: `ipatool` for the App Store and
//! `idevice*` from libimobiledevice for the iPhone.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use flipa_core::ipa::{final_name, read_ipa};
use flipa_core::paths;
use flipa_core::version::is_newer;

use crate::jobs::new_job;
use crate::proc::{find_binary, run_output, run_streaming, version_of};
use crate::state::{Account, Device, Shared, ToolStatus, ToolsStatus};

const IPATOOL: &str = "ipatool";
const IDEVICE_ID: &str = "idevice_id";
const IDEVICE_INFO: &str = "ideviceinfo";
const IDEVICE_INSTALLER: &str = "ideviceinstaller";

pub fn ipatool() -> Option<PathBuf> {
    find_binary(IPATOOL)
}

pub fn installer() -> Option<PathBuf> {
    find_binary(IDEVICE_INSTALLER)
}

fn idevice_id() -> Option<PathBuf> {
    find_binary(IDEVICE_ID)
}

fn idevice_info() -> Option<PathBuf> {
    find_binary(IDEVICE_INFO)
}

/// Tool availability, cached for a minute (each check spawns a process).
pub async fn tools_status(state: &Shared) -> ToolsStatus {
    {
        let guard = state.tools.lock().await;
        if let Some((at, status)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(60) {
                return status.clone();
            }
        }
    }

    let mut status = ToolsStatus::default();
    if let Some(bin) = ipatool() {
        status.ipatool = ToolStatus {
            found: true,
            version: version_of(&bin).await.unwrap_or_default(),
        };
    }
    if let Some(bin) = installer() {
        status.installer = ToolStatus {
            found: true,
            version: version_of(&bin).await.unwrap_or_default(),
        };
    }
    status.usbmuxd = ToolStatus {
        found: idevice_id().is_some(),
        version: String::new(),
    };

    *state.tools.lock().await = Some((Instant::now(), status.clone()));
    status
}

/// `ipatool auth info` → account state.
pub async fn auth_info() -> Account {
    let Some(bin) = ipatool() else {
        return Account::default();
    };
    let Some(text) = run_output(&bin, &["auth", "info"], Duration::from_secs(20)).await else {
        return Account::default();
    };

    static EMAIL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static NAME: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static STOREFRONT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let email = EMAIL.get_or_init(|| regex::Regex::new(r"[\w.+-]+@[\w.-]+\.\w+").unwrap());
    let name = NAME.get_or_init(|| regex::Regex::new(r"(?m)^\s*name\s*=\s*(.+)$").unwrap());
    let storefront =
        STOREFRONT.get_or_init(|| regex::Regex::new(r"(?m)^\s*storefront\s*=\s*(\w+)").unwrap());

    Account {
        logged_in: text.contains("success=true"),
        email: email
            .find(&text)
            .map(|m| m.as_str().to_string())
            .unwrap_or_default(),
        name: name
            .captures(&text)
            .map(|c| c[1].trim().trim_matches('"').to_string())
            .unwrap_or_default(),
        storefront: storefront
            .captures(&text)
            .map(|c| c[1].to_string())
            .unwrap_or_default(),
    }
}

pub async fn refresh_account(state: &Shared) -> Account {
    let account = auth_info().await;
    *state.account.lock().await = account.clone();
    account
}

/// Connected iPhones over USB and Wi-Fi, cached for three seconds.
pub async fn devices(state: &Shared, force: bool) -> Vec<Device> {
    if !force {
        let guard = state.devices.lock().await;
        if let Some((at, list)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(3) {
                return list.clone();
            }
        }
    }

    let mut list: Vec<Device> = Vec::new();
    if let (Some(id_bin), Some(info_bin)) = (idevice_id(), idevice_info()) {
        static UDID: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        static TRUST: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        static IOS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let udid_re =
            UDID.get_or_init(|| regex::Regex::new(r"^[0-9A-Fa-f-]{20,}$").unwrap());
        let trust_re = TRUST.get_or_init(|| {
            regex::Regex::new(r"(?i)pair|trust|lockdown|password protected|invalid host|user denied")
                .unwrap()
        });
        let ios_re = IOS.get_or_init(|| regex::Regex::new(r"^\d+(\.\d+)+$").unwrap());

        for network in [false, true] {
            let flag = if network { "-n" } else { "-l" };
            let Some(out) = run_output(&id_bin, &[flag], Duration::from_secs(5)).await else {
                continue;
            };
            for line in out.lines() {
                let udid = match line.split_whitespace().next() {
                    Some(udid) if udid_re.is_match(udid) => udid.to_string(),
                    _ => continue,
                };
                if let Some(existing) = list.iter_mut().find(|d| d.udid == udid) {
                    if network {
                        existing.wifi = true;
                    }
                    continue;
                }

                let mut base: Vec<String> = Vec::new();
                if network {
                    base.push("-n".into());
                }
                base.push("-u".into());
                base.push(udid.clone());

                let name = info_key(&info_bin, &base, "DeviceName").await;
                if trust_re.is_match(&name) || name.contains("ERROR") {
                    // Visible, but "Trust this computer" was not confirmed yet.
                    list.push(Device {
                        udid,
                        name: "iPhone".into(),
                        model: String::new(),
                        ios: "?".into(),
                        connected: true,
                        network,
                        wifi: false,
                        trusted: false,
                        free: 0,
                        total: 0,
                    });
                    continue;
                }

                let model = info_key(&info_bin, &base, "ProductType").await;
                let version = info_key(&info_bin, &base, "ProductVersion").await;
                let ios = if ios_re.is_match(version.trim()) {
                    version.trim().to_string()
                } else {
                    "?".to_string()
                };
                let (free, total) = disk_usage(&info_bin, &base, &udid).await;

                list.push(Device {
                    udid,
                    name: if name.trim().is_empty() {
                        "iPhone".to_string()
                    } else {
                        name.trim().to_string()
                    },
                    model,
                    ios,
                    connected: true,
                    network,
                    wifi: false,
                    trusted: true,
                    free,
                    total,
                });
            }
        }
    }

    *state.devices.lock().await = Some((Instant::now(), list.clone()));
    list
}

async fn info_key(bin: &std::path::Path, base: &[String], key: &str) -> String {
    let mut args = base.to_vec();
    args.push("-k".into());
    args.push(key.into());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_output(bin, &refs, Duration::from_secs(5))
        .await
        .unwrap_or_default()
}

/// `ideviceinfo -q com.apple.disk_usage`, cached for a minute per UDID.
async fn disk_usage(bin: &std::path::Path, base: &[String], udid: &str) -> (u64, u64) {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, (u64, u64, u64)>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(map) = cache.lock() {
        if let Some((free, total, at)) = map.get(udid) {
            if now.saturating_sub(*at) < 60 {
                return (*free, *total);
            }
        }
    }

    let mut args = base.to_vec();
    args.extend(["-q".into(), "com.apple.disk_usage".into()]);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run_output(bin, &refs, Duration::from_secs(8)).await.unwrap_or_default();
    let field = |keys: &[&str]| -> u64 {
        for line in out.lines() {
            let line = line.trim();
            for key in keys {
                if let Some(rest) = line.strip_prefix(key).and_then(|r| r.strip_prefix(':')) {
                    if let Ok(value) = rest.trim().parse::<u64>() {
                        return value;
                    }
                }
            }
        }
        0
    };
    let free = field(&["AmountDataAvailable", "TotalDataAvailable"]);
    let total = field(&["TotalDiskCapacity", "TotalDataCapacity"]);
    if let Ok(mut map) = cache.lock() {
        map.insert(udid.to_string(), (free, total, now));
    }
    (free, total)
}

#[derive(Debug, Serialize)]
pub struct DeviceApp {
    #[serde(rename = "bundleId")]
    pub bundle_id: String,
    pub name: String,
    pub version: String,
}

/// Apps installed on the phone, from `ideviceinstaller -u <udid> list`.
pub async fn device_apps(udid: &str, network: bool) -> Vec<DeviceApp> {
    let Some(bin) = installer() else {
        return Vec::new();
    };
    let mut args: Vec<&str> = Vec::new();
    if network {
        args.push("-n");
    }
    args.extend(["-u", udid, "list"]);
    let Some(out) = run_output(&bin, &args, Duration::from_secs(20)).await else {
        return Vec::new();
    };
    out.lines()
        .filter_map(|line| {
            let mut parts = line.split(',').map(str::trim);
            let bundle_id = parts.next()?.to_string();
            let version = parts.next().unwrap_or("").to_string();
            let name = parts.next().unwrap_or("").to_string();
            if bundle_id.starts_with("com.") || bundle_id.contains('.') {
                Some(DeviceApp {
                    bundle_id,
                    name,
                    version,
                })
            } else {
                None
            }
        })
        .collect()
}

/// A download request; unfinished ones are kept on disk and resumed after a
/// restart.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DownloadRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "versionId", default)]
    pub version_id: String,
    #[serde(rename = "versionLabel", default)]
    pub version_label: String,
    #[serde(default)]
    pub batch: String,
    /// Install on this phone right after the download finishes.
    #[serde(default)]
    pub install: Option<InstallTarget>,
    #[serde(default)]
    pub key: String,
}

/// The subset of a [`Device`] needed to install after a download.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstallTarget {
    #[serde(default)]
    pub udid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub ios: String,
    #[serde(default)]
    pub network: bool,
}

fn queue_path() -> PathBuf {
    paths::config_dir().join("queue.json")
}

/// At most two downloads at once.
fn download_sem() -> &'static tokio::sync::Semaphore {
    static SEM: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    SEM.get_or_init(|| tokio::sync::Semaphore::new(2))
}

/// Read/modify/write `queue.json` under one process-wide lock.
fn queue_edit<F: FnOnce(&mut BTreeMap<String, DownloadRequest>)>(edit: F) {
    static LOCK: OnceLock<StdMutex<()>> = OnceLock::new();
    let lock = LOCK.get_or_init(|| StdMutex::new(()));
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut map: BTreeMap<String, DownloadRequest> = std::fs::read_to_string(queue_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    edit(&mut map);
    if let Ok(text) = serde_json::to_string(&map) {
        let _ = std::fs::write(queue_path(), text);
    }
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn valid_udid(udid: &str) -> bool {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^[0-9A-Fa-f-]{20,}$").unwrap())
        .is_match(udid)
}

/// Move a file between folders; across drives fall back to copy + delete.
fn move_file(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let mut part = dst.as_os_str().to_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    if let Err(error) = std::fs::copy(src, &part) {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&part, dst) {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }
    std::fs::remove_file(src)
}

fn list_ipas(dir: &std::path::Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .map(|e| e.eq_ignore_ascii_case("ipa"))
                    .unwrap_or(false)
        })
        .collect();
    files.sort();
    files
}

/// A running download for this app (and optional install target), used to
/// deduplicate repeated clicks. Selected-version downloads are never merged.
pub fn active_download(state: &Shared, id: &str, target: Option<&str>) -> Option<String> {
    state
        .jobs_snapshot()
        .into_iter()
        .rev()
        .find(|job| {
            job.kind == "download"
                && job.state == "running"
                && job.app_id.as_deref() == Some(id)
                && job.target.as_deref() == target
        })
        .map(|job| job.id)
}

/// Queue a download and start its job. Returns the job id.
pub async fn enqueue(state: Shared, req: DownloadRequest) -> Result<String, String> {
    if req.id.is_empty() {
        return Err("неверный ID".into());
    }
    let key = format!("{}-{}-{}", now_nanos(), req.id, req.version_id);
    let mut req = DownloadRequest {
        key: key.clone(),
        ..req
    };
    // The queue only keeps the download itself; install-after is not resumed.
    let saved = DownloadRequest {
        install: None,
        ..req.clone()
    };
    queue_edit(|map| {
        map.insert(key.clone(), saved);
    });

    let catalog_name = {
        let catalog = state.catalog.read().await;
        catalog.name_by_id(&req.id).map(str::to_string)
    };
    let mut title = if !req.name.trim().is_empty() {
        req.name.trim().to_string()
    } else if let Some(name) = catalog_name.as_deref().filter(|name| !name.trim().is_empty()) {
        name.to_string()
    } else {
        req.id.clone()
    };
    if !req.version_label.is_empty() {
        title.push(' ');
        title.push_str(&req.version_label);
    }
    if req.install.as_ref().is_some_and(|install| !valid_udid(&install.udid)) {
        req.install = None;
    }

    let mut job = new_job("download", &format!("Загрузка: {title}"));
    let job_id = job.id.clone();
    job.app_id = Some(req.id.clone());
    job.target = req.install.as_ref().map(|install| install.name.clone());
    state.push_job(job);

    let task_state = state.clone();
    let task_id = job_id.clone();
    tokio::spawn(async move {
        let result = run_download(task_state.clone(), &task_id, &req).await;
        queue_edit(|map| {
            map.remove(&key);
        });
        match result {
            Ok(detail) => task_state.finish_job(&task_id, true, &detail),
            Err(error) => task_state.finish_job(&task_id, false, &error),
        }
    });

    Ok(job_id)
}

/// Resume downloads interrupted by closing the program.
pub async fn resume_queue(state: Shared) {
    let mut pending: Vec<DownloadRequest> = Vec::new();
    queue_edit(|map| {
        for (key, req) in map.iter() {
            let mut req = req.clone();
            req.key = key.clone();
            req.install = None;
            pending.push(req);
        }
        map.clear();
    });
    pending.sort_by(|a, b| a.key.cmp(&b.key));
    let count = pending.len();
    for req in pending {
        let _ = enqueue(state.clone(), req).await;
    }
    if count > 0 {
        crate::log_line(&format!("продолжаю {count} загрузок после перезапуска"));
    }
}

async fn run_download(
    state: Shared,
    job_id: &str,
    req: &DownloadRequest,
) -> Result<String, String> {
    let Some(bin) = ipatool() else {
        return Err("Не найден ipatool — положите его в папку bin рядом с программой".into());
    };
    // At most two downloads at once.
    state.job_line(job_id, "В очереди…");
    let _permit = download_sem()
        .acquire()
        .await
        .map_err(|e| e.to_string())?;

    // Downloading requires a signed-in account; its e-mail goes into the final
    // file name.
    let account = auth_info().await;
    if !account.logged_in {
        return Err("Сначала войдите в Apple ID".into());
    }

    let work = paths::tool_base(&state.library_dir);
    let tmp_dir = work.join(format!("flipa-download-{job_id}"));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir)
        .map_err(|e| format!("Не удалось создать временную папку: {e}"))?;

    let result = download_and_install(&state, job_id, req, &bin, &tmp_dir, &account.email).await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
    result
}

async fn download_and_install(
    state: &Shared,
    job_id: &str,
    req: &DownloadRequest,
    bin: &std::path::Path,
    tmp_dir: &std::path::Path,
    account: &str,
) -> Result<String, String> {
    state.job_line(job_id, "Получаю лицензию и ссылку на файл…");

    let out_file = tmp_dir.join("app.ipa");
    let out_str = out_file.to_string_lossy().to_string();
    let mut args: Vec<&str> = vec!["download", "-i", req.id.as_str(), "-o", out_str.as_str()];
    if req.version_id.is_empty() {
        // Claim a free app when the account does not own it yet.
        args.push("--purchase");
    } else {
        args.push("--external-version-id");
        args.push(req.version_id.as_str());
    }

    let lines_state = state.clone();
    let jid = job_id.to_string();
    let code = run_streaming(bin, &args, Some(tmp_dir), move |line| {
        lines_state.job_line(&jid, line);
    })
    .await;
    if let Err(error) = code {
        return Err(error.to_string());
    }

    let ipas = list_ipas(tmp_dir);
    if ipas.is_empty() {
        return Err("ipatool не создал файл IPA".into());
    }

    let catalog_name = {
        let catalog = state.catalog.read().await;
        catalog.name_by_id(&req.id).map(str::to_string)
    };
    let mut saved: Vec<String> = Vec::new();
    for ipa in ipas {
        let meta = read_ipa(&ipa);
        // `firstNonEmpty(req.Name, nameFromLists(ID), meta.Name)`.
        let display = if !req.name.trim().is_empty() {
            req.name.clone()
        } else if let Some(name) = catalog_name.as_deref().filter(|name| !name.trim().is_empty()) {
            name.to_string()
        } else {
            meta.name.clone()
        };
        let file_name = final_name(&display, &meta, account);
        let destination = state.library_dir.join(&file_name);
        let _ = std::fs::remove_file(&destination);
        move_file(&ipa, &destination)
            .map_err(|e| format!("Не удалось сохранить: {e}"))?;
        saved.push(file_name.clone());
        {
            let mut index = state.library_index.lock().await;
            index.add(&req.id, &file_name);
            index.save();
        }
        if !meta.min_os.is_empty() {
            let platform = if meta.platform.is_empty() {
                "iOS"
            } else {
                meta.platform.as_str()
            };
            state.job_line(
                job_id,
                &format!("Минимальная версия {platform}: {}", meta.min_os),
            );
        }

        if let Some(install) = &req.install {
            // The phone must be at least as new as the archive requires.
            if !meta.min_os.is_empty()
                && install.ios != "?"
                && is_newer(&meta.min_os, &install.ios)
            {
                return Err(format!(
                    "Скачано в библиотеку, но эта версия требует iOS {}, а на {} — iOS {}. Выберите более старую версию",
                    meta.min_os, install.name, install.ios
                ));
            }
            state.job_line(job_id, &format!("Ставлю на {}", install.name));
            install_file(state, job_id, install, &destination).await?;
            return Ok(format!(
                "Готово: скачано и установлено на {}",
                install.name
            ));
        }
    }

    Ok(format!("Сохранено в библиотеку: {}", saved.join(", ")))
}

/// `ideviceinstaller [-n] -u <udid> install <path>`.
async fn install_file(
    state: &Shared,
    job_id: &str,
    install: &InstallTarget,
    path: &std::path::Path,
) -> Result<(), String> {
    let Some(bin) = installer() else {
        return Err("Не найден ideviceinstaller — положите его в папку bin".into());
    };
    let path_str = path.to_string_lossy().to_string();
    let mut args: Vec<&str> = Vec::new();
    if install.network {
        args.push("-n");
    }
    args.extend(["-u", install.udid.as_str(), "install", path_str.as_str()]);
    let lines_state = state.clone();
    let jid = job_id.to_string();
    let code = run_streaming(&bin, &args, None, move |line| {
        lines_state.job_line(&jid, line);
    })
    .await
    .map_err(|e| e.to_string())?;
    if code == 0 {
        Ok(())
    } else {
        Err(format!("скачано в библиотеку, но установка не удалась: ideviceinstaller вернул код {code}"))
    }
}

/// Start an install job on the connected phone.
pub async fn start_install(state: Shared, file: String) -> Result<String, String> {
    let all = devices(&state, true).await;
    let device = all
        .iter()
        .find(|d| d.trusted)
        .cloned()
        .or_else(|| all.into_iter().next());
    let Some(device) = device else {
        return Err("iPhone не подключён".into());
    };
    let path = state.library_dir.join(&file);
    if !path.is_file() {
        return Err("Файл не найден в библиотеке".into());
    }
    let Some(bin) = installer() else {
        return Err("Не найден ideviceinstaller — положите его в папку bin".into());
    };

    let job = new_job("install", &format!("Установка {file}"));
    let job_id = job.id.clone();
    state.push_job(job);
    let task_id = job_id.clone();

    tokio::spawn(async move {
        let path_str = path.to_string_lossy().to_string();
        let udid = device.udid.clone();
        let lines_state = state.clone();
        let jid = task_id.clone();
        let mut args: Vec<&str> = Vec::new();
        if device.network {
            args.push("-n");
        }
        args.extend(["-u", udid.as_str(), "install", path_str.as_str()]);
        let code = run_streaming(&bin, &args, None, move |line| {
            lines_state.job_line(&jid, line);
        })
        .await;

        match code {
            Ok(0) => state.finish_job(&task_id, true, "Установлено"),
            Ok(code) => state.finish_job(&task_id, false, &format!("ideviceinstaller: код {code}")),
            Err(e) => state.finish_job(&task_id, false, &e.to_string()),
        }
    });

    Ok(job_id)
}

/// Purchase (claim) an app on the account without downloading it.
pub async fn purchase(id: &str) -> Result<String, String> {
    let Some(bin) = ipatool() else {
        return Err("ipatool не найден".into());
    };
    let out = run_output(&bin, &["purchase", "-i", id], Duration::from_secs(90))
        .await
        .ok_or_else(|| "ipatool не ответил".to_string())?;
    let low = out.to_lowercase();
    if low.contains("paid apps") {
        return Err("приложение платное — программа добавляет только бесплатные".into());
    }
    if out.contains("Error:") || out.contains("Purchase error") || out.contains("Unknown application") {
        return Err(last_lines(&out, 3));
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct StoreApp {
    pub id: String,
    pub name: String,
    #[serde(rename = "bundleID", skip_serializing_if = "String::is_empty")]
    pub bundle_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub date: String,
    pub source: String,
}

/// `ipatool search <term> --limit 15 --format json`.
pub async fn search(term: &str) -> Result<Vec<StoreApp>, String> {
    let Some(bin) = ipatool() else {
        return Err("ipatool не найден".into());
    };
    // Strip quotes/backslashes and collapse whitespace before handing the term
    // to ipatool.
    let cleaned: String = term
        .replace(['"', '\\'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    let out = run_output(
        &bin,
        &["search", &cleaned, "--limit", "15", "--format", "json"],
        Duration::from_secs(25),
    )
    .await
    .ok_or_else(|| "ipatool не ответил".to_string())?;
    let Some(start) = out.find('{') else {
        return Err(last_lines(&out, 3));
    };
    #[derive(serde::Deserialize)]
    struct Envelope {
        #[serde(default)]
        apps: Vec<serde_json::Map<String, serde_json::Value>>,
    }
    let parsed: Envelope =
        serde_json::from_str(&out[start..]).map_err(|e| e.to_string())?;
    let mut apps = Vec::new();
    for entry in &parsed.apps {
        let id = pick(entry, &["id", "trackId"]);
        if id.is_empty() {
            continue;
        }
        apps.push(StoreApp {
            id,
            name: pick(entry, &["name", "trackName"]),
            bundle_id: pick(entry, &["bundleID", "bundleId"]),
            version: pick(entry, &["version"]),
            kind: String::new(),
            date: String::new(),
            source: "appstore".to_string(),
        });
    }
    Ok(apps)
}

/// Open Apple search of the Russian storefront — works without an account and
/// does not depend on the account region.
pub async fn store_search(client: &reqwest::Client, term: &str) -> Vec<StoreApp> {
    #[derive(serde::Deserialize)]
    struct Envelope {
        #[serde(default)]
        results: Vec<Item>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Item {
        track_id: i64,
        #[serde(default)]
        track_name: String,
        #[serde(default)]
        bundle_id: String,
        #[serde(default)]
        version: String,
    }

    let response = client
        .get("https://itunes.apple.com/search")
        .query(&[
            ("entity", "software"),
            ("limit", "15"),
            ("country", "ru"),
            ("term", term),
        ])
        .send()
        .await;
    let Ok(response) = response else {
        return Vec::new();
    };
    let Ok(parsed) = response.json::<Envelope>().await else {
        return Vec::new();
    };
    parsed
        .results
        .into_iter()
        .map(|item| StoreApp {
            id: item.track_id.to_string(),
            name: item.track_name,
            bundle_id: item.bundle_id,
            version: item.version,
            kind: String::new(),
            date: String::new(),
            source: "appstore".to_string(),
        })
        .collect()
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

fn pick(map: &serde_json::Map<String, serde_json::Value>, keys: &[&str]) -> String {
    for key in keys {
        if let Some(value) = map.get(*key) {
            let text = match value {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                _ => continue,
            };
            if !text.is_empty() {
                return text;
            }
        }
    }
    String::new()
}

/// Apple ID purchase history, newest first.
pub async fn purchases(mode: &str) -> Result<Vec<StoreApp>, String> {
    let Some(bin) = ipatool() else {
        return Err("ipatool не найден".into());
    };
    let mut args = vec!["list-purchases"];
    match mode {
        "all" => args.push("--all"),
        m if m.len() == 4 => {
            args.push("--range");
            // ipatool wants `2016-all`; keep the reference alive for the slice.
            let range = format!("{m}-all");
            let out = run_output(&bin, &[args[0], args[1], &range], Duration::from_secs(90))
                .await
                .ok_or_else(|| "ipatool не ответил".to_string())?;
            return parse_purchases(&out);
        }
        _ => {}
    }
    let out = run_output(&bin, &args, Duration::from_secs(90))
        .await
        .ok_or_else(|| "ipatool не ответил".to_string())?;
    parse_purchases(&out)
}

fn parse_purchases(out: &str) -> Result<Vec<StoreApp>, String> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?m)\bapps=(\[.*\])").unwrap());
    let caps = re
        .captures(out)
        .ok_or_else(|| last_lines(out, 3))?;
    let raw: Vec<serde_json::Map<String, serde_json::Value>> =
        serde_json::from_str(&caps[1]).map_err(|e| e.to_string())?;
    let mut apps = Vec::new();
    for entry in raw.iter().rev() {
        let kind = pick(entry, &["kind"]);
        if kind != "iOS App" && kind != "Mac App" {
            continue;
        }
        let id = pick(entry, &["id"]);
        if id.is_empty() {
            continue;
        }
        let date = pick(entry, &["purchaseDate"]);
        apps.push(StoreApp {
            id,
            name: pick(entry, &["name"]),
            bundle_id: String::new(),
            version: String::new(),
            kind,
            date: date.chars().take(10).collect(),
            source: "purchase".to_string(),
        });
    }
    Ok(apps)
}

/// All external version ids of an app, newest first.
pub async fn versions(id: &str) -> Result<Vec<String>, String> {
    let Some(bin) = ipatool() else {
        return Err("ipatool не найден".into());
    };
    let out = run_output(&bin, &["list-versions", "-i", id, "--purchase"], Duration::from_secs(90))
        .await
        .ok_or_else(|| "ipatool не ответил".to_string())?;
    if out.contains("Error:") {
        return Err(last_lines(&out, 3));
    }
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#""(\d+)""#).unwrap());
    let versions: Vec<String> = re
        .captures_iter(&out)
        .map(|c| c[1].to_string())
        .collect();
    if versions.is_empty() {
        return Err("версии не найдены".into());
    }
    Ok(versions)
}

/// Human-readable metadata for one external version id.
#[derive(Debug, Clone, Default, Serialize)]
pub struct VersionMeta {
    pub id: String,
    pub version: String,
    #[serde(rename = "releaseDate")]
    pub release_date: String,
    #[serde(rename = "minOS")]
    pub min_os: String,
}

/// `ipatool get-version-metadata -i <id> --external-version-id <ver>`.
pub async fn version_meta(id: &str, version: &str) -> Result<VersionMeta, String> {
    let Some(bin) = ipatool() else {
        return Err("ipatool не найден".into());
    };
    let out = run_output(
        &bin,
        &[
            "get-version-metadata",
            "-i",
            id,
            "--external-version-id",
            version,
        ],
        Duration::from_secs(60),
    )
    .await
    .ok_or_else(|| "ipatool не ответил".to_string())?;

    let field = |key: &str| -> String {
        let pattern = format!(r"{key}=([^\s,]+)");
        regex::Regex::new(&pattern)
            .ok()
            .and_then(|re| re.captures(&out))
            .map(|caps| caps[1].trim_matches('"').to_string())
            .unwrap_or_default()
    };

    let meta = VersionMeta {
        id: version.to_string(),
        version: field("displayVersion"),
        release_date: short_date(&field("releaseDate")),
        min_os: field("minimumOSVersion"),
    };
    if meta.version.is_empty() {
        return Err(last_lines(&out, 2));
    }
    Ok(meta)
}

/// `2024-05-01T…` → `01.05.2024`; anything else is kept.
fn short_date(value: &str) -> String {
    let value = value.trim();
    let bytes = value.as_bytes();
    if bytes.len() >= 10 && bytes[4] == b'-' && bytes[7] == b'-' {
        let year = &value[0..4];
        let month = &value[5..7];
        let day = &value[8..10];
        if year.bytes().all(|b| b.is_ascii_digit())
            && month.bytes().all(|b| b.is_ascii_digit())
            && day.bytes().all(|b| b.is_ascii_digit())
        {
            return format!("{day}.{month}.{year}");
        }
    }
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udids_are_validated_like_go() {
        assert!(valid_udid("00008110-001A2B3C4D5E601E"));
        assert!(valid_udid("a1b2c3d4e5f6a7b8c9d0"));
        assert!(!valid_udid("short"));
        assert!(!valid_udid(""));
    }

    #[test]
    fn iso_dates_are_shortened() {
        assert_eq!(short_date("2024-05-01T10:00:00Z"), "01.05.2024");
        assert_eq!(short_date("2024-05-01"), "01.05.2024");
        assert_eq!(short_date("01.05.2024"), "01.05.2024");
        assert_eq!(short_date(""), "");
    }

    #[test]
    fn active_download_matches_app_and_target() {
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let state = crate::state::AppState::new("t".into(), tx);
        let mut job = new_job("download", "x");
        job.app_id = Some("123456789".into());
        job.target = None;
        let id = job.id.clone();
        state.push_job(job);
        assert_eq!(active_download(&state, "123456789", None), Some(id));
        assert_eq!(active_download(&state, "123456789", Some("iPhone")), None);
        assert_eq!(active_download(&state, "987654321", None), None);
    }
}
