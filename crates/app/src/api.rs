//! HTTP API consumed by the embedded UI.

use axum::extract::{Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use flipa_core::catalog::{name_parts, Hit};
use flipa_core::library::{human_size, scan};
use flipa_core::search::{skel, swap_layout};
use flipa_core::secret::scrub;
use flipa_core::version::id_from_link;

use crate::state::{save_settings, Settings, Shared};
use crate::{catalog_fetch, jobs, login, tools, ui};

pub fn router(state: Shared) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.css", get(css))
        .route("/app.js", get(js))
        .route("/api/ping", get(ping))
        .route("/api/status", get(status))
        .route("/api/tools/status", get(tools_status))
        .route("/api/tools/install", post(tools_install))
        .route("/api/catalog", get(catalog))
        .route("/api/search", get(search))
        .route("/api/library", get(library))
        .route("/api/library-ids", get(library_ids))
        .route("/api/files", get(files))
        .route("/api/purchases", get(purchases))
        .route("/api/purchase", post(purchase))
        .route("/api/versions", get(versions))
        .route("/api/version", get(version_meta))
        .route("/api/devices", get(devices))
        .route("/api/device-apps", get(device_apps))
        .route("/api/jobs", get(list_jobs))
        .route("/api/download", post(download))
        .route("/api/install", post(install))
        .route("/api/login", post(login))
        .route("/api/login-status", get(login_status))
        .route("/api/login-code", post(login_code))
        .route("/api/logout", post(logout))
        .route("/api/checks", get(checks))
        .route("/api/settings", get(get_settings).post(set_settings))
        .route("/api/open-folder", post(open_folder))
        .route("/api/reveal", post(reveal))
        .route("/api/trash", post(trash))
        .route("/api/quit", post(quit))
        .layer(axum::middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

/// Only loopback hosts, and an `X-Token` for everything under `/api`.
async fn guard(State(state): State<Shared>, req: Request, next: Next) -> Response {
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|h| {
            let h = h.split(':').next().unwrap_or("");
            h == "127.0.0.1" || h == "localhost" || h == "[::1]"
        })
        .unwrap_or(false);
    if !host_ok {
        return (StatusCode::FORBIDDEN, "forbidden host").into_response();
    }

    let path = req.uri().path();
    let public = matches!(path, "/" | "/app.css" | "/app.js" | "/api/ping");
    if !public {
        let header_token = req
            .headers()
            .get("x-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let query_token = req
            .uri()
            .query()
            .and_then(|q| {
                q.split('&')
                    .find_map(|pair| pair.strip_prefix("t="))
            })
            .unwrap_or("");
        if header_token != state.token && query_token != state.token {
            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
        }
    }
    next.run(req).await
}

async fn index(State(state): State<Shared>) -> Response {
    let html = ui::index_with_token(&state.token);
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Html(html),
    )
        .into_response()
}

async fn css() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        ui::APP_CSS,
    )
        .into_response()
}

async fn js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        ui::APP_JS,
    )
        .into_response()
}

async fn ping() -> Json<Value> {
    Json(json!({ "ok": true, "app": "flipa" }))
}

type ApiError = (StatusCode, Json<Value>);

fn err(code: StatusCode, message: impl Into<String>) -> ApiError {
    (code, Json(json!({ "error": message.into() })))
}

