use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, Request, State};
use axum::http::{header, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use include_dir::{include_dir, Dir};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::RwLock;

use crate::profiles;
use crate::runtime::{self, Runtime};
use crate::state::{random_hex, StoredState, APP_VERSION};
use crate::strategies;
use crate::xray_config;

/// Общий веб-фронтенд приложения (Vue + Vite), тот же, что у desktop-панели.
static UI: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../web/dist");

pub struct AppState {
    pub data_dir: PathBuf,
    pub state: RwLock<StoredState>,
    pub runtime: Arc<Runtime>,
}

type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn err(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": message.into() })))
}

fn bad(message: impl Into<String>) -> (StatusCode, Json<Value>) {
    err(StatusCode::BAD_REQUEST, message)
}

pub fn panel_router(state: Arc<AppState>) -> Router {
    let routes = Router::new()
        .route("/", get(panel_page))
        .route("/api/login", post(login))
        .route("/api/status", get(status_handler))
        .route("/api/logs", get(logs_handler))
        .route("/api/profiles", post(profile_add))
        .route("/api/profiles/{id}", delete(profile_delete))
        .route("/api/profiles/{id}/connect", post(profile_connect))
        .route("/api/subscriptions", post(subscription_add))
        .route("/api/subscriptions/{id}", delete(subscription_delete))
        .route("/api/subscriptions/{id}/refresh", post(subscription_refresh))
        .route("/api/connect", post(connect))
        .route("/api/disconnect", post(disconnect))
        .route("/api/dpi-only", post(dpi_only))
        .route("/api/settings", post(settings_update))
        .route("/api/telegram", post(telegram_update))
        .route("/api/strategies/refresh", post(strategies_refresh))
        .route("/api/strategies/select", post(strategies_select))
        .route("/api/strategies/auto", post(strategies_auto))
        .route("/health", get(health))
        .fallback(static_files)
        .layer(middleware::from_fn_with_state(state.clone(), auth_middleware))
        .with_state(state);
    routes
}

pub fn tg_page_router(state: Arc<AppState>) -> Router {
    Router::new()
        .fallback(tg_page)
        .with_state(state)
}

async fn auth_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if !path.starts_with("/api/") || path == "/api/login" || path == "/health" {
        return next.run(req).await;
    }
    let provided = req
        .headers()
        .get("x-wp-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let expected = state.state.read().await.settings.panel_token.clone();
    if !expected.is_empty() && provided == expected {
        next.run(req).await
    } else {
        err(StatusCode::UNAUTHORIZED, "unauthorized").into_response()
    }
}

fn panel_index() -> String {
    let mut html = UI
        .get_file("index.html")
        .and_then(|file| file.contents_utf8())
        .unwrap_or("")
        .to_string();
    html = html.replace(
        "</head>",
        "<script>window.__WPR_ROUTER__=true;</script></head>",
    );
    html
}

async fn panel_page() -> Html<String> {
    Html(panel_index())
}

fn asset_content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "application/octet-stream",
    }
}

async fn static_files(uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    if raw_path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    if raw_path.is_empty() {
        return panel_page().await.into_response();
    }
    if let Some(file) = UI.get_file(raw_path) {
        let mime = asset_content_type(raw_path);
        return (
            [(header::CONTENT_TYPE, mime)],
            file.contents().to_vec(),
        )
            .into_response();
    }
    if raw_path.starts_with("assets/") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    panel_page().await.into_response()
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "version": APP_VERSION }))
}

#[derive(Deserialize)]
struct LoginBody {
    token: String,
}

async fn login(State(state): State<Arc<AppState>>, Json(body): Json<LoginBody>) -> ApiResult {
    let expected = state.state.read().await.settings.panel_token.clone();
    if !expected.is_empty() && body.token.trim() == expected {
        Ok(Json(json!({ "ok": true })))
    } else {
        Err(err(StatusCode::UNAUTHORIZED, "Неверный токен"))
    }
}

