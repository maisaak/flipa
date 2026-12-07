//! One-click installation of the official Windows helper builds.
use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use tokio::io::AsyncWriteExt;

use crate::state::Shared;

#[derive(Clone, Serialize)]
pub struct ToolInstall {
    pub state: String,
    pub message: String,
    pub received: u64,
    pub total: u64,
}

impl Default for ToolInstall {
    fn default() -> Self {
        Self { state: "idle".into(), message: String::new(), received: 0, total: 0 }
    }
}

async fn progress(state: &Shared, phase: &str, message: &str) {
    *state.tools_install.lock().await = ToolInstall {
        state: phase.into(), message: message.into(), received: 0, total: 0,
    };
}

pub async fn start(state: Shared) -> Result<(), String> {
    let mut guard = state.tools_install.lock().await;
    if matches!(guard.state.as_str(), "downloading" | "extracting") {
        return Err("Установка уже выполняется".into());
    }
    *guard = ToolInstall { state: "downloading".into(), message: "Скачивание ipatool…".into(), received: 0, total: 0 };
    drop(guard);
    tokio::spawn(async move {
        match install(&state).await {
            Ok(()) => {
                *state.tools.lock().await = None;
                progress(&state, "done", "Утилиты установлены").await;
            }
            Err(message) => progress(&state, "error", &message).await,
        }
    });
    Ok(())
}

async fn download(state: &Shared, client: &reqwest::Client, url: &str, path: &Path, message: &str) -> Result<(), String> {
    progress(state, "downloading", message).await;
    let mut response = client.get(url).send().await.and_then(|r| r.error_for_status())
        .map_err(|_| "Не удалось скачать утилиты. Проверьте подключение и повторите попытку.".to_string())?;
    state.tools_install.lock().await.total = response.content_length().unwrap_or(0);
    let mut file = tokio::fs::File::create(path).await.map_err(|_| "Не удалось сохранить архив утилит.".to_string())?;
    while let Some(chunk) = response.chunk().await.map_err(|_| "Загрузка прервана. Повторите установку.".to_string())? {
        file.write_all(&chunk).await.map_err(|_| "Не удалось записать архив утилит.".to_string())?;
        state.tools_install.lock().await.received += chunk.len() as u64;
    }
    file.flush().await.map_err(|_| "Не удалось сохранить архив утилит.".to_string())
}

async fn extract(state: &Shared, archive: &Path, directory: &Path) -> Result<(), String> {
    progress(state, "extracting", "Распаковка утилит…").await;
    tokio::fs::create_dir_all(directory).await.map_err(|_| "Не удалось создать папку распаковки.".to_string())?;
    let tar = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())).join("System32").join("tar.exe");
    let mut command = tokio::process::Command::new(tar);
    command.arg("-xf").arg(archive).arg("-C").arg(directory);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let output = command.output().await.map_err(|_| "Не удалось запустить системный tar.exe.".to_string())?;
    if !output.status.success() {
        return Err(format!("Не удалось распаковать утилиты: {}", String::from_utf8_lossy(&output.stderr).trim().chars().take(300).collect::<String>()));
    }
    Ok(())
}

async fn install(state: &Shared) -> Result<(), String> {
    let work = flipa_core::paths::tool_work_dir().join("flipa-tools");
    if tokio::fs::try_exists(&work).await.unwrap_or(false) {
        tokio::fs::remove_dir_all(&work).await.map_err(|_| "Не удалось очистить временную папку утилит.".to_string())?;
    }
    tokio::fs::create_dir_all(&work).await.map_err(|_| "Не удалось создать временную папку утилит.".to_string())?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(180)).build().map_err(|_| "Не удалось подготовить загрузку утилит.".to_string())?;
    let ipa = work.join("ipatool.tar.gz");
    let mobile = work.join("mobile.zip");
    download(state, &client, "https://github.com/majd/ipatool/releases/download/v2.8.1/ipatool-2.8.1-windows-amd64.tar.gz", &ipa, "Скачивание ipatool…").await?;
    extract(state, &ipa, &work.join("ipatool")).await?;
    download(state, &client, "https://github.com/libimobiledevice-win32/imobiledevice-net/releases/download/v1.3.17/libimobiledevice.1.2.1-r1122-win-x64.zip", &mobile, "Скачивание libimobiledevice…").await?;
    extract(state, &mobile, &work.join("mobile")).await?;
    let bin = flipa_core::paths::config_dir().join("bin");
    tokio::fs::create_dir_all(&bin).await.map_err(|_| "Не удалось создать папку bin.".to_string())?;
    let mut entries = tokio::fs::read_dir(work.join("mobile")).await.map_err(|_| "Не удалось прочитать распакованные утилиты.".to_string())?;
    while let Some(entry) = entries.next_entry().await.map_err(|_| "Не удалось прочитать распакованные утилиты.".to_string())? {
        if entry.file_type().await.map_err(|_| "Не удалось прочитать файл утилиты.".to_string())?.is_file() {
            tokio::fs::copy(entry.path(), bin.join(entry.file_name())).await.map_err(|_| "Не удалось скопировать утилиты в bin. Закройте работающие утилиты и повторите попытку.".to_string())?;
        }
    }
    let mut entries = tokio::fs::read_dir(work.join("ipatool/bin")).await.map_err(|_| "В архиве отсутствует ipatool.".to_string())?;
    let mut copied = false;
    while let Some(entry) = entries.next_entry().await.map_err(|_| "Не удалось прочитать архив ipatool.".to_string())? {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.starts_with("ipatool") && name.ends_with(".exe") {
            tokio::fs::copy(entry.path(), bin.join("ipatool.exe")).await.map_err(|_| "Не удалось установить ipatool. Закройте утилиту и повторите попытку.".to_string())?;
            copied = true;
            break;
        }
    }
    if !copied { return Err("В архиве отсутствует ipatool.exe.".into()); }
    let _ = tokio::fs::remove_dir_all(work).await;
    Ok(())
}