fn quick_library(dir: &std::path::Path) -> (usize, u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut count = 0;
    let mut bytes = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().map(|e| e.eq_ignore_ascii_case("ipa")).unwrap_or(false) {
            count += 1;
            bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    (count, bytes)
}

async fn tools_status(State(state): State<Shared>) -> Json<Value> {
    let tools = tools::tools_status(&state).await;
    Json(json!({
        "ipatool": tools.ipatool, "installer": tools.installer, "usbmuxd": tools.usbmuxd,
        "binDir": state.config_dir.join("bin").to_string_lossy(),
        "install": state.tools_install.lock().await.clone(),
    }))
}

async fn tools_install(State(state): State<Shared>) -> Json<Value> {
    let started = crate::tools_install::start(state.clone()).await.is_ok();
    Json(json!({ "started": started, "install": state.tools_install.lock().await.clone() }))
}

async fn status(State(state): State<Shared>) -> Json<Value> {
    let account = state.account.lock().await.clone();
    let devices = tools::devices(&state, false).await;
    let tool_status = tools::tools_status(&state).await;
    let catalog = state.catalog.read().await;
    let (count, bytes) = quick_library(&state.library_dir);
    let started = jobs::now_ms().saturating_sub(state.started.elapsed().as_millis() as u64);

    Json(json!({
        "version": state.version,
        "startedAt": started,
        "appleId": account.email,
        "loggedIn": account.logged_in,
        "storefront": account.storefront,
        "device": devices.first(),
        "tools": tool_status,
        "catalog": { "count": catalog.entries.len(), "categories": catalog.categories_with_counts() },
        "library": { "count": count, "totalBytes": bytes },
    }))
}

#[derive(Deserialize)]
struct CatalogQuery {
    cat: Option<String>,
    q: Option<String>,
}

async fn catalog(State(state): State<Shared>, Query(query): Query<CatalogQuery>) -> Json<Value> {
    let catalog = state.catalog.read().await;
    let entries: Vec<Value> = catalog
        .browse(query.cat.as_deref(), query.q.as_deref(), 500)
        .into_iter()
        .map(|e| {
            json!({
                "id": e.id,
                "name": e.name,
                "brand": e.brand,
                "storeAs": e.store_as,
                "category": e.category,
                "added": e.added,
                "source": e.source,
            })
        })
        .collect();
    Json(json!({
        "categories": catalog.categories_with_counts(),
        "entries": entries,
    }))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
}

async fn search(State(state): State<Shared>, Query(query): Query<SearchQuery>) -> Json<Value> {
    let q = query.q.unwrap_or_default().trim().to_string();
    if q.is_empty() {
        return Json(json!({ "hits": [] }));
    }

    let mut found: Vec<Hit> = Vec::new();
    let mut seen: Vec<String> = Vec::new();

    // App Store link or the "Share" text.
    if let Some(id) = id_from_link(&q) {
        let hit = id_hit(&state, &id).await;
        push_hit(&mut found, &mut seen, hit);
        return Json(json!({ "hits": found }));
    }

    // One or more ids separated by comma, semicolon or space.
    let ids: Vec<&str> = q
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect();
    if !ids.is_empty() && ids.iter().all(|id| valid_id(id)) {
        for id in ids {
            let hit = id_hit(&state, id).await;
            push_hit(&mut found, &mut seen, hit);
        }
        return Json(json!({ "hits": found }));
    }

    // Curated catalog and the IPA_Downloader list.
    {
        let catalog = state.catalog.read().await;
        for hit in catalog.search(&q, 40) {
            push_hit(&mut found, &mut seen, hit);
        }
    }

    // Open App Store search of the Russian storefront, plus ipatool search in
    // the account region. A layout-corrected term is added when it matches the
    // catalog.
    let mut terms = vec![q.clone()];
    let alt = swap_layout(&q);
    if skel(&alt) != skel(&q) {
        let alt_matches = {
            let catalog = state.catalog.read().await;
            !catalog.search(&alt, 1).is_empty()
        };
        if alt_matches {
            terms.push(alt);
        }
    }

    let mut store: Vec<tools::StoreApp> = Vec::new();
    if let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .user_agent("flipa")
        .build()
    {
        let mut handles = Vec::new();
        for term in terms {
            let client = client.clone();
            handles.push(tokio::spawn(async move { tools::store_search(&client, &term).await }));
        }
        if tools::ipatool().is_some() {
            let term = q.clone();
            handles.push(tokio::spawn(async move {
                tools::search(&term).await.unwrap_or_default()
            }));
        }
        for handle in handles {
            if let Ok(mut apps) = handle.await {
                store.append(&mut apps);
            }
        }
    }
    for app in store {
        let hit = Hit {
            id: app.id,
            name: app.name.clone(),
            brand: app.name,
            store_as: String::new(),
            category: String::new(),
            source: app.source,
            score: 0,
        };
        push_hit(&mut found, &mut seen, hit);
    }

    Json(json!({ "hits": found }))
}

/// `validID`: 6..=20 decimal digits.
fn valid_id(id: &str) -> bool {
    (6..=20).contains(&id.len()) && id.chars().all(|c| c.is_ascii_digit())
}

/// A hit built from a numeric id or App Store link.
async fn id_hit(state: &Shared, id: &str) -> Hit {
    let name = {
        let catalog = state.catalog.read().await;
        catalog.name_by_id(id).map(str::to_string)
    }
    .unwrap_or_else(|| format!("Приложение {id}"));
    let (brand, store_as) = name_parts(&name);
    Hit {
        id: id.to_string(),
        name,
        brand,
        store_as,
        category: String::new(),
        source: "id".to_string(),
        score: 0,
    }
}

fn push_hit(found: &mut Vec<Hit>, seen: &mut Vec<String>, hit: Hit) {
    if hit.id.is_empty() || seen.iter().any(|id| id == &hit.id) {
        return;
    }
    seen.push(hit.id.clone());
    found.push(hit);
}

async fn library(State(state): State<Shared>) -> Json<Value> {
    Json(library_payload(&state).await)
}

async fn files(State(state): State<Shared>) -> Json<Value> {
    Json(library_payload(&state).await)
}

async fn library_ids(State(state): State<Shared>) -> Json<Value> {
    let mut index = state.library_index.lock().await;
    let (by_id, _) = index.snapshot(&state.library_dir);
    Json(json!({ "ids": by_id }))
}

async fn library_payload(state: &Shared) -> Value {
    let dir = state.library_dir.clone();
    let mut files = tokio::task::spawn_blocking(move || scan(&dir))
        .await
        .unwrap_or_default();
    let by_file = {
        let mut index = state.library_index.lock().await;
        let (_by_id, by_file) = index.snapshot(&state.library_dir);
        by_file
    };
    for file in &mut files {
        if let Some(id) = by_file.get(&file.file) {
            file.id = id.clone();
        }
    }
    // Newest downloads first.
    files.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.file.to_lowercase().cmp(&b.file.to_lowercase()))
    });
    let total: u64 = files.iter().map(|f| f.size).sum();
    json!({
        "files": files,
        "dir": state.library_dir,
        "default": true,
        "totalBytes": total,
        "totalHuman": human_size(total),
    })
}

