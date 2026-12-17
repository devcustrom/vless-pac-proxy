//! LAN HTTP-роутер локальных доменов (порт 8788, redirect с `.254:80`):
//! `tg.lan` (или любой домен, указывающий на 8788) отдаёт страницу Telegram
//! с QR, остальные записи из локальных доменов проксируются на свои порты.
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::state::AppState;

use super::runtime::TG_PAGE_PORT;

const HEAD_LIMIT: usize = 65536;

pub(crate) fn telegram_page_data(st: &Arc<AppState>) -> serde_json::Value {
    use serde_json::json;
    let Some(ctx) = crate::router::context() else {
        return json!({ "running": false, "enabled": false, "error": "router mode disabled" });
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
    let domains = st
        .local_domains
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    let telegram_domain = domains
        .iter()
        .find(|item| item.port == TG_PAGE_PORT)
        .map(|item| item.domain.clone());
    let domain_label = telegram_domain
        .clone()
        .unwrap_or_else(|| file.settings.effective_local_ip());
    let link = crate::telegram::link::build_link(
        file.settings.lan_ip.trim(),
        port,
        &settings.telegram_secret,
        &settings.telegram_fake_tls,
    )
    .unwrap_or_else(|_| {
        format!(
            "tg://proxy?server={}&port={port}&secret=dd{}",
            file.settings.lan_ip.trim(),
            settings.telegram_secret.trim()
        )
    });
    let universal = if let Some(rest) = link.strip_prefix("tg://proxy?") {
        format!("https://t.me/proxy?{rest}")
    } else {
        link.clone()
    };
    let qr_svg = qr_svg(&universal);
    let domain_url = telegram_domain
        .as_ref()
        .map(|domain| format!("http://{domain}"));
    json!({
        "running": running,
        "enabled": settings.telegram_enabled,
        "host": file.settings.lan_ip.trim(),
        "port": port,
        "domain": telegram_domain,
        "domainLabel": domain_label,
        "domainUrl": domain_url,
        "ipUrl": format!("http://{}", file.settings.effective_local_ip()),
        "link": link,
        "universalLink": universal,
        "qrSvg": qr_svg,
    })
}

pub fn telegram_page_html(st: &Arc<AppState>) -> String {
    let data = telegram_page_data(st);
    let running = data["running"].as_bool().unwrap_or(false);
    let domain = html_escape(data["domainLabel"].as_str().unwrap_or(""));
    let lan_ip = html_escape(data["host"].as_str().unwrap_or(""));
    if !running {
        return format!(
            r#"<!doctype html>
<html lang="ru"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Telegram-прокси · {domain}</title>
<style>body{{font-family:system-ui,sans-serif;background:#0f1115;color:#e8eaed;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;padding:24px;box-sizing:border-box}}main{{max-width:460px;background:#171a21;border:1px solid #2b303a;border-radius:20px;padding:28px;text-align:center}}p{{color:#9aa4b2;line-height:1.5}}</style></head>
<body><main><h1>Telegram-прокси выключен</h1><p>Откройте панель Wireproxy Router на {lan_ip} и включите Telegram-прокси.</p></main></body></html>"#
        );
    }
    let escaped_link = html_escape(data["link"].as_str().unwrap_or(""));
    let escaped_universal = html_escape(data["universalLink"].as_str().unwrap_or(""));
    let port = data["port"].as_u64().unwrap_or(0);
    let qr = data["qrSvg"]
        .as_str()
        .map(|svg| format!(r#"<div class="qr">{svg}</div>"#))
        .unwrap_or_default();
    format!(
        r#"<!doctype html>
<html lang="ru"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Telegram-прокси · {domain}</title>
<style>body{{font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:#0f1115;color:#e8eaed;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;padding:24px;box-sizing:border-box}}main{{max-width:480px;width:100%;background:#171a21;border:1px solid #2b303a;border-radius:20px;padding:28px;text-align:center}}h1{{font-size:22px;margin:0 0 8px}}p{{color:#9aa4b2;line-height:1.5;margin:8px 0 16px}}.qr{{background:#fff;border-radius:18px;padding:12px;display:inline-flex;margin:2px auto 14px;box-shadow:0 8px 24px rgba(0,0,0,.35)}}.qr svg{{display:block;width:220px;height:220px}}a.btn{{display:block;background:#2ea6ff;color:#001018;text-decoration:none;font-weight:700;padding:16px 20px;border-radius:14px;font-size:18px}}code{{display:block;word-break:break-all;background:#0f1115;border-radius:12px;padding:12px;color:#c7d1df;font-size:12px;margin-top:16px}}.hint{{font-size:13px;color:#7c8796;margin-top:14px}}</style></head>
<body><main>
<h1>Telegram-прокси на NanoPi</h1>
<p>Отсканируйте QR-код камерой телефона или в Telegram — прокси добавится автоматически. Устройство должно быть в этой же локальной сети.</p>
{qr}
<a class="btn" id="add" href="{escaped_link}">Добавить прокси в Telegram</a>
<p class="hint">На компьютере нажмите кнопку, на телефоне — отсканируйте QR. Ссылка также скопирована ниже.</p>
<code id="link">{escaped_universal}</code>
<p class="hint">Сервер: {lan_ip} · порт: {port} · домен: {domain}</p>
</main></body></html>"#
    )
}

fn qr_svg(data: &str) -> Option<String> {
    let code = qrcode::QrCode::with_error_correction_level(data.as_bytes(), qrcode::EcLevel::M).ok()?;
    let image = code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(240, 240)
        .dark_color(qrcode::render::svg::Color("#111827"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .quiet_zone(true)
        .build();
    // Убираем XML-декларацию: SVG встраивается прямо в HTML.
    Some(
        image
            .split_once("<svg")
            .map(|(_, rest)| format!("<svg{rest}"))
            .unwrap_or(image),
    )
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub async fn serve(state: Arc<AppState>, listener: TcpListener) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let st = state.clone();
                tokio::spawn(async move {
                    handle_client(stream, st).await;
                });
            }
            Err(error) => {
                crate::wlog!("router: LAN-страница accept — {error}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

async fn handle_client(mut stream: TcpStream, st: Arc<AppState>) {
    let Ok((head, rest)) = read_head(&mut stream).await else {
        return;
    };
    let text = String::from_utf8_lossy(&head);
    let mut lines = text.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let version = parts.next().unwrap_or("HTTP/1.1");
    let mut host = String::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("host") {
                host = value.trim().to_string();
                break;
            }
        }
    }
    let host = normalize_host(&host);
    let domains = st
        .local_domains
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    if let Some(entry) = domains
        .iter()
        .find(|item| item.domain.eq_ignore_ascii_case(&host))
    {
        if entry.port != TG_PAGE_PORT {
            proxy_http(&mut stream, &method, &target, version, &head, &rest, &host, entry.port).await;
            return;
        }
    }
    // tg.lan, IP-адрес роутера или неизвестный Host — страница Telegram с QR.
    if method != "GET" && method != "HEAD" {
        let _ = stream
            .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return;
    }
    let body = telegram_page_html(&st);
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    if method != "HEAD" {
        let _ = stream.write_all(body.as_bytes()).await;
    }
    let _ = stream.shutdown().await;
}

async fn proxy_http(
    stream: &mut TcpStream,
    method: &str,
    target: &str,
    version: &str,
    head: &[u8],
    rest: &[u8],
    host: &str,
    port: u16,
) {
    let upstream = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        TcpStream::connect(("127.0.0.1", port)),
    )
    .await;
    let mut upstream = match upstream {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => {
            let body = format!("upstream localhost:{port} unavailable");
            let response = format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
            crate::wlog!("router: local {host}{method} -> :{port} failed: {error}");
            return;
        }
        Err(_) => {
            let body = format!("upstream localhost:{port} timeout");
            let response = format!(
                "HTTP/1.1 502 Bad Gateway
Content-Type: text/plain; charset=utf-8
Content-Length: {}
Connection: close

{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
            return;
        }
    };
    crate::wlog!("router: local {host}{method} -> :{port}");
    if upstream.write_all(head).await.is_err() {
        return;
    }
    if !rest.is_empty() && upstream.write_all(rest).await.is_err() {
        return;
    }
    let _ = tokio::io::copy_bidirectional(stream, &mut upstream).await;
    let _ = version;
}

fn normalize_host(raw: &str) -> String {
    let value = raw.trim();
    let host = if let Some(rest) = value.strip_prefix('[') {
        rest.split_once(']')
            .map(|(inside, _)| inside)
            .unwrap_or(value)
    } else if let Some((left, _port)) = value.rsplit_once(':') {
        // IPv4:port или host:port; IPv6 без скобок не ожидаем в Host.
        if left.contains('.') || !left.is_empty() {
            left
        } else {
            value
        }
    } else {
        value
    };
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

async fn read_head<S>(stream: &mut S) -> anyhow::Result<(Vec<u8>, Vec<u8>)>
where
    S: tokio::io::AsyncRead + Unpin,
{
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            let end = pos + 4;
            return Ok((buf[..end].to_vec(), buf[end..].to_vec()));
        }
        if buf.len() > HEAD_LIMIT {
            anyhow::bail!("header too large");
        }
        let n = tokio::time::timeout(std::time::Duration::from_secs(15), stream.read(&mut chunk))
            .await??;
        if n == 0 {
            anyhow::bail!("connection closed");
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}