async fn status_json(state: &Arc<AppState>) -> Value {
    let stored = state.state.read().await.clone();
    let snapshot = state.runtime.snapshot().await;
    let actual_tg_port = if snapshot.tgws_port > 0 {
        snapshot.tgws_port
    } else {
        stored.settings.telegram_port
    };
    let profiles: Vec<Value> = stored
        .profiles
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "protocol": p.protocol,
                "address": p.address,
                "port": p.port,
                "sourceId": p.source_id
            })
        })
        .collect();
    let settings = json!({
        "directDomains": stored.settings.direct_domains,
        "youtubeDpi": stored.settings.youtube_dpi,
        "dpiEnabled": stored.settings.dpi_enabled,
        "dpiStrategy": stored.settings.dpi_strategy,
        "dpiStrategyName": strategies::strategy_name(&stored, &stored.settings.dpi_strategy),
        "telegramEnabled": stored.settings.telegram_enabled,
        "telegramPort": actual_tg_port,
        "localDomain": stored.settings.local_domain,
        "localIp": stored.settings.effective_local_ip(),
        "lanIp": stored.settings.lan_ip,
        "lanIf": stored.settings.lan_if,
        "mode": stored.settings.mode,
        "activeProfile": stored.settings.active_profile
    });
    let telegram_link = runtime::telegram_link(&stored.settings, actual_tg_port);
    json!({
        "version": APP_VERSION,
        "runtime": snapshot,
        "settings": settings,
        "profiles": profiles,
        "subscriptions": stored.subscriptions,
        "strategies": stored.strategies,
        "telegramLink": telegram_link,
        "localDomainUrl": format!("http://{}", stored.settings.local_domain),
        "localDomainIpUrl": format!("http://{}", stored.settings.effective_local_ip()),
        "webProxyUrl": format!("http://{}:{}/k/", stored.settings.lan_ip, crate::tgweb::TG_WEB_PORT),
        "webProxy": {
            "host": stored.settings.lan_ip,
            "port": crate::webproxy::WEB_PROXY_PORT,
            "user": stored.settings.web_proxy_user,
            "password": stored.settings.web_proxy_password
        },
        "routes": {
            "directConfigured": xray_config::direct_domains_count(&stored.settings)
        }
    })
}

async fn status_handler(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(status_json(&state).await)
}

async fn logs_handler() -> Json<Value> {
    Json(json!({ "lines": crate::recent_logs() }))
}

async fn persist_and_apply(state: &Arc<AppState>, stored: StoredState) -> ApiResult {
    let snapshot = stored.clone();
    {
        let mut guard = state.state.write().await;
        guard.clone_from(&stored);
        guard
            .save(&state.data_dir)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    }
    state
        .runtime
        .apply(&snapshot)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    Ok(Json(status_json(state).await))
}

async fn save_state(state: &Arc<AppState>, stored: &StoredState) -> Result<(), (StatusCode, Json<Value>)> {
    stored
        .save(&state.data_dir)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))
}

#[derive(Deserialize)]
struct AddProfileBody {
    link: Option<String>,
    raw: Option<String>,
    name: Option<String>,
}

async fn profile_add(
    State(state): State<Arc<AppState>>,
    Json(body): Json<AddProfileBody>,
) -> ApiResult {
    let raw = body
        .link
        .or(body.raw)
        .unwrap_or_default()
        .trim()
        .to_string();
    if raw.is_empty() {
        return Err(bad("Вставьте ссылку профиля или WireGuard-конфиг"));
    }
    let mut stored = state.state.read().await.clone();
    let mut profile = profiles::make_profile(&mut stored, &raw, None)
        .map_err(|e| bad(format!("{e:#}")))?;
    if let Some(name) = body.name.map(|n| n.trim().to_string()) {
        if !name.is_empty() {
            profile.name = name.chars().take(80).collect();
        }
    }
    stored.profiles.push(profile.clone());
    if stored.settings.active_profile.is_none() {
        stored.settings.active_profile = Some(profile.id);
    }
    stored.normalize();
    save_state(&state, &stored).await?;
    state.state.write().await.clone_from(&stored);
    Ok(Json(status_json(&state).await))
}

async fn profile_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> ApiResult {
    let mut stored = state.state.read().await.clone();
    stored.profiles.retain(|p| p.id != id);
    if stored.settings.active_profile == Some(id) {
        stored.settings.active_profile = stored
            .profiles
            .iter()
            .find(|p| p.source_id.is_none())
            .or_else(|| stored.profiles.first())
            .map(|p| p.id);
        if stored.settings.active_profile.is_none() && stored.settings.mode == "vpn" {
            stored.settings.mode = "off".into();
        }
    }
    let should_apply = stored.settings.mode != "off";
    if should_apply {
        persist_and_apply(&state, stored).await
    } else {
        save_state(&state, &stored).await?;
        state.state.write().await.clone_from(&stored);
        Ok(Json(status_json(&state).await))
    }
}