async fn devices(State(state): State<Shared>) -> Json<Value> {
    Json(json!({ "devices": tools::devices(&state, false).await }))
}

#[derive(Deserialize)]
struct PurchasesQuery {
    mode: Option<String>,
}

async fn purchases(Query(query): Query<PurchasesQuery>) -> Result<Json<Value>, ApiError> {
    let mode = query.mode.unwrap_or_default();
    let apps = tools::purchases(&mode)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "apps": apps })))
}

#[derive(Deserialize)]
struct PurchaseRequest {
    id: String,
}

async fn purchase(Json(body): Json<PurchaseRequest>) -> Result<Json<Value>, ApiError> {
    tools::purchase(&body.id)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct VersionsQuery {
    id: String,
}

async fn versions(Query(query): Query<VersionsQuery>) -> Result<Json<Value>, ApiError> {
    if !query.id.chars().all(|c| c.is_ascii_digit()) || query.id.len() < 6 {
        return Err(err(StatusCode::BAD_REQUEST, "Некорректный идентификатор приложения"));
    }
    let versions = tools::versions(&query.id)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "versions": versions })))
}

#[derive(Deserialize)]
struct VersionQuery {
    id: String,
    #[serde(default)]
    v: Option<String>,
}

async fn version_meta(Query(query): Query<VersionQuery>) -> Result<Json<Value>, ApiError> {
    if !query.id.chars().all(|c| c.is_ascii_digit()) || query.id.len() < 6 {
        return Err(err(StatusCode::BAD_REQUEST, "Некорректный идентификатор приложения"));
    }
    let version = query.v.unwrap_or_default();
    if !version.is_empty() && !version.chars().all(|c| c.is_ascii_digit()) {
        return Err(err(StatusCode::BAD_REQUEST, "Некорректный идентификатор версии"));
    }
    let meta = tools::version_meta(&query.id, &version)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!(meta)))
}

#[derive(Deserialize)]
struct DeviceQuery {
    udid: String,
    network: Option<String>,
}

async fn device_apps(Query(query): Query<DeviceQuery>) -> Json<Value> {
    let network = matches!(query.network.as_deref(), Some("1") | Some("true"));
    let apps = tools::device_apps(&query.udid, network).await;
    Json(json!({ "apps": apps }))
}

async fn list_jobs(State(state): State<Shared>) -> Json<Value> {
    Json(json!({ "jobs": state.jobs_snapshot() }))
}

#[derive(Deserialize)]
struct DownloadRequest {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(rename = "versionId", default)]
    version_id: Option<String>,
    #[serde(rename = "versionLabel", default)]
    version_label: Option<String>,
    #[serde(default)]
    install: Option<tools::InstallTarget>,
    #[serde(default)]
    batch: Option<String>,
}

