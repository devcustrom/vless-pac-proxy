//! Router-специфичные API-маршруты и токен-авторизация панели.
use std::net::Ipv4Addr;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::router::state::{unix_now, Strategy};
use crate::router::strategies;
use crate::state::AppState;

const COOKIE_NAME: &str = "wpr_token";

pub fn routes(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/router/login", post(login))
        .route("/api/router/logout", post(logout))
        .route("/api/router/status", get(status_get))
        .route("/api/router/config", post(config_post))
        .route("/api/router/apply", post(apply_post))
        .route("/api/router/connect", post(connect_post))
        .route("/api/router/disconnect", post(disconnect_post))
        .route("/api/router/dpi-only", post(dpi_only))
        .route("/api/router/strategies/refresh", post(strategies_refresh))
        .route("/api/router/strategies/select", post(strategies_select))
        .route("/api/router/strategies/auto", post(strategies_auto))
        .route("/api/router/logs", get(logs_get))
        .route("/share-tg", get(share_tg_page))
        .route("/tg-lan", get(legacy_removed))
        .route("/tg", get(legacy_removed))
        .route("/tg.lan", get(legacy_removed))
        .with_state(state)
}

/// Проверка токена для `/api/*`, кроме login/health. Печенька HttpOnly
/// ставится после входа; заголовок X-WP-Token тоже принимается.
pub async fn auth_middleware(req: Request, next: Next) -> Response {
    let Some(ctx) = crate::router::context() else {
        return next.run(req).await;
    };
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    if !path.starts_with("/api/")
        || path == "/api/router/login"
        || path == "/health"
        || path == "/api/health"
    {
        return next.run(req).await;
    }
    let expected = ctx.file_snapshot().settings.panel_token;
    let provided_header = req
        .headers()
        .get("x-wp-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let provided_cookie = req
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| {
            raw.split(';').find_map(|part| {
                let part = part.trim();
                part.strip_prefix(&format!("{COOKIE_NAME}="))
                    .map(str::to_string)
            })
        })
        .unwrap_or_default();
    let ok = !expected.is_empty()
        && (provided_header == expected || provided_cookie == expected);
    if !ok {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }
    let response = next.run(req).await;
    if method == axum::http::Method::POST {
        crate::router::notify_apply();
    }
    response
}

async fn status_get(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(crate::router::status_json(&st))
}

#[derive(serde::Deserialize)]
struct LoginBody {
    token: String,
}

async fn login(Json(body): Json<LoginBody>) -> Response {
    let Some(ctx) = crate::router::context() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "router mode disabled" })),
        )
            .into_response();
    };
    let expected = ctx.file_snapshot().settings.panel_token;
    if expected.is_empty() || body.token.trim() != expected {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Неверный токен" })),
        )
            .into_response();
    }
    let cookie = format!("{COOKIE_NAME}={expected}; Path=/; HttpOnly; SameSite=Strict; Max-Age=2592000");
    let mut response = Json(json!({ "ok": true })).into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn logout() -> Response {
    let mut response = Json(json!({ "ok": true })).into_response();
    if let Ok(value) =
        HeaderValue::from_str(&format!("{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"))
    {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

fn bad(message: impl Into<String>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": message.into() })),
    )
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

fn valid_strategy_id(value: &str) -> bool {
    let id = value.trim();
    !id.is_empty()
        && id.len() <= 100
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

async fn config_post(
    State(st): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Response {
    let Some(ctx) = crate::router::context() else {
        return bad("router mode disabled").into_response();
    };
    let mut file = ctx.file_snapshot();
    if let Some(value) = body.get("lanIf").and_then(Value::as_str) {
        let name = value.trim();
        if name.is_empty()
            || name.len() > 15
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        {
            return bad("Некорректное имя LAN-интерфейса").into_response();
        }
        file.settings.lan_if = name.to_string();
    }
    if let Some(value) = body.get("lanIp").and_then(Value::as_str) {
        let ip = value.trim();
        if ip.parse::<Ipv4Addr>().is_err() {
            return bad("Некорректный LAN IP").into_response();
        }
        file.settings.lan_ip = ip.to_string();
    }
    if let Some(value) = body.get("localIp").and_then(Value::as_str) {
        let ip = value.trim();
        if !ip.is_empty() && ip.parse::<Ipv4Addr>().is_err() {
            return bad("Некорректный локальный IP").into_response();
        }
        file.settings.local_ip = ip.to_string();
    }
    if let Some(value) = body.get("dpiEnabled").and_then(Value::as_bool) {
        file.settings.dpi_enabled = value;
    }
    if let Some(value) = body.get("vpnEnabled").and_then(Value::as_bool) {
        file.settings.vpn_enabled = Some(value);
    }
    if let Some(value) = body.get("dpiStrategy").and_then(Value::as_str) {
        if !valid_strategy_id(value) {
            return bad("Некорректный id стратегии").into_response();
        }
        file.settings.dpi_strategy = value.trim().to_string();
    }
    let was_gateway = ctx.file_snapshot().settings.gateway_requested();
    if file.settings.gateway_requested() {
        if let Err(error) = st.update_settings(|settings| settings.xray_enabled = true) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("{error:#}") })),
            )
                .into_response();
        }
    } else if was_gateway {
        if let Err(error) = st.update_settings(|settings| settings.xray_enabled = false) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("{error:#}") })),
            )
                .into_response();
        }
        st.xr.stop();
    }
    if let Some(value) = body.get("directDomains") {
        let mut domains = Vec::new();
        match value {
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        for part in text.split('\n') {
                            let raw = part.trim().trim_start_matches("domain:").to_lowercase();
                            let d = raw.strip_prefix("*.").unwrap_or(&raw).to_string();
                            if !d.is_empty() && !d.starts_with('#') && !domains.contains(&d) {
                                domains.push(d);
                            }
                        }
                    }
                }
            }
            Value::String(text) => {
                for part in text.split(['\n', ',', ';', ' ']) {
                    let raw = part.trim().trim_start_matches("domain:").to_lowercase();
                    let d = raw.strip_prefix("*.").unwrap_or(&raw).to_string();
                    if !d.is_empty() && !d.starts_with('#') && !domains.contains(&d) {
                        domains.push(d);
                    }
                }
            }
            _ => return bad("directDomains должен быть списком").into_response(),
        }
        domains.truncate(500);
        let _ = value;
        if let Err(error) = st.mutate_domain_sets(|sets| {
            sets.direct = domains.clone();
        }) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("{error:#}") })),
            )
                .into_response();
        }
    }
    file.normalize();
    if let Err(error) = ctx.save_file(&file) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{error:#}") })),
        )
            .into_response();
    }
    crate::router::notify_apply();
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
    Json(crate::router::status_json(&st)).into_response()
}