async fn profile_connect(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> ApiResult {
    connect_inner(state, Some(id)).await
}

#[derive(Deserialize)]
struct ConnectBody {
    profile_id: Option<u64>,
}

async fn connect(
    State(state): State<Arc<AppState>>,
    Json(body): Json<ConnectBody>,
) -> ApiResult {
    connect_inner(state, body.profile_id).await
}

async fn connect_inner(state: Arc<AppState>, profile_id: Option<u64>) -> ApiResult {
    let mut stored = state.state.read().await.clone();
    let id = profile_id
        .or(stored.settings.active_profile)
        .ok_or_else(|| bad("Сначала добавьте или выберите профиль сервера"))?;
    if !stored.profiles.iter().any(|p| p.id == id) {
        return Err(bad("Профиль не найден"));
    }
    stored.settings.active_profile = Some(id);
    stored.settings.mode = "vpn".into();
    persist_and_apply(&state, stored).await
}

async fn disconnect(State(state): State<Arc<AppState>>) -> ApiResult {
    let mut stored = state.state.read().await.clone();
    stored.settings.mode = "off".into();
    persist_and_apply(&state, stored).await
}

#[derive(Deserialize)]
struct DpiOnlyBody {
    enabled: bool,
}

async fn dpi_only(
    State(state): State<Arc<AppState>>,
    Json(body): Json<DpiOnlyBody>,
) -> ApiResult {
    let mut stored = state.state.read().await.clone();
    if body.enabled {
        stored.settings.mode = "dpi".into();
    } else if stored.settings.mode == "dpi" {
        stored.settings.mode = "off".into();
    }
    persist_and_apply(&state, stored).await
}

#[derive(Deserialize)]
struct SubscriptionBody {
    url: String,
}

async fn subscription_add(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SubscriptionBody>,
) -> ApiResult {
    let url = body.url.trim().to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(bad("URL подписки должен начинаться с http(s)://"));
    }
    let mut stored = state.state.read().await.clone();
    if stored.subscriptions.iter().any(|s| s.url == url) {
        return Err(bad("Такая подписка уже добавлена"));
    }
    let subscription = profiles::add_subscription(&mut stored, &url);
    let sub_id = subscription.id;
    stored.subscriptions.push(subscription);
    let (links, error) = profiles::refresh_subscription_url(&url).await;
    apply_subscription_links(&mut stored, sub_id, links, error);
    stored.normalize();
    save_state(&state, &stored).await?;
    state.state.write().await.clone_from(&stored);
    Ok(Json(status_json(&state).await))
}

