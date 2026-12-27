//! Контентная проба URL: единая для direct/VPN/DPI проверок.
//! Проверяет не только HTTP-код, но и реальное содержимое (частичная
//! блокировка/заглушка), строго валидирует URL перед запросом (SSRF).
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use url::Url;

use crate::net::dns_guard;

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone)]
pub struct FetchOutcome {
    pub code: String,
    pub ms: u64,
    pub ok: bool,
    pub error: Option<String>,
}

pub fn parse_probe_url(raw: Option<&str>, domain: &str) -> Result<Url> {
    let value = raw.map(str::trim).filter(|v| !v.is_empty());
    let text = match value {
        Some(url) => url.to_string(),
        None => format!("https://{domain}/"),
    };
    let url = Url::parse(&text).with_context(|| format!("некорректный URL пробы: {text}"))?;
    match url.scheme() {
        "http" | "https" => {}
        other => bail!("протокол пробы запрещён: {other}"),
    }
    if url.host_str().map(|h| h.trim().is_empty()).unwrap_or(true) {
        bail!("в URL пробы нет хоста");
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("учётные данные в URL пробы запрещены");
    }
    Ok(url)
}

/// Проверка хоста до запроса: только http/https, без localhost/loopback/
/// private/reserved адресов (включая все DNS-ответы).
pub async fn validate_probe_url(url: &Url) -> Result<()> {
    match url.scheme() {
        "http" | "https" => {}
        other => bail!("протокол пробы запрещён: {other}"),
    }
    let host = url.host_str().context("в URL пробы нет хоста")?;
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if dns_guard::is_forbidden_ip(ip) {
            bail!("запрещённый адрес в URL пробы");
        }
        return Ok(());
    }
    dns_guard::check_host(host).await
}

fn html_looks_blocked(body: &str, content_type: &str) -> bool {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return true;
    }
    if !content_type.to_ascii_lowercase().contains("html") {
        return false;
    }
    if trimmed.len() >= 2048 {
        return false;
    }
    let lower = trimmed.to_lowercase();
    const MARKERS: &[&str] = &[
        "access denied",
        "blocked by",
        "captive portal",
        "door access",
        "заблокирован",
        "доступ ограничен",
        "роскомнадзор",
    ];
    MARKERS.iter().any(|marker| lower.contains(marker))
}

/// Проверяет, что ответ похож на реальный контент, а не на заглушку/ошибку.
pub fn response_usable(
    status: u16,
    body: &str,
    content_type: &str,
    expect: Option<&str>,
) -> bool {
    if status == 0 || status >= 500 {
        return false;
    }
    if let Some(expected) = expect.map(str::trim).filter(|v| !v.is_empty()) {
        return body
            .to_lowercase()
            .contains(&expected.to_lowercase());
    }
    if status >= 400 {
        // Любой 4xx (включая 403/451) означает, что сервер доступен и
        // ответил по прямому пути. Блокировкой считаем только явную
        // HTML-заглушку с маркерами; анти-бот 403 не должен отправлять
        // сайт в DPI/VPN-обход.
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return true;
        }
        return !html_looks_blocked(body, content_type);
    }
    if body.trim().is_empty() {
        return false;
    }
    !html_looks_blocked(body, content_type)
}

pub async fn fetch_probe(
    url: &Url,
    expect: Option<&str>,
    proxy: Option<&str>,
) -> FetchOutcome {
    let mut builder = reqwest::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .user_agent("Mozilla/5.0 (Wireproxy probe)")
        .pool_max_idle_per_host(0)
        .redirect(reqwest::redirect::Policy::limited(5));
    match proxy {
        Some(address) => match reqwest::Proxy::all(address) {
            Ok(proxy) => builder = builder.proxy(proxy),
            Err(error) => {
                return FetchOutcome {
                    code: "000".into(),
                    ms: 0,
                    ok: false,
                    error: Some(format!("прокси пробы: {error}")),
                }
            }
        },
        None => builder = builder.no_proxy(),
    }
    let client = match builder.build() {
        Ok(client) => client,
        Err(error) => {
            return FetchOutcome {
                code: "000".into(),
                ms: 0,
                ok: false,
                error: Some(format!("клиент пробы: {error}")),
            }
        }
    };
    let started = Instant::now();
    match client.get(url.clone()).send().await {
        Ok(response) => {
            let status = response.status().as_u16();
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let bytes = response.bytes().await.unwrap_or_default();
            let body = String::from_utf8_lossy(&bytes[..bytes.len().min(512 * 1024)]).to_string();
            let ms = started.elapsed().as_millis() as u64;
            let ok = response_usable(status, &body, &content_type, expect);
            FetchOutcome {
                code: status.to_string(),
                ms,
                ok,
                error: if ok {
                    None
                } else {
                    Some(format!("контент не прошёл проверку (HTTP {status})"))
                },
            }
        }
        Err(error) => {
            // Redirect loop/limit usually means server is reachable but requires
            // browser cookies/JS (anti-bot). Treat as reachable, not as DPI block.
            let redirect_loop = error.is_redirect();
            FetchOutcome {
                code: if redirect_loop { "3xx".into() } else { "000".into() },
                ms: started.elapsed().as_millis() as u64,
                ok: redirect_loop,
                error: if redirect_loop {
                    Some(format!("redirect loop (server reachable): {error}"))
                } else {
                    Some(format!("probe error: {error}"))
                },
            }
        },
    }
}
