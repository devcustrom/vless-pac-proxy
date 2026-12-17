//! Router-режим общего приложения: desktop-ядро и панель + OpenWrt-адаптер
//! (LAN gateway, dnsmasq/local-домен, ByeDPI, Telegram WEB/HTTP-прокси).
pub mod api;
pub mod dns;
pub mod engines;
pub mod lan_page;
pub mod runtime;
pub mod state;
pub mod strategies;
pub mod tgweb;
pub mod webproxy;
pub mod xray_config;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{json, Value};
use tokio::sync::{Mutex as AsyncMutex, Notify, RwLock as AsyncRwLock};

use crate::state::AppState;

use self::dns::{DnsConfig, DnsServer};
use self::runtime::RuntimeStatus;
use self::state::RouterFileState;

pub struct RouterContext {
    pub data_dir: PathBuf,
    pub file: RwLock<RouterFileState>,
    pub status: StdMutex<RuntimeStatus>,
    pub apply_lock: AsyncMutex<()>,
    pub byedpi: AsyncMutex<Option<tokio::process::Child>>,
    pub last_fingerprint: StdMutex<Option<String>>,
    pub wake: Notify,
}

impl RouterContext {
    pub fn file_snapshot(&self) -> RouterFileState {
        self.file
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn save_file(&self, next: &RouterFileState) -> Result<()> {
        next.save(&self.data_dir)?;
        let mut guard = self
            .file
            .write()
            .map_err(|_| anyhow::anyhow!("router state lock poisoned"))?;
        *guard = next.clone();
        Ok(())
    }

    pub fn status_snapshot(&self) -> RuntimeStatus {
        self.status
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

static GLOBAL: OnceLock<Arc<RouterContext>> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static DNS_CFG: OnceLock<Arc<AsyncRwLock<DnsConfig>>> = OnceLock::new();

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

pub fn context() -> Option<&'static Arc<RouterContext>> {
    GLOBAL.get()
}

pub fn dns_config() -> Arc<AsyncRwLock<DnsConfig>> {
    DNS_CFG
        .get_or_init(|| Arc::new(AsyncRwLock::new(DnsConfig::default())))
        .clone()
}

pub fn notify_apply() {
    if let Some(ctx) = context() {
        ctx.wake.notify_one();
    }
}

/// Хук из `vless::configs`: добавляет прозрачный inbound и router-правила
/// к конфигу активного desktop-профиля. Вне router-режима — no-op.
pub fn augment_xray_config(store: &crate::store::Store, config: &mut Value) {
    if !is_active() {
        return;
    }
    xray_config::augment_config(store, config);
}

/// Вызывается при отсутствии активного desktop-профиля: в DPI-режиме
/// оставляет валидный конфиг для прозрачного шлюза.
pub fn materialize_without_profile(
    store: &crate::store::Store,
    dir: &Path,
    config: &mut Value,
) -> bool {
    if !is_active() {
        return false;
    }
    let Some(ctx) = context() else {
        return false;
    };
    let file = ctx.file_snapshot();
    if file.settings.mode != "dpi" {
        return false;
    }
    let direct: Vec<String> = store
        .domain_sets()
        .map(|sets| sets.direct)
        .unwrap_or_default();
    *config = xray_config::build_dpi_config(
        &file.settings,
        &direct,
        ctx.byedpi_port(),
    );
    let target = dir.join("xray-config.json");
    if let Err(error) = std::fs::write(
        &target,
        serde_json::to_string_pretty(config).unwrap_or_default(),
    ) {
        crate::wlog!("router: не удалось записать DPI-конфиг — {error}");
        return false;
    }
    true
}

/// Вставляет флаг `window.__WPC_ROUTER__` в index.html собранной Vue-панели.
pub fn inject_ui_flag(bytes: &[u8]) -> Vec<u8> {
    let html = String::from_utf8_lossy(bytes);
    let flag = "<script>window.__WPC_ROUTER__=true;</script>";
    let replaced = if html.contains("</head>") {
        html.replacen("</head>", &format!("{flag}</head>"), 1)
    } else {
        format!("{flag}{html}")
    };
    replaced.into_bytes()
}

pub fn status_json(st: &AppState) -> Value {
    let Some(ctx) = context() else {
        return Value::Null;
    };
    let file = ctx.file_snapshot();
    let runtime = ctx.status_snapshot();
    let desktop = st.settings_snapshot();
    let port = if runtime.tgws_port > 0 {
        runtime.tgws_port
    } else {
        desktop.telegram_port
    };
    let link = crate::telegram::link::build_link(
        file.settings.lan_ip.trim(),
        port,
        &desktop.telegram_secret,
        &desktop.telegram_fake_tls,
    )
    .unwrap_or_else(|_| format!(
        "tg://proxy?server={}&port={port}&secret=dd{}",
        file.settings.lan_ip.trim(),
        desktop.telegram_secret.trim()
    ));
    let direct_domains = st
        .store
        .domain_sets()
        .map(|sets| sets.direct)
        .unwrap_or_default();
    let active = st.store.active_xray_profile().ok().flatten();
    let local_domains = st
        .local_domains
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    let telegram_domain = local_domains
        .iter()
        .find(|item| item.port == runtime::TG_PAGE_PORT)
        .map(|item| item.domain.clone());
    let dpi_strategy_name = strategies::strategy_name(&file, &file.settings.dpi_strategy);
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "runtime": runtime,
        "settings": {
            "mode": file.settings.mode,
            "youtubeDpi": file.settings.youtube_dpi,
            "dpiEnabled": file.settings.dpi_enabled,
            "dpiStrategy": file.settings.dpi_strategy,
            "dpiStrategyName": dpi_strategy_name,
            "localDomain": telegram_domain,
            "localIp": file.settings.effective_local_ip(),
            "lanIp": file.settings.lan_ip,
            "lanIf": file.settings.lan_if,
            "panelPort": file.settings.panel_port,
            "telegramEnabled": desktop.telegram_enabled,
            "telegramPort": port,
            "activeProfile": active.as_ref().map(|row| json!({
                "slug": row.slug,
                "name": row.name,
                "protocol": row.protocol,
                "address": row.address,
                "port": row.port,
            })),
        },
        "directDomains": direct_domains,
        "strategies": file.strategies,
        "strategiesUpdatedAt": file.strategies_updated_at,
        "telegramLink": link,
        "localDomainUrl": telegram_domain.as_ref().map(|domain| format!("http://{domain}")),
        "localDomainIpUrl": format!("http://{}", file.settings.effective_local_ip()),
        "webProxyUrl": format!("http://{}:{}/k/", file.settings.lan_ip, tgweb::TG_WEB_PORT),
        "webProxy": {
            "host": file.settings.lan_ip,
            "port": webproxy::WEB_PROXY_PORT,
            "user": file.settings.web_proxy_user,
            "password": file.settings.web_proxy_password,
        },
    })
}

