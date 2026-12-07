//! Catalog download and cache.

use std::time::Duration;

use flipa_core::catalog::Catalog;
use flipa_core::paths;

use crate::state::Shared;

const CATALOG_URL: &str = "https://raw.githubusercontent.com/maisaak/flipa/main/crates/app/data/catalog.txt";
const LIST_URL: &str = "https://raw.githubusercontent.com/kda2495/IPA_Downloader/refs/heads/main/Files/AppsList.txt";

/// Bundled copy so the app is useful offline on first run.
const EMBEDDED_CATALOG: &str = include_str!("../data/catalog.txt");

async fn fetch(client: &reqwest::Client, url: &str, cache: &std::path::Path) -> Option<String> {
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let text = response.text().await.ok()?;
    if text.len() < 100 {
        return None;
    }
    let _ = std::fs::create_dir_all(cache.parent().unwrap_or(cache));
    let _ = std::fs::write(cache, &text);
    Some(text)
}

async fn cached_or(client: &reqwest::Client, url: &str, cache: &std::path::Path, fallback: &str) -> String {
    if let Some(text) = fetch(client, url, cache).await {
        return text;
    }
    std::fs::read_to_string(cache).unwrap_or_else(|_| fallback.to_string())
}

/// Load the catalog: network → cache → bundled copy.
pub async fn load(state: Shared) {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .user_agent("flipa")
        .build()
    {
        Ok(client) => client,
        Err(_) => return,
    };

    let cfg = &state.config_dir;
    let catalog_text = cached_or(
        &client,
        CATALOG_URL,
        &cfg.join("catalog.txt"),
        EMBEDDED_CATALOG,
    )
    .await;
    let list_text = cached_or(&client, LIST_URL, &cfg.join("AppsList.txt"), "").await;

    let custom = std::fs::read_to_string(paths::data_dir().join("Мой список.txt")).ok();
    let catalog = Catalog::new(&catalog_text, &list_text, custom.as_deref());
    crate::log_line(&format!(
        "каталог: {} приложений в {} категориях, подборка: {}",
        catalog.entries.len(),
        catalog.categories_with_counts().len(),
        catalog.list.len()
    ));
    *state.catalog.write().await = catalog;
}