async fn apply_post(State(st): State<Arc<AppState>>) -> Response {
    crate::router::apply_now(&st).await;
    Json(crate::router::status_json(&st)).into_response()
}

#[derive(serde::Deserialize)]
struct ConnectBody {
    slug: Option<String>,
}

async fn connect_post(
    State(st): State<Arc<AppState>>,
    Json(body): Json<ConnectBody>,
) -> Response {
    let Some(ctx) = crate::router::context() else {
        return bad("router mode disabled").into_response();
    };
    if let Some(slug) = body.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Err(error) = crate::vless::configs::activate(&st.store, &st.dir, slug) {
            return bad(format!("{error:#}")).into_response();
        }
    }
    if let Err(error) = st.update_settings(|settings| settings.xray_enabled = true) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{error:#}") })),
        )
            .into_response();
    }
    let mut file = ctx.file_snapshot();
    file.settings.vpn_enabled = Some(true);
    file.settings.model_v2 = true;
    file.normalize();
    if let Err(error) = ctx.save_file(&file) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{error:#}") })),
        )
            .into_response();
    }
    crate::router::notify_apply();
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    Json(crate::router::status_json(&st)).into_response()
}

async fn disconnect_post(State(st): State<Arc<AppState>>) -> Response {
    let Some(ctx) = crate::router::context() else {
        return bad("router mode disabled").into_response();
    };
    let mut file = ctx.file_snapshot();
    let was_active = file.settings.gateway_requested();
    file.settings.vpn_enabled = Some(false);
    file.settings.dpi_enabled = false;
    file.settings.model_v2 = true;
    if let Err(error) = ctx.save_file(&file) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{error:#}") })),
        )
            .into_response();
    }
    if was_active {
        let _ = st.update_settings(|settings| settings.xray_enabled = false);
        st.xr.stop();
    }
    crate::router::notify_apply();
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    Json(crate::router::status_json(&st)).into_response()
}

#[derive(serde::Deserialize)]
struct DpiOnlyBody {
    enabled: bool,
}

async fn dpi_only(
    State(st): State<Arc<AppState>>,
    Json(body): Json<DpiOnlyBody>,
) -> Response {
    let Some(ctx) = crate::router::context() else {
        return bad("router mode disabled").into_response();
    };
    let mut file = ctx.file_snapshot();
    let was_gateway = file.settings.gateway_requested();
    if body.enabled {
        file.settings.dpi_enabled = true;
    } else {
        file.settings.dpi_enabled = false;
    }
    file.settings.model_v2 = true;
    let gateway = file.settings.gateway_requested();
    if gateway {
        let _ = st.update_settings(|settings| settings.xray_enabled = true);
    } else if was_gateway {
        let _ = st.update_settings(|settings| settings.xray_enabled = false);
    }
    if let Err(error) = ctx.save_file(&file) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{error:#}") })),
        )
            .into_response();
    }
    crate::router::notify_apply();
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    Json(crate::router::status_json(&st)).into_response()
}