async fn subscription_refresh(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> ApiResult {
    let mut stored = state.state.read().await.clone();
    let url = stored
        .subscriptions
        .iter()
        .find(|s| s.id == id)
        .map(|s| s.url.clone())
        .ok_or_else(|| bad("Подписка не найдена"))?;
    let (links, error) = profiles::refresh_subscription_url(&url).await;
    apply_subscription_links(&mut stored, id, links, error);
    stored.normalize();
    let mode_active = stored.settings.mode != "off";
    if mode_active {
        persist_and_apply(&state, stored).await
    } else {
        save_state(&state, &stored).await?;
        state.state.write().await.clone_from(&stored);
        Ok(Json(status_json(&state).await))
    }
}

async fn subscription_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> ApiResult {
    let mut stored = state.state.read().await.clone();
    stored.subscriptions.retain(|s| s.id != id);
    stored.profiles.retain(|p| p.source_id != Some(id));
    if stored
        .settings
        .active_profile
        .map(|active| !stored.profiles.iter().any(|p| p.id == active))
        .unwrap_or(false)
    {
        stored.settings.active_profile = stored.profiles.first().map(|p| p.id);
        if stored.settings.active_profile.is_none() && stored.settings.mode == "vpn" {
            stored.settings.mode = "off".into();
        }
    }
    stored.normalize();
    if stored.settings.mode != "off" {
        persist_and_apply(&state, stored).await
    } else {
        save_state(&state, &stored).await?;
        state.state.write().await.clone_from(&stored);
        Ok(Json(status_json(&state).await))
    }
}

fn apply_subscription_links(
    stored: &mut StoredState,
    sub_id: u64,
    links: Vec<(String, String)>,
    error: Option<String>,
) {
    if links.is_empty() {
        if let Some(sub) = stored.subscriptions.iter_mut().find(|s| s.id == sub_id) {
            sub.updated_at = chrono::Utc::now().timestamp();
            sub.last_error = error;
        }
        return;
    }
    let old_active = stored.settings.active_profile;
    stored.profiles.retain(|p| p.source_id != Some(sub_id));
    let mut first_new = None;
    for (name, link) in links {
        if let Ok(mut profile) = profiles::make_profile(stored, &link, Some(sub_id)) {
            profile.name = name.chars().take(120).collect();
            if first_new.is_none() {
                first_new = Some(profile.id);
            }
            stored.profiles.push(profile);
        }
    }
    if let Some(sub) = stored.subscriptions.iter_mut().find(|s| s.id == sub_id) {
        sub.updated_at = chrono::Utc::now().timestamp();
        sub.last_error = error;
    }
    let active_exists = old_active
        .map(|id| stored.profiles.iter().any(|p| p.id == id))
        .unwrap_or(false);
    if !active_exists {
        stored.settings.active_profile = first_new.or_else(|| stored.profiles.first().map(|p| p.id));
        if stored.settings.active_profile.is_none() && stored.settings.mode == "vpn" {
            stored.settings.mode = "off".into();
        }
    }
}

fn parse_port(value: Option<&Value>, default: u16) -> Result<u16, (StatusCode, Json<Value>)> {
    match value {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n
            .as_u64()
            .filter(|v| (1..=65535).contains(v))
            .map(|v| v as u16)
            .ok_or_else(|| bad("Некорректный порт")),
        Some(Value::String(s)) => s
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|v| *v >= 1)
            .ok_or_else(|| bad("Некорректный порт")),
        _ => Err(bad("Некорректный порт")),
    }
}

fn valid_domain_name(value: &str) -> bool {
    let v = value.trim();
    !v.is_empty()
        && v.len() <= 253
        && !v.starts_with('.')
        && !v.ends_with('.')
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

async fn settings_update(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let mut stored = state.state.read().await.clone();
    if let Some(value) = body.get("directDomains") {
        let mut domains = Vec::new();
        match value {
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        for part in text.split('\n') {
                            let d = part.trim().trim_start_matches("domain:").to_lowercase();
                            if !d.is_empty() && !d.starts_with('#') && !domains.contains(&d) {
                                domains.push(d);
                            }
                        }
                    }
                }
            }
            Value::String(text) => {
                for part in text.split(['\n', ',', ';', ' ']) {
                    let d = part.trim().trim_start_matches("domain:").to_lowercase();
                    if !d.is_empty() && !d.starts_with('#') && !domains.contains(&d) {
                        domains.push(d);
                    }
                }
            }
            _ => return Err(bad("directDomains должен быть списком")),
        }
        domains.truncate(500);
        stored.settings.direct_domains = domains;
    }
    if let Some(value) = body.get("youtubeDpi").and_then(Value::as_bool) {
        stored.settings.youtube_dpi = value;
    }
    if let Some(value) = body.get("dpiEnabled").and_then(Value::as_bool) {
        stored.settings.dpi_enabled = value;
    }
    if let Some(value) = body.get("dpiStrategy").and_then(Value::as_str) {
        let id = value.trim();
        if id.is_empty()
            || id.len() > 100
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        {
            return Err(bad("Некорректный id стратегии"));
        }
        stored.settings.dpi_strategy = id.to_string();
    }
    if let Some(value) = body.get("telegramEnabled").and_then(Value::as_bool) {
        stored.settings.telegram_enabled = value;
    }
    if let Some(value) = body.get("telegramPort") {
        let port = parse_port(Some(value), stored.settings.telegram_port)?;
        if port < 1024 {
            return Err(bad("Порт Telegram-прокси должен быть >= 1024"));
        }
        stored.settings.telegram_port = port;
    }
    if let Some(value) = body.get("localDomain").and_then(Value::as_str) {
        let domain = value.trim().to_lowercase();
        if !valid_domain_name(&domain) {
            return Err(bad("Некорректный локальный домен"));
        }
        stored.settings.local_domain = domain;
    }
    if let Some(value) = body.get("localIp").and_then(Value::as_str) {
        let ip = value.trim();
        if !ip.is_empty() {
            ip.parse::<Ipv4Addr>()
                .map_err(|_| bad("Некорректный локальный IP"))?;
        }
        stored.settings.local_ip = ip.to_string();
    }
    if let Some(value) = body.get("lanIp").and_then(Value::as_str) {
        let ip = value.trim();
        ip.parse::<Ipv4Addr>()
            .map_err(|_| bad("Некорректный LAN IP"))?;
        stored.settings.lan_ip = ip.to_string();
    }
    if let Some(value) = body.get("lanIf").and_then(Value::as_str) {
        let name = value.trim();
        if name.is_empty()
            || name.len() > 15
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        {
            return Err(bad("Некорректное имя LAN-интерфейса"));
        }
        stored.settings.lan_if = name.to_string();
    }
    stored.normalize();
    if stored.settings.mode != "off" || stored.settings.telegram_enabled {
        persist_and_apply(&state, stored).await
    } else {
        save_state(&state, &stored).await?;
        state.state.write().await.clone_from(&stored);
        Ok(Json(status_json(&state).await))
    }
}

