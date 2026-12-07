//! Flipa — native desktop window plus a loopback-only server.
//!
//! The UI is the embedded HTML/CSS/JS bundle, shown inside a native WebView2
//! window (no external browser, no address bar). The server binds loopback
//! only and requires a random per-run token. Everything else (catalog,
//! downloads, installs) happens through helper binaries.
//!
//! `--no-browser` runs the server without a window, which is what the
//! automated tests and scripts use.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod catalog_fetch;
mod jobs;
mod login;
mod proc;
mod state;
mod tools;
mod tools_install;
mod ui;

use std::time::Duration;

use rand::RngCore;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::window::WindowBuilder;
use tokio::sync::oneshot;
use wry::{PageLoadEvent, WebViewBuilder};

use flipa_core::paths;
use state::AppState;

fn random_token() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn log_line(message: &str) {
    let line = format!(
        "{} {}\n",
        chrono_like_now(),
        flipa_core::secret::scrub(message)
    );
    let path = paths::log_dir().join("flipa.log");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
}

/// Seconds since the epoch, formatted without pulling in a date crate.
fn chrono_like_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("[{secs}]")
}

async fn bind(preferred: Option<u16>) -> anyhow::Result<tokio::net::TcpListener> {
    if let Some(port) = preferred {
        return Ok(tokio::net::TcpListener::bind(("127.0.0.1", port)).await?);
    }
    match tokio::net::TcpListener::bind(("127.0.0.1", 47823)).await {
        Ok(listener) => Ok(listener),
        Err(_) => Ok(tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?),
    }
}

/// Create the native window and run its event loop. Blocks until the window is
/// closed; the caller never regains control (the server task exits the process).
fn run_window(url: &str, state: state::Shared) -> anyhow::Result<()> {
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("Flipa")
        .with_inner_size(LogicalSize::new(1180.0, 760.0))
        .with_min_inner_size(LogicalSize::new(900.0, 600.0))
        .build(&event_loop)?;

    let webview = WebViewBuilder::new()
        .with_url(url)
        .with_on_page_load_handler(|event, url| {
            if matches!(event, PageLoadEvent::Finished) {
                log_line(&format!("интерфейс загружен: {url}"));
            }
        })
        .with_document_title_changed_handler(|title| {
            if !title.is_empty() {
                log_line(&format!("заголовок окна: {title}"));
            }
        })
        .build(&window)?;

    let quit_state = state.clone();
    event_loop.run(move |event, _, control_flow| {
        // Keep the webview alive for the whole lifetime of the window.
        let _ = &webview;
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            if let Ok(mut guard) = quit_state.quit.try_lock() {
                if let Some(tx) = guard.take() {
                    let _ = tx.send(());
                }
            }
            *control_flow = ControlFlow::Exit;
        }
    });
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let headless = args.iter().any(|a| a == "--no-browser");
    let port = args
        .windows(2)
        .find(|w| w[0] == "--port")
        .and_then(|w| w[1].parse::<u16>().ok());

    paths::ensure_dirs()?;

    let token = random_token();
    let (quit_tx, quit_rx) = oneshot::channel();
    let state = AppState::new(token.clone(), quit_tx);

    // The server and background tasks run on worker threads so the main thread
    // is free for the window event loop.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let (listener, addr) = rt.block_on(async {
        api::spawn_catalog_load(state.clone());
        let refresh_state = state.clone();
        tokio::spawn(async move {
            tools::refresh_account(&refresh_state).await;
        });
        // Continue downloads interrupted by closing the program.
        let resume_state = state.clone();
        tokio::spawn(async move {
            tools::resume_queue(resume_state).await;
        });

        let listener = bind(port).await?;
        let addr = listener.local_addr()?;
        Ok::<_, anyhow::Error>((listener, addr))
    })?;

    let url = format!("http://127.0.0.1:{}/?t={}", addr.port(), token);

    let instance = serde_json::json!({
        "port": addr.port(),
        "token": token,
        "pid": std::process::id(),
    });
    let _ = std::fs::write(
        state.config_dir.join("instance.json"),
        serde_json::to_string_pretty(&instance)?,
    );

    log_line(&format!("запуск, порт {}", addr.port()));
    println!("Flipa {} — {}", state.version, url);

    let server_state = state.clone();
    rt.spawn(async move {
        let server = axum::serve(listener, api::router(server_state.clone()))
            .with_graceful_shutdown(async move {
                let _ = quit_rx.await;
            });
        let _ = server.await;
        let _ = std::fs::remove_file(server_state.config_dir.join("instance.json"));
        log_line("остановка");
        tokio::time::sleep(Duration::from_millis(80)).await;
        std::process::exit(0);
    });

    if headless {
        // Server-only mode for tests and automation: wait for `/api/quit`.
        rt.block_on(std::future::pending::<()>());
        return Ok(());
    }

    run_window(&url, state.clone())?;
    Ok(())
}