async fn download(
    State(state): State<Shared>,
    Json(body): Json<DownloadRequest>,
) -> Result<Json<Value>, ApiError> {
    let id = body.id.trim().to_string();
    if !id.chars().all(|c| c.is_ascii_digit()) || id.len() < 6 {
        return Err(err(StatusCode::BAD_REQUEST, "Некорректный идентификатор приложения"));
    }
    let version_id = body.version_id.unwrap_or_default().trim().to_string();
    if !version_id.is_empty() && !version_id.chars().all(|c| c.is_ascii_digit()) {
        return Err(err(StatusCode::BAD_REQUEST, "Некорректный идентификатор версии"));
    }

    // Plain downloads are merged with a running one; a selected version is a
    // distinct request and is never deduplicated.
    let target = body.install.as_ref().map(|install| install.name.clone());
    if version_id.is_empty() {
        if let Some(job_id) = tools::active_download(&state, &id, target.as_deref()) {
            let job = state.jobs_snapshot().into_iter().find(|j| j.id == job_id);
            return Ok(Json(match job {
                Some(job) => json!({ "job": job, "jobId": job_id, "already": true }),
                None => json!({ "jobId": job_id, "already": true }),
            }));
        }
    }

    let request = tools::DownloadRequest {
        id,
        name: body.name.unwrap_or_default(),
        version_id,
        version_label: body.version_label.unwrap_or_default(),
        batch: body.batch.unwrap_or_default(),
        install: body.install,
        key: String::new(),
    };
    let job_id = tools::enqueue(state.clone(), request)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    let job = state.jobs_snapshot().into_iter().find(|j| j.id == job_id);
    Ok(Json(match job {
        Some(job) => json!({ "job": job, "jobId": job_id }),
        None => json!({ "jobId": job_id }),
    }))
}

#[derive(Deserialize)]
struct InstallRequest {
    file: String,
}

async fn install(
    State(state): State<Shared>,
    Json(body): Json<InstallRequest>,
) -> Result<Json<Value>, ApiError> {
    let job_id = tools::start_install(state.clone(), body.file)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    let job = state.jobs_snapshot().into_iter().find(|j| j.id == job_id);
    Ok(Json(json!({ "job": job, "jobId": job_id })))
}

#[derive(Deserialize)]
struct LoginRequest {
    email: String,
    password: String,
}

async fn login(
    State(state): State<Shared>,
    Json(body): Json<LoginRequest>,
) -> Result<Json<Value>, ApiError> {
    if !body.email.contains('@') || body.password.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "Укажите почту и пароль Apple ID"));
    }
    let id = login::start(state.clone(), body.email, body.password)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "started": true, "id": id })))
}

#[derive(Deserialize)]
struct LoginStatusQuery {
    id: Option<String>,
}

async fn login_status(
    State(state): State<Shared>,
    Query(query): Query<LoginStatusQuery>,
) -> Json<Value> {
    let id = query.id.unwrap_or_default();
    Json(json!(login::status(&state, &id).await))
}

#[derive(Deserialize)]
struct LoginCodeRequest {
    id: String,
    code: String,
}

async fn login_code(
    State(state): State<Shared>,
    Json(body): Json<LoginCodeRequest>,
) -> Result<Json<Value>, ApiError> {
    let status = login::submit_code(state.clone(), &body.id, &body.code)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(status)))
}

async fn logout(State(state): State<Shared>) -> Json<Value> {
    if let Some(bin) = tools::ipatool() {
        let _ = crate::proc::run_output(&bin, &["auth", "revoke"], std::time::Duration::from_secs(20)).await;
    }
    *state.account.lock().await = Default::default();
    Json(json!({ "ok": true }))
}

async fn checks(State(state): State<Shared>) -> Json<Value> {
    let mut items: Vec<Value> = Vec::new();
    let tool_status = tools::tools_status(&state).await;
    let account = state.account.lock().await.clone();
    let devices = tools::devices(&state, true).await;
    let catalog = state.catalog.read().await;

    let push = |items: &mut Vec<Value>, id: &str, title: &str, ok: bool, detail: String| {
        items.push(json!({
            "id": id,
            "title": title,
            "state": if ok { "ok" } else { "fail" },
            "detail": scrub(&detail),
        }));
    };

    push(
        &mut items,
        "ipatool",
        "ipatool",
        tool_status.ipatool.found,
        if tool_status.ipatool.found {
            tool_status.ipatool.version.clone()
        } else {
            "не найден в bin/ или PATH".into()
        },
    );
    push(
        &mut items,
        "installer",
        "ideviceinstaller",
        tool_status.installer.found,
        if tool_status.installer.found {
            tool_status.installer.version.clone()
        } else {
            "не найден — установка на iPhone недоступна".into()
        },
    );
    let library_ok = std::fs::create_dir_all(&state.library_dir).is_ok();
    push(
        &mut items,
        "library",
        "Папка библиотеки",
        library_ok,
        state.library_dir.to_string_lossy().to_string(),
    );
    push(
        &mut items,
        "apple",
        "Apple ID",
        account.logged_in,
        if account.logged_in {
            format!("{} · {}", account.email, account.storefront)
        } else {
            "вход не выполнен".into()
        },
    );
    push(
        &mut items,
        "device",
        "iPhone",
        !devices.is_empty(),
        match devices.first() {
            Some(d) => format!("{} · iOS {} · {}", d.name, d.ios, d.model),
            None => "не подключён по кабелю".into(),
        },
    );
    push(
        &mut items,
        "catalog",
        "Каталог",
        !catalog.is_empty(),
        format!(
            "{} приложений, {} категорий",
            catalog.entries.len(),
            catalog.categories_with_counts().len()
        ),
    );

    Json(json!({ "items": items }))
}

