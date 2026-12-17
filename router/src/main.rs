mod api;
mod dns;
mod engines;
mod profiles;
mod runtime;
mod state;
mod strategies;
mod tgweb;
mod webproxy;
mod xray_config;

use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result};
use tokio::sync::RwLock;

use crate::api::AppState;
use crate::dns::{DnsConfig, DnsServer};
use crate::runtime::Runtime;
use crate::state::StoredState;

static LOGS: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

pub fn log_line(message: &str) {
    let line = format!(
        "{} {}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        message
    );
    println!("{line}");
    let logs = LOGS.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(mut guard) = logs.lock() {
        guard.push_back(line);
        while guard.len() > 400 {
            guard.pop_front();
        }
    }
}

pub fn recent_logs() -> Vec<String> {
    LOGS.get_or_init(|| Mutex::new(VecDeque::new()))
        .lock()
        .map(|guard| guard.iter().cloned().collect())
        .unwrap_or_default()
}

fn write_token_file(data_dir: &Path, token: &str) {
    let path = data_dir.join("panel-token");
    let _ = fs::write(&path, format!("{token}\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let data_dir = state::data_dir_from_env();
    fs::create_dir_all(&data_dir)
        .with_context(|| format!("не удалось создать {}", data_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700));
    }
    runtime::ensure_logs_dir(&data_dir)?;

    let mut stored = StoredState::load(&data_dir)?;
    strategies::ensure_builtins(&mut stored);
    stored.normalize();
    stored.save(&data_dir)?;
    write_token_file(&data_dir, &stored.settings.panel_token);

    let dns_config = Arc::new(RwLock::new(DnsConfig::default()));
    let runtime = Arc::new(Runtime::new(data_dir.clone(), dns_config.clone()));
    let app_state = Arc::new(AppState {
        data_dir: data_dir.clone(),
        state: RwLock::new(stored.clone()),
        runtime: runtime.clone(),
    });

    match DnsServer::new(dns_config.clone()) {
        Ok(server) => {
            if let Err(error) = server.spawn("0.0.0.0") {
                log_line(&format!("DNS-сервер не запущен: {error:#}"));
            } else {
                log_line(&format!("DNS-сервер слушает 0.0.0.0:{}", dns::DNS_PORT));
            }
        }
        Err(error) => log_line(&format!("DNS-сервер не создан: {error:#}")),
    }

    let apply_state = app_state.clone();
    let apply_snapshot = stored.clone();
    tokio::spawn(async move {
        if let Err(error) = apply_state.runtime.apply(&apply_snapshot).await {
            log_line(&format!("стартовое применение настроек: {error:#}"));
        }
    });

    let panel_port = stored.settings.panel_port;
    let panel_listener = tokio::net::TcpListener::bind(("0.0.0.0", panel_port))
        .await
        .with_context(|| format!("не удалось занять порт панели {panel_port}"))?;
    log_line(&format!("панель Wireproxy Router: порт {panel_port}"));

    let tg_listener = match tokio::net::TcpListener::bind(("0.0.0.0", runtime::TG_PAGE_PORT)).await
    {
        Ok(listener) => Some(listener),
        Err(error) => {
            log_line(&format!(
                "страница Telegram-домена не запущена (порт {}): {error}",
                runtime::TG_PAGE_PORT
            ));
            None
        }
    };

    let panel_router = api::panel_router(app_state.clone());
    let tg_router = api::tg_page_router(app_state.clone());
    let tgweb_router = match tgweb::state() {
        Ok(web_state) => Some(tgweb::router(web_state)),
        Err(error) => {
            log_line(&format!("Telegram Web прокси не создан: {error:#}"));
            None
        }
    };
    let tgweb_listener =
        match tokio::net::TcpListener::bind(("0.0.0.0", tgweb::TG_WEB_PORT)).await {
            Ok(listener) => Some(listener),
            Err(error) => {
                log_line(&format!(
                    "Telegram Web прокси не запущен (порт {}): {error}",
                    tgweb::TG_WEB_PORT
                ));
                None
            }
        };
    let webproxy_listener =
        match tokio::net::TcpListener::bind(("0.0.0.0", webproxy::WEB_PROXY_PORT)).await {
            Ok(listener) => Some(listener),
            Err(error) => {
                log_line(&format!(
                    "web-proxy не запущен (порт {}): {error}",
                    webproxy::WEB_PROXY_PORT
                ));
                None
            }
        };
    let webproxy_user = stored.settings.web_proxy_user.clone();
    let webproxy_password = stored.settings.web_proxy_password.clone();
    let webproxy_server = tokio::spawn(async move {
        if let Some(listener) = webproxy_listener {
            log_line(&format!(
                "HTTP/HTTPS web-proxy слушает 0.0.0.0:{}",
                webproxy::WEB_PROXY_PORT
            ));
            webproxy::run(listener, webproxy_user, webproxy_password).await;
        }
    });
    let panel_server = tokio::spawn(async move {
        if let Err(error) = axum::serve(panel_listener, panel_router).await {
            log_line(&format!("панель остановлена: {error}"));
        }
    });
    let tg_server = tokio::spawn(async move {
        if let Some(listener) = tg_listener {
            if let Err(error) = axum::serve(listener, tg_router).await {
                log_line(&format!("Telegram-страница остановлена: {error}"));
            }
        }
    });
    let tgweb_server = tokio::spawn(async move {
        if let (Some(listener), Some(router)) = (tgweb_listener, tgweb_router) {
            if let Err(error) = axum::serve(listener, router).await {
                log_line(&format!("Telegram Web прокси остановлен: {error}"));
            }
        }
    });

    println!(
        "Wireproxy Router {}: http://{}:{}/?token={}",
        state::APP_VERSION,
        stored.settings.lan_ip,
        panel_port,
        stored.settings.panel_token
    );
    log_line(&format!(
        "токен панели: {} (файл {})",
        stored.settings.panel_token,
        data_dir.join("panel-token").display()
    ));

    shutdown_signal().await;
    log_line("останавливаю Wireproxy Router…");
    runtime.shutdown().await;
    panel_server.abort();
    tg_server.abort();
    tgweb_server.abort();
    webproxy_server.abort();
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(stream) => stream,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = term.recv() => {},
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
