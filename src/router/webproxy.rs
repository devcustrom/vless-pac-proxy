use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub const WEB_PROXY_PORT: u16 = 8791;
const TG_WEB_IP: Ipv4Addr = Ipv4Addr::new(149, 154, 167, 220);

#[derive(Clone)]
struct ProxyState {
    user: String,
    password: String,
}

pub async fn run(listener: TcpListener, user: String, password: String) {
    let state = Arc::new(ProxyState { user, password });
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let state = state.clone();
                tokio::spawn(async move {
                    if let Err(error) = handle_client(stream, state).await {
                        crate::logging::log(format!("web-proxy: {error:#}"));
                    }
                });
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

async fn handle_client(mut client: TcpStream, state: Arc<ProxyState>) -> Result<()> {
    let mut buf = Vec::with_capacity(8192);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 64 * 1024 {
            bail!("слишком большой заголовок запроса");
        }
        let read = client.read(&mut tmp).await?;
        if read == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..read]);
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let extra = buf[header_end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut request_parts = request_line.split_whitespace();
    let method = request_parts.next().unwrap_or_default();
    let target = request_parts.next().unwrap_or_default();
    let version = request_parts.next().unwrap_or("HTTP/1.1");
    if method.is_empty() || target.is_empty() || !version.starts_with("HTTP/1.") {
        send_error(&mut client, "400 Bad Request", "bad request").await;
        return Ok(());
    }
    let header_lines: Vec<&str> = lines.collect();
    let mut authorization = None;
    for line in &header_lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("proxy-authorization") {
                authorization = Some(value.trim().to_string());
            }
        }
    }
    if !authorized(authorization.as_deref(), &state) {
        let response = "HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"Wireproxy Router\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = client.write_all(response.as_bytes()).await;
        return Ok(());
    }
    if method.eq_ignore_ascii_case("CONNECT") {
        return handle_connect(client, target, extra).await;
    }
    handle_http(client, method, target, version, &header_lines, extra).await
}

fn authorized(header: Option<&str>, state: &ProxyState) -> bool {
    let Some(header) = header else {
        return false;
    };
    let Some(encoded) = header
        .strip_prefix("Basic ")
        .or_else(|| header.strip_prefix("basic "))
    else {
        return false;
    };
    let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(encoded.trim()) else {
        return false;
    };
    let Ok(text) = String::from_utf8(decoded) else {
        return false;
    };
    text == format!("{}:{}", state.user, state.password)
}