fn write_panel_token_file(dir: &Path, token: &str) {
    let path = dir.join("panel-token");
    let _ = std::fs::write(&path, format!("{token}\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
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

fn fingerprint(st: &AppState, ctx: &RouterContext) -> String {
    let file = ctx.file_snapshot();
    let active = st.store.active_xray_profile().ok().flatten();
    let sets = st.store.domain_sets().unwrap_or_default();
    let desktop = st.settings_snapshot();
    let local_domains = st
        .local_domains
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    let local_domains: Vec<Value> = local_domains
        .iter()
        .map(|item| json!({ "domain": item.domain, "port": item.port }))
        .collect();
    let engine_present = |name: &str| st.dir.join(name).is_file() || st.dir.join("bin").join(name).is_file();
    let value = json!({
        "file": file,
        "active": active.map(|row| json!({
            "slug": row.slug,
            "config": row.config_json,
        })),
        "direct": sets.direct,
        "localDomains": local_domains,
        "telegram": {
            "enabled": desktop.telegram_enabled,
            "port": desktop.telegram_port,
            "secret": desktop.telegram_secret,
        },
        "channels": {
            "xray": desktop.xray_enabled,
            "wireguard": desktop.wireguard_enabled,
        },
        "engines": {
            "xray": engine_present("xray"),
            "wireproxy": engine_present("wireproxy"),
            "ciadpi": engine_present("ciadpi"),
            "tgws": engine_present("tgws-proxy"),
        },
        "wireguard": crate::engines::wireproxy::is_configured(&st.dir),
    });
    value.to_string()
}

pub async fn apply_now(st: &Arc<AppState>) {
    let Some(ctx) = context() else {
        return;
    };
    // Фиксируем снимок ДО применения: если настройки изменились во время
    // apply (VLESS/DPI/локальные домены), watcher увидит разницу и применит
    // их следующим тиком, а не проглотит изменение.
    let before = fingerprint(st, ctx);
    match runtime::apply(ctx, st).await {
        Ok(()) => {
            if let Ok(mut guard) = ctx.last_fingerprint.lock() {
                *guard = Some(before);
            }
            ctx.wake.notify_one();
        }
        Err(error) => crate::wlog!("router: ошибка применения — {error:#}"),
    }
}

const TGWS_URL: &str =
    "https://github.com/devcustrom/vless-pac-proxy/releases/latest/download/tgws-proxy-linux-arm64";

/// Чистая установка router ещё не имеет sidecar в корне данных: скачиваем
/// тот же linux-arm64 бинарник, что и старый router, и запускаем супервизор.
async fn ensure_tgws_sidecar(data_dir: &Path) -> Result<bool> {
    let target = data_dir.join("tgws-proxy");
    if target.is_file() {
        return Ok(false);
    }
    let legacy = data_dir.join("bin").join("tgws-proxy");
    if legacy.is_file() {
        std::fs::copy(&legacy, &target)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
        }
        return Ok(true);
    }
    if std::env::consts::OS != "linux" || std::env::consts::ARCH != "aarch64" {
        return Ok(false);
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent(format!("wireproxy-control/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let response = client
        .get(TGWS_URL)
        .send()
        .await
        .context("загрузка tgws-proxy")?
        .error_for_status()
        .context("сервер вернул ошибку для tgws-proxy")?;
    let bytes = response.bytes().await?.to_vec();
    if bytes.len() < 4 || &bytes[..4] != b"ELF" {
        anyhow::bail!("tgws-proxy: скачанный файл не является ELF");
    }
    let tmp = data_dir.join("tgws-proxy.download");
    std::fs::write(&tmp, &bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
    }
    if target.exists() {
        let _ = std::fs::remove_file(&target);
    }
    std::fs::rename(&tmp, &target)?;
    crate::wlog!("router: tgws-proxy скачан");
    Ok(true)
}

fn seed_tg_local_domain(st: &Arc<AppState>, ctx: &RouterContext) -> Result<()> {
    if st.store.meta_get("router_tg_domain_seeded")?.is_some() {
        return Ok(());
    }
    let mut list = st
        .local_domains
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    if !list
        .iter()
        .any(|item| item.port == runtime::TG_PAGE_PORT)
    {
        let mut domain = ctx
            .file_snapshot()
            .settings
            .local_domain
            .trim()
            .to_lowercase();
        if domain.is_empty() {
            domain = "tg.lan".into();
        }
        list.retain(|item| item.domain != domain);
        list.push(crate::net::local_proxy::LocalDomain {
            domain,
            port: runtime::TG_PAGE_PORT,
        });
        st.set_local_domains(&list)?;
    }
    st.store
        .meta_set("router_tg_domain_seeded", &chrono::Utc::now().to_rfc3339())?;
    Ok(())
}

/// Меняет домен страницы Telegram, сохраняя одну запись local_domains
/// с портом TG_PAGE_PORT.
pub fn replace_telegram_domain_in_store(st: &Arc<AppState>, domain: &str) -> Result<()> {
    let domain = domain.trim().to_lowercase();
    if domain.is_empty() {
        anyhow::bail!("пустой домен");
    }
    let mut list = st
        .local_domains
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    list.retain(|item| item.port != runtime::TG_PAGE_PORT && item.domain != domain);
    list.push(crate::net::local_proxy::LocalDomain {
        domain,
        port: runtime::TG_PAGE_PORT,
    });
    st.set_local_domains(&list)?;
    Ok(())
}

/// На LAN браузеры всегда резолвят *.localhost в петлю устройства — такие
/// записи переносим в *.lan, чтобы они работали как обычные локальные домены.
fn normalize_lan_domains(st: &Arc<AppState>) -> Result<()> {
    let list = st
        .local_domains
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    let mut next: Vec<crate::net::local_proxy::LocalDomain> = Vec::new();
    let mut changed = false;
    for item in list {
        let domain = item.domain.trim().to_lowercase();
        let domain = if let Some(prefix) = domain.strip_suffix(".localhost") {
            changed = true;
            format!("{prefix}.lan")
        } else {
            if domain != item.domain {
                changed = true;
            }
            domain
        };
        if domain.is_empty() || next.iter().any(|existing| existing.domain == domain) {
            changed = true;
            continue;
        }
        next.push(crate::net::local_proxy::LocalDomain {
            domain,
            port: item.port,
        });
    }
    if changed {
        st.set_local_domains(&next)?;
    }
    Ok(())
}

pub fn set_telegram_domain(st: &Arc<AppState>, domain: &str) -> Result<()> {
    replace_telegram_domain_in_store(st, domain)?;
    if let Some(ctx) = context() {
        let mut file = ctx.file_snapshot();
        file.settings.local_domain = domain.trim().to_lowercase();
        ctx.save_file(&file)?;
        ctx.wake.notify_one();
    }
    Ok(())
}

/// Выключает VPN/DPI-шлюз (используется при отключении канала VLESS).
pub fn force_mode_off() -> Result<()> {
    if let Some(ctx) = context() {
        let mut file = ctx.file_snapshot();
        if file.settings.mode != "off" {
            file.settings.mode = "off".into();
            ctx.save_file(&file)?;
        }
        ctx.wake.notify_one();
    }
    Ok(())
}

pub async fn run() -> Result<()> {
    // На NanoPi 127.0.0.1:8081 занят admin-портом tproxy-server, поэтому
    // умный desktop-прокси слушает 8082 (если порт не задан вручную).
    if std::env::var_os("WPC_SMART_PROXY_PORT").is_none() {
        std::env::set_var("WPC_SMART_PROXY_PORT", "8082");
    }
    let data_dir = state::data_dir_from_env();
    std::fs::create_dir_all(&data_dir)
        .with_context(|| format!("не удалось создать {}", data_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700));
    }
    std::env::set_current_dir(&data_dir)
        .with_context(|| format!("не удалось перейти в {}", data_dir.display()))?;
    if let Err(error) = crate::logging::init(&data_dir) {
        eprintln!("wireproxy-router: лог не инициализирован: {error:#}");
    }
    let _ = std::fs::create_dir_all(data_dir.join("logs"));
    let _ = std::fs::create_dir_all(data_dir.join("certs"));

    // Миграция старого standalone state.json в SQLite и router-state.json.
    if let Err(error) = state::migrate_legacy(&data_dir) {
        crate::wlog!("router: миграция старого состояния не завершена — {error:#}");
    }
    let mut file_state = RouterFileState::load_or_default(&data_dir)?;
    file_state.normalize();
    file_state.save(&data_dir)?;
    let panel_port = file_state.settings.panel_port;
    let panel_token = file_state.settings.panel_token.clone();
    write_panel_token_file(&data_dir, &panel_token);

    let ctx = Arc::new(RouterContext {
        data_dir: data_dir.clone(),
        file: RwLock::new(file_state),
        status: StdMutex::new(RuntimeStatus::default()),
        apply_lock: AsyncMutex::new(()),
        byedpi: AsyncMutex::new(None),
        last_fingerprint: StdMutex::new(None),
        wake: Notify::new(),
    });
    let _ = GLOBAL.set(ctx.clone());
    ACTIVE.store(true, Ordering::SeqCst);

    // DNS-сервер для LAN (redirect из nftables на :15353).
    match DnsServer::new(dns_config()) {
        Ok(server) => match server.spawn("0.0.0.0") {
            Ok(()) => crate::wlog!("router: DNS слушает 0.0.0.0:{}", dns::DNS_PORT),
            Err(error) => crate::wlog!("router: DNS-сервер не запущен — {error:#}"),
        },
        Err(error) => crate::wlog!("router: DNS-сервер не создан — {error:#}"),
    }

    let st = AppState::new(data_dir.clone(), panel_port, false)?;
    // Router-режим всегда показывает полный desktop-интерфейс и LAN-адрес Telegram.
    let mut next_settings = st.settings_snapshot();
    if next_settings.simple_ui {
        next_settings.simple_ui = false;
    }
    if !next_settings.onboarding_done {
        next_settings.onboarding_done = true;
    }
    if next_settings.telegram_host != "0.0.0.0" {
        next_settings.telegram_host = "0.0.0.0".into();
    }
    if !crate::telegram::config::valid_secret(&next_settings.telegram_secret) {
        next_settings.telegram_secret = crate::telegram::config::generate_secret();
    }
    if next_settings.telegram_port == 0 {
        next_settings.telegram_port = 1443;
    }
    st.update_settings(|settings| *settings = next_settings.clone())?;
    if let Err(error) = seed_tg_local_domain(&st, &ctx) {
        crate::wlog!("router: не удалось добавить tg-домен в локальные домены — {error:#}");
    }
    if let Err(error) = normalize_lan_domains(&st) {
        crate::wlog!("router: не удалось нормализовать локальные домены — {error:#}");
    }

    if !data_dir.join("tgws-proxy").is_file() {
        let dir = data_dir.clone();
        let st_side = st.clone();
        tokio::spawn(async move {
            match ensure_tgws_sidecar(&dir).await {
                Ok(true) => {
                    if st_side.settings_snapshot().telegram_enabled {
                        if let Err(error) = crate::telegram::supervisor::start(&st_side) {
                            crate::wlog!("router: запуск Telegram sidecar — {error:#}");
                        }
                    }
                }
                Ok(false) => {}
                Err(error) => crate::wlog!("router: tgws-proxy не скачан — {error:#}"),
            }
        });
    }
    crate::api::start_services(st.clone()).await;

    // Каталог стратегий ByeDPI обновляется сам (как на Android): при первом
    // запуске/старше суток подтягиваем Zaprett, чтобы во вкладке «Обход DPI»
    // были все стратегии, а не только три встроенные.
    {
        let ctx_catalog = ctx.clone();
        tokio::spawn(async move {
            loop {
                let file = ctx_catalog.file_snapshot();
                if strategies::needs_refresh(&file, state::unix_now()) {
                    match strategies::refresh_strategies().await {
                        Ok(fetched) => {
                            let count = fetched.len();
                            let mut next = ctx_catalog.file_snapshot();
                            if strategies::merge_fetched(&mut next, fetched, state::unix_now()) {
                                match ctx_catalog.save_file(&next) {
                                    Ok(()) => {
                                        crate::logging::log(format!(
                                            "router: каталог стратегий обновлён из Zaprett ({count})"
                                        ));
                                        ctx_catalog.wake.notify_one();
                                    }
                                    Err(error) => crate::logging::log(format!(
                                        "router: не удалось сохранить стратегии — {error:#}"
                                    )),
                                }
                            }
                        }
                        Err(error) => crate::logging::log(format!(
                            "router: каталог стратегий Zaprett не загружен — {error:#}"
                        )),
                    }
                }
                tokio::time::sleep(Duration::from_secs(6 * 60 * 60)).await;
            }
        });
    }

    // Панель: полный desktop API + router-маршруты + токен-авторизация.
    let panel_listener = tokio::net::TcpListener::bind(("0.0.0.0", panel_port))
        .await
        .with_context(|| format!("не удалось занять порт панели {panel_port}"))?;
    let panel_app = crate::api::app(st.clone())
        .merge(api::routes(st.clone()))
        .layer(axum::middleware::from_fn(api::auth_middleware));
    let panel_server = tokio::spawn(async move {
        if let Err(error) = axum::serve(panel_listener, panel_app).await {
            crate::wlog!("router: панель остановлена — {error}");
        }
    });

    // LAN HTTP-роутер локальных доменов: tg.lan -> страница Telegram с QR,
    // остальные записи local_domains проксируются по Host на свои порты.
    let tg_listener = match tokio::net::TcpListener::bind(("0.0.0.0", runtime::TG_PAGE_PORT)).await
    {
        Ok(listener) => Some(listener),
        Err(error) => {
            crate::wlog!(
                "router: LAN-страница не запущена (порт {}): {error}",
                runtime::TG_PAGE_PORT
            );
            None
        }
    };
    let lan_state = st.clone();
    let tg_server = tokio::spawn(async move {
        if let Some(listener) = tg_listener {
            lan_page::serve(lan_state, listener).await;
        }
    });

    // Telegram Web mirror на 8790.
    let tgweb_listener = match tokio::net::TcpListener::bind(("0.0.0.0", tgweb::TG_WEB_PORT)).await {
        Ok(listener) => Some(listener),
        Err(error) => {
            crate::wlog!(
                "router: Telegram Web прокси не запущен (порт {}): {error}",
                tgweb::TG_WEB_PORT
            );
            None
        }
    };
    let tgweb_router = tgweb::state().ok().map(tgweb::router);
    let tgweb_server = tokio::spawn(async move {
        if let (Some(listener), Some(router)) = (tgweb_listener, tgweb_router) {
            if let Err(error) = axum::serve(listener, router).await {
                crate::wlog!("router: Telegram Web прокси остановлен — {error}");
            }
        }
    });

    // HTTP/HTTPS web-proxy на 8791 (логин/пароль из router-state.json).
    let webproxy_listener =
        match tokio::net::TcpListener::bind(("0.0.0.0", webproxy::WEB_PROXY_PORT)).await {
            Ok(listener) => Some(listener),
            Err(error) => {
                crate::wlog!(
                    "router: web-proxy не запущен (порт {}): {error}",
                    webproxy::WEB_PROXY_PORT
                );
                None
            }
        };
    let snapshot = ctx.file_snapshot();
    let webproxy_user = snapshot.settings.web_proxy_user.clone();
    let webproxy_password = snapshot.settings.web_proxy_password.clone();
    let webproxy_server = tokio::spawn(async move {
        if let Some(listener) = webproxy_listener {
            crate::wlog!("router: web-proxy слушает 0.0.0.0:{}", webproxy::WEB_PROXY_PORT);
            webproxy::run(listener, webproxy_user, webproxy_password).await;
        }
    });

    // Watcher: пересобирает gateway при изменении профиля/доменов/настроек.
    {
        let ctx_watch = ctx.clone();
        let st_watch = st.clone();
        tokio::spawn(async move {
            loop {
                let before = fingerprint(&st_watch, &ctx_watch);
                let changed = ctx_watch
                    .last_fingerprint
                    .lock()
                    .ok()
                    .map(|guard| guard.as_deref() != Some(before.as_str()))
                    .unwrap_or(true);
                if changed {
                    apply_now(&st_watch).await;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {},
                    _ = ctx_watch.wake.notified() => {},
                }
            }
        });
    }

    crate::wlog!("router: панель http://0.0.0.0:{panel_port}/ (токен в panel-token)");

    shutdown_signal().await;
    crate::wlog!("router: останавливаю Wireproxy Router…");
    runtime::shutdown(&ctx).await;
    crate::api::cleanup(&st);
    panel_server.abort();
    tg_server.abort();
    tgweb_server.abort();
    webproxy_server.abort();
    Ok(())
}