#[derive(Deserialize)]
struct TelegramBody {
    enabled: Option<bool>,
    rotate_secret: Option<bool>,
}

async fn telegram_update(
    State(state): State<Arc<AppState>>,
    Json(body): Json<TelegramBody>,
) -> ApiResult {
    let mut stored = state.state.read().await.clone();
    if let Some(enabled) = body.enabled {
        stored.settings.telegram_enabled = enabled;
    }
    if body.rotate_secret.unwrap_or(false) {
        stored.settings.telegram_secret = random_hex(16);
    }
    stored.normalize();
    persist_and_apply(&state, stored).await
}

async fn strategies_refresh(State(state): State<Arc<AppState>>) -> ApiResult {
    let fetched = strategies::refresh_strategies()
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    let mut stored = state.state.read().await.clone();
    let old = stored.strategies.clone();
    let mut merged = Vec::new();
    for builtin in strategies::builtin_strategies() {
        if builtin.id != "strategy-yt-new-fix" {
            merged.push(
                old.iter()
                    .find(|s| s.id == builtin.id)
                    .cloned()
                    .unwrap_or(builtin),
            );
        }
    }
    for strategy in fetched {
        let updated = if let Some(previous) = old.iter().find(|s| s.id == strategy.id) {
            if previous.args == strategy.args {
                strategy_with_results(strategy, previous)
            } else {
                strategy
            }
        } else {
            strategy
        };
        merged.push(updated);
    }
    stored.strategies = merged;
    stored.strategies_updated_at = chrono::Utc::now().timestamp();
    strategies::ensure_builtins(&mut stored);
    save_state(&state, &stored).await?;
    state.state.write().await.clone_from(&stored);
    Ok(Json(status_json(&state).await))
}

fn strategy_with_results(
    mut next: crate::state::Strategy,
    previous: &crate::state::Strategy,
) -> crate::state::Strategy {
    next.latency_ms = previous.latency_ms;
    next.available = previous.available;
    next.last_error = previous.last_error.clone();
    next.checked_at = previous.checked_at;
    next
}

#[derive(Deserialize)]
struct StrategySelectBody {
    id: String,
}

async fn strategies_select(
    State(state): State<Arc<AppState>>,
    Json(body): Json<StrategySelectBody>,
) -> ApiResult {
    let mut stored = state.state.read().await.clone();
    let id = body.id.trim();
    if !stored.strategies.iter().any(|s| s.id == id)
        && id != "light"
        && id != "aggressive"
        && id != "medium"
    {
        return Err(bad("Стратегия не найдена"));
    }
    stored.settings.dpi_strategy = id.to_string();
    if stored.settings.mode != "off" {
        persist_and_apply(&state, stored).await
    } else {
        save_state(&state, &stored).await?;
        state.state.write().await.clone_from(&stored);
        Ok(Json(status_json(&state).await))
    }
}