async fn get_settings(State(state): State<Shared>) -> Json<Value> {
    let settings = state.settings.lock().await.clone();
    Json(json!({
        "autoUpdate": settings.auto_update,
        "reportEnabled": settings.report_enabled,
        "libraryDir": state.library_dir.to_string_lossy(),
        "logDir": state.log_dir.to_string_lossy(),
        "version": state.version,
    }))
}

#[derive(Deserialize)]
struct SettingsPatch {
    #[serde(rename = "autoUpdate")]
    auto_update: Option<bool>,
    #[serde(rename = "reportEnabled")]
    report_enabled: Option<bool>,
}

async fn set_settings(
    State(state): State<Shared>,
    Json(patch): Json<SettingsPatch>,
) -> Json<Value> {
    let mut settings = state.settings.lock().await;
    if let Some(v) = patch.auto_update {
        settings.auto_update = v;
    }
    if let Some(v) = patch.report_enabled {
        settings.report_enabled = v;
    }
    let snapshot = Settings {
        auto_update: settings.auto_update,
        report_enabled: settings.report_enabled,
    };
    save_settings(&snapshot);
    Json(json!({
        "autoUpdate": snapshot.auto_update,
        "reportEnabled": snapshot.report_enabled,
    }))
}

#[derive(Deserialize)]
struct FolderRequest {
    kind: Option<String>,
}

async fn open_folder(
    State(state): State<Shared>,
    Json(body): Json<FolderRequest>,
) -> Json<Value> {
    let dir = match body.kind.as_deref() {
        Some("logs") => state.log_dir.clone(),
        _ => state.library_dir.clone(),
    };
    open_path(&dir);
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct RevealRequest {
    file: String,
}

async fn reveal(State(state): State<Shared>, Json(body): Json<RevealRequest>) -> Json<Value> {
    let path = state.library_dir.join(body.file);
    reveal_path(&path);
    Json(json!({ "ok": true }))
}

async fn trash(State(state): State<Shared>, Json(body): Json<RevealRequest>) -> Result<Json<Value>, ApiError> {
    let source = state.library_dir.join(&body.file);
    if !source.is_file() {
        return Err(err(StatusCode::NOT_FOUND, "Файл не найден"));
    }
    let trash_dir = state.library_dir.join(".корзина");
    std::fs::create_dir_all(&trash_dir).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let target = trash_dir.join(&body.file);
    std::fs::rename(&source, &target).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

async fn quit(State(state): State<Shared>) -> Json<Value> {
    if let Some(tx) = state.quit.lock().await.take() {
        let _ = tx.send(());
    }
    Json(json!({ "ok": true }))
}

/// Open a folder in the system file manager.
pub fn open_path(path: &std::path::Path) {
    let path = path.to_string_lossy().to_string();
    let _ = if cfg!(target_os = "windows") {
        std::process::Command::new("explorer").arg(&path).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(&path).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(&path).spawn()
    };
}

fn reveal_path(path: &std::path::Path) {
    let path = path.to_string_lossy().to_string();
    let _ = if cfg!(target_os = "windows") {
        std::process::Command::new("explorer").arg("/select,").arg(&path).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg("-R").arg(&path).spawn()
    } else {
        std::process::Command::new("xdg-open")
            .arg(std::path::Path::new(&path).parent().unwrap_or(std::path::Path::new("/")))
            .spawn()
    };
}

/// Spawn the OS browser at `url` (kept for the server-only/debug path).
#[allow(dead_code)]
pub fn open_browser(url: &str) {
    let _ = if cfg!(target_os = "windows") {
        std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
}

/// Load the catalog on startup without blocking the server.
pub fn spawn_catalog_load(state: Shared) {
    tokio::spawn(async move {
        catalog_fetch::load(state).await;
    });
}