async fn handle_connect(mut client: TcpStream, target: &str, extra: Vec<u8>) -> Result<()> {
    let Ok((host, port)) = parse_authority(target, None) else {
        send_error(&mut client, "400 Bad Request", "bad CONNECT target").await;
        return Ok(());
    };
    let upstream = match connect_target(&host, port).await {
        Ok(stream) => stream,
        Err(error) => {
            send_error(&mut client, "502 Bad Gateway", &format!("connect failed: {error}")).await;
            return Ok(());
        }
    };
    let mut upstream = upstream;
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    if !extra.is_empty() {
        upstream.write_all(&extra).await?;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

async fn handle_http(
    mut client: TcpStream,
    method: &str,
    target: &str,
    version: &str,
    header_lines: &[&str],
    extra: Vec<u8>,
) -> Result<()> {
    let Ok(url) = url::Url::parse(target) else {
        send_error(&mut client, "400 Bad Request", "bad absolute URL").await;
        return Ok(());
    };
    if url.scheme() != "http"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
    {
        send_error(&mut client, "400 Bad Request", "only http proxy URLs allowed").await;
        return Ok(());
    }
    let host = url.host_str().unwrap_or_default().to_string();
    let port = url.port().unwrap_or(80);
    let mut upstream = match connect_target(&host, port).await {
        Ok(stream) => stream,
        Err(error) => {
            send_error(&mut client, "502 Bad Gateway", &format!("connect failed: {error}")).await;
            return Ok(());
        }
    };
    let mut origin_path = url.path().to_string();
    if let Some(query) = url.query() {
        origin_path.push('?');
        origin_path.push_str(query);
    }
    let mut request = format!("{method} {origin_path} {version}\r\n");
    let mut has_host = false;
    for line in header_lines {
        let Some((name, _)) = line.split_once(':') else {
            continue;
        };
        let lower = name.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "proxy-authorization" | "proxy-connection" | "connection"
        ) {
            continue;
        }
        if lower == "host" {
            has_host = true;
        }
        request.push_str(line);
        request.push_str("\r\n");
    }
    if !has_host {
        let default_port = port == 80;
        if default_port {
            request.push_str(&format!("Host: {host}\r\n"));
        } else {
            request.push_str(&format!("Host: {host}:{port}\r\n"));
        }
    }
    request.push_str("\r\n");
    upstream.write_all(request.as_bytes()).await?;
    if !extra.is_empty() {
        upstream.write_all(&extra).await?;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

async fn send_error(client: &mut TcpStream, status: &str, message: &str) {
    let body = format!("{message}\n");
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = client.write_all(response.as_bytes()).await;
}

fn parse_authority(target: &str, default_port: Option<u16>) -> Result<(String, u16)> {
    let target = target.trim();
    if target.is_empty() {
        bail!("пустой адрес");
    }
    let (host, port_text) = if let Some(rest) = target.strip_prefix('[') {
        let end = rest.find(']').context("нет ]")?;
        let host = &rest[..end];
        let tail = &rest[end + 1..];
        let port = tail.strip_prefix(':');
        (host, port)
    } else if let Some((host, port)) = target.rsplit_once(':') {
        (host, Some(port))
    } else {
        (target, None)
    };
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host.len() > 253
        || host
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '/' || ch == '@')
    {
        bail!("некорректный хост");
    }
    let port = match port_text {
        Some(text) => text.trim().parse::<u16>().context("некорректный порт")?,
        None => default_port.context("не указан порт")?,
    };
    if port == 0 {
        bail!("порт 0 запрещён");
    }
    Ok((host, port))
}

async fn connect_target(host: &str, port: u16) -> Result<TcpStream> {
    let addrs = resolve_allowed(host, port).await?;
    let mut last_error = None;
    for addr in addrs {
        match tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) => last_error = Some(error.to_string()),
            Err(_) => last_error = Some("timeout".into()),
        }
    }
    bail!("{}", last_error.unwrap_or_else(|| "нет адресов".into()))
}

async fn resolve_allowed(host: &str, port: u16) -> Result<Vec<SocketAddr>> {
    let lower = host.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".internal")
    {
        bail!("локальные имена запрещены");
    }
    if lower == "web.telegram.org" || lower.ends_with(".web.telegram.org") {
        return Ok(vec![SocketAddr::new(IpAddr::V4(TG_WEB_IP), port)]);
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        if !public_ip(ip) {
            bail!("приватные и служебные адреса запрещены");
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let addrs = tokio::net::lookup_host((host, port))
        .await
        .with_context(|| format!("не удалось разрешить {host}"))?;
    let mut allowed = Vec::new();
    for addr in addrs {
        if public_ip(addr.ip()) {
            allowed.push(addr);
        }
    }
    if allowed.is_empty() {
        bail!("хост {host} не имеет публичных адресов");
    }
    Ok(allowed)
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_documentation()
                || octets[0] == 0
                || octets[0] >= 240
                || (octets[0] == 100 && (64..=127).contains(&octets[1]))
                || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
                || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)))
        }
        IpAddr::V6(v6) => {
            let segments = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (segments[0] & 0xfe00) == 0xfc00
                || (segments[0] & 0xffc0) == 0xfe80
                || (segments[0] == 0x2001 && segments[1] == 0x0db8)
                || v6
                    .to_ipv4_mapped()
                    .map(|mapped| !public_ip(IpAddr::V4(mapped)))
                    .unwrap_or(false))
        }
    }
}