async fn strategies_auto(State(state): State<Arc<AppState>>) -> ApiResult {
    let (data_dir, list) = {
        let stored = state.state.read().await;
        (state.data_dir.clone(), stored.strategies.clone())
    };
    let results = strategies::test_strategies(&data_dir, list, 3).await;
    let mut stored = state.state.read().await.clone();
    let mut best: Option<(String, u64)> = None;
    for result in &results {
        if let Some(strategy) = stored.strategies.iter_mut().find(|s| s.id == result.id) {
            strategy.latency_ms = result.latency_ms;
            strategy.available = Some(result.latency_ms.is_some());
            strategy.last_error = result.error.clone();
            strategy.checked_at = chrono::Utc::now().timestamp();
        }
        if let (Some(ms), None) = (result.latency_ms, &best) {
            best = Some((result.id.clone(), ms));
        } else if let (Some(ms), Some((_, best_ms))) = (result.latency_ms, &best) {
            if ms < *best_ms {
                best = Some((result.id.clone(), ms));
            }
        }
    }
    if let Some((id, _)) = &best {
        stored.settings.dpi_strategy = id.clone();
    }
    stored.normalize();
    save_state(&state, &stored).await?;
    state.state.write().await.clone_from(&stored);
    if stored.settings.mode != "off" {
        let snapshot = stored.clone();
        state
            .runtime
            .apply(&snapshot)
            .await
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    }
    let mut value = status_json(&state).await;
    value["bestStrategy"] = json!(best.as_ref().map(|(id, _)| id));
    Ok(Json(value))
}

async fn tg_page(State(state): State<Arc<AppState>>) -> Html<String> {
    let stored = state.state.read().await.clone();
    let runtime_snapshot = state.runtime.snapshot().await;
    let port = if runtime_snapshot.tgws_port > 0 {
        runtime_snapshot.tgws_port
    } else {
        stored.settings.telegram_port
    };
    let running = runtime_snapshot.tgws_running && stored.settings.telegram_enabled;
    let link = runtime::telegram_link(&stored.settings, port);
    let domain = html_escape(&stored.settings.local_domain);
    let lan_ip = html_escape(&stored.settings.lan_ip);
    let html = if running {
        let escaped_link = html_escape(&link);
        format!(
            r#"<!doctype html>
<html lang="ru"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Telegram-прокси · {domain}</title>
<style>body{{font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:#0f1115;color:#e8eaed;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;padding:24px;box-sizing:border-box}}main{{max-width:460px;width:100%;background:#171a21;border:1px solid #2b303a;border-radius:20px;padding:28px;text-align:center}}h1{{font-size:22px;margin:0 0 8px}}p{{color:#9aa4b2;line-height:1.5;margin:8px 0 18px}}a.btn{{display:block;background:#2ea6ff;color:#001018;text-decoration:none;font-weight:700;padding:16px 20px;border-radius:14px;font-size:18px}}code{{display:block;word-break:break-all;background:#0f1115;border-radius:12px;padding:12px;color:#c7d1df;font-size:12px;margin-top:18px}}.hint{{font-size:13px;color:#7c8796;margin-top:16px}}</style></head>
<body><main>
<h1>Telegram-прокси на NanoPi</h1>
<p>Нажмите кнопку ниже, чтобы добавить прокси в Telegram. Устройство должно быть в этой же локальной сети.</p>
<a class="btn" id="add" href="{escaped_link}">Добавить прокси в Telegram</a>
<p class="hint">Если Telegram не открылся автоматически — нажмите кнопку ещё раз или скопируйте ссылку.</p>
<code id="link">{escaped_link}</code>
<p class="hint">Сервер: {lan_ip} · порт: {port} · домен: {domain}</p>
<script>
setTimeout(function(){{ try {{ document.getElementById('add').click(); }} catch (e) {{}} }}, 250);
</script>
</main></body></html>"#
        )
    } else {
        format!(
            r#"<!doctype html>
<html lang="ru"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Telegram-прокси · {domain}</title>
<style>body{{font-family:system-ui,sans-serif;background:#0f1115;color:#e8eaed;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;padding:24px;box-sizing:border-box}}main{{max-width:460px;background:#171a21;border:1px solid #2b303a;border-radius:20px;padding:28px;text-align:center}}p{{color:#9aa4b2;line-height:1.5}}</style></head>
<body><main><h1>Telegram-прокси выключен</h1><p>Откройте панель Wireproxy Router на {lan_ip} и включите Telegram-прокси.</p></main></body></html>"#
        )
    };
    Html(html)
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
