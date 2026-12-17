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

use crate::router::state::{random_hex, unix_now, Strategy};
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
        .route("/api/router/telegram-page", get(telegram_page_get))
        .with_state(state)
}

pub fn tg_page_router(state: Arc<AppState>) -> Router {
    Router::new()
        .fallback(tg_page)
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
    if let Some(value) = body.get("localDomain").and_then(Value::as_str) {
        let domain = value.trim().to_lowercase();
        if !valid_domain_name(&domain) {
            return bad("Некорректный локальный домен").into_response();
        }
        if let Err(error) = crate::router::replace_telegram_domain_in_store(&st, &domain) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("{error:#}") })),
            )
                .into_response();
        }
        file.settings.local_domain = domain;
    }
    if let Some(value) = body.get("youtubeDpi").and_then(Value::as_bool) {
        file.settings.youtube_dpi = value;
    }
    if let Some(value) = body.get("dpiEnabled").and_then(Value::as_bool) {
        file.settings.dpi_enabled = value;
    }
    if let Some(value) = body.get("dpiStrategy").and_then(Value::as_str) {
        if !valid_strategy_id(value) {
            return bad("Некорректный id стратегии").into_response();
        }
        file.settings.dpi_strategy = value.trim().to_string();
    }
    if let Some(value) = body.get("webProxyUser").and_then(Value::as_str) {
        let user = value.trim();
        if user.is_empty()
            || user.len() > 64
            || user.chars().any(|c| c.is_whitespace() || c == ':')
        {
            return bad("Некорректный логин web-proxy").into_response();
        }
        file.settings.web_proxy_user = user.to_string();
    }
    let previous_mode = ctx.file_snapshot().settings.mode;
    if let Some(value) = body.get("mode").and_then(Value::as_str) {
        if !matches!(value, "off" | "vpn" | "dpi") {
            return bad("mode должен быть off|vpn|dpi").into_response();
        }
        if value != "off" {
            if let Err(error) = st.update_settings(|settings| settings.xray_enabled = true) {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": format!("{error:#}") })),
                )
                    .into_response();
            }
        } else if previous_mode != "off" {
            if let Err(error) = st.update_settings(|settings| settings.xray_enabled = false) {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": format!("{error:#}") })),
                )
                    .into_response();
            }
            st.xr.stop();
        }
        file.settings.mode = value.to_string();
    }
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
    file.settings.mode = "vpn".into();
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
    let was_active = file.settings.mode != "off";
    file.settings.mode = "off".into();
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
    let previous = file.settings.mode.clone();
    if body.enabled {
        let _ = st.update_settings(|settings| settings.xray_enabled = true);
    } else if previous == "dpi" {
        let _ = st.update_settings(|settings| settings.xray_enabled = false);
        st.xr.stop();
    }
    file.settings.mode = if body.enabled { "dpi".into() } else { "off".into() };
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
    let old = file.strategies.clone();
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
    file.strategies = merged;
    file.strategies_updated_at = unix_now();
    file.normalize();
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
    let results = strategies::test_strategies(&ctx.data_dir, file.strategies.clone(), 3).await;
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
    Json(value).into_response()
}

async fn telegram_page_get(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(crate::router::lan_page::telegram_page_data(&st))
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

async fn tg_page(State(st): State<Arc<AppState>>) -> Html<String> {
    let Some(ctx) = crate::router::context() else {
        return Html("router mode disabled".into());
    };
    let file = ctx.file_snapshot();
    let settings = st.settings_snapshot();
    let status = ctx.status_snapshot();
    let port = if status.tgws_port > 0 {
        status.tgws_port
    } else {
        settings.telegram_port
    };
    let running = status.tgws_running && settings.telegram_enabled;
    let link = crate::telegram::link::build_link(
        file.settings.lan_ip.trim(),
        port,
        &settings.telegram_secret,
        &settings.telegram_fake_tls,
    )
    .unwrap_or_else(|_| format!(
        "tg://proxy?server={}&port={port}&secret=dd{}",
        file.settings.lan_ip.trim(),
        settings.telegram_secret.trim()
    ));
    let domain = html_escape(&file.settings.local_domain);
    let lan_ip = html_escape(&file.settings.lan_ip);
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

pub fn ensure_no_secret_logs(_value: &str) {
    let _ = random_hex(1);
}