fn strategy_with_results(mut next: Strategy, previous: &Strategy) -> Strategy {
    next.latency_ms = previous.latency_ms;
    next.available = previous.available;
    next.last_error = previous.last_error.clone();
    next.checked_at = previous.checked_at;
    next
}

async fn strategies_refresh(State(st): State<Arc<AppState>>) -> Response {
    let Some(ctx) = crate::router::context() else {
        return bad("router mode disabled").into_response();
    };
    let fetched = match strategies::refresh_strategies().await {
        Ok(items) => items,
        Err(error) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("{error:#}") })),
            )
                .into_response()
        }
    };
    let mut file = ctx.file_snapshot();
    strategies::merge_fetched(&mut file, fetched, unix_now());
    if let Err(error) = ctx.save_file(&file) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{error:#}") })),
        )
            .into_response();
    }
    crate::router::notify_apply();
    Json(crate::router::status_json(&st)).into_response()
}

#[derive(serde::Deserialize)]
struct StrategySelectBody {
    id: String,
}

async fn strategies_select(
    State(st): State<Arc<AppState>>,
    Json(body): Json<StrategySelectBody>,
) -> Response {
    let Some(ctx) = crate::router::context() else {
        return bad("router mode disabled").into_response();
    };
    let id = body.id.trim();
    let mut file = ctx.file_snapshot();
    if !file.strategies.iter().any(|s| s.id == id)
        && id != "light"
        && id != "aggressive"
        && id != "medium"
    {
        return bad("Стратегия не найдена").into_response();
    }
    file.settings.dpi_strategy = id.to_string();
    if let Err(error) = ctx.save_file(&file) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{error:#}") })),
        )
            .into_response();
    }
    crate::router::notify_apply();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    Json(crate::router::status_json(&st)).into_response()
}

async fn strategies_auto(State(st): State<Arc<AppState>>) -> Response {
    let Some(ctx) = crate::router::context() else {
        return bad("router mode disabled").into_response();
    };
    let file = ctx.file_snapshot();
    let state_map = st.store.domain_states().unwrap_or_default();
    let mut target: Option<(String, Option<String>)> = None;
    for domain in crate::route_auto::tracked_domains(&st) {
        let state = state_map.get(&domain);
        if let Some(raw) = state.and_then(|s| s.probe_url.clone()) {
            target = Some((raw, state.and_then(|s| s.probe_expect.clone())));
            break;
        }
        if state.map(|s| s.direct_broken).unwrap_or(false) {
            target = Some((
                format!("https://{domain}/"),
                state.and_then(|s| s.probe_expect.clone()),
            ));
            break;
        }
    }
    if target.is_none() {
        if let Some(domain) = crate::route_auto::tracked_domains(&st).into_iter().next() {
            target = Some((format!("https://{domain}/"), None));
        }
    }
    let Some((target_url, expect)) = target else {
        return bad("Нет доменов для автоподбора DPI-стратегий").into_response();
    };
    let results = strategies::test_strategies(
        &ctx.data_dir,
        file.strategies.clone(),
        3,
        &target_url,
        expect.as_deref(),
    )
    .await;
    let mut file = ctx.file_snapshot();
    let mut best: Option<(String, u64)> = None;
    for result in &results {
        if let Some(strategy) = file.strategies.iter_mut().find(|s| s.id == result.id) {
            strategy.latency_ms = result.latency_ms;
            strategy.available = Some(result.latency_ms.is_some());
            strategy.last_error = result.error.clone();
            strategy.checked_at = unix_now();
        }
        if let Some(ms) = result.latency_ms {
            if best.as_ref().map(|(_, best_ms)| ms < *best_ms).unwrap_or(true) {
                best = Some((result.id.clone(), ms));
            }
        }
    }
    if let Some((id, _)) = &best {
        file.settings.dpi_strategy = id.clone();
    }
    file.normalize();
    if let Err(error) = ctx.save_file(&file) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{error:#}") })),
        )
            .into_response();
    }
    crate::router::notify_apply();
    let mut value = crate::router::status_json(&st);
    value["bestStrategy"] = json!(best.as_ref().map(|(id, _)| id));
    value["testedUrl"] = json!(target_url);
    Json(value).into_response()
}

async fn logs_get() -> Json<Value> {
    let Some(ctx) = crate::router::context() else {
        return Json(json!({ "lines": [] }));
    };
    let path = ctx.data_dir.join("manager.log");
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<String> = text
        .lines()
        .rev()
        .take(200)
        .map(str::to_string)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Json(json!({ "lines": lines }))
}

async fn legacy_removed() -> Response {
    (
        StatusCode::NOT_FOUND,
        "Маршрут удалён. Публичная страница Telegram: /share-tg\n",
    )
        .into_response()
}

async fn share_tg_page(State(st): State<Arc<AppState>>) -> Html<String> {
    Html(crate::router::lan_page::telegram_page_html(&st))
}
