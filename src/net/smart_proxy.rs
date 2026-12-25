//! Умный HTTP-прокси 127.0.0.1:8081: маршрутизация по доменам между
//! WireGuard (wireproxy), VLESS/SS (xray) и прямым соединением.
//! Паритет с legacy manager.js: CONNECT-цепочка в upstream, plain-HTTP
//! absolute-URI форвардинг, фильтр hop-by-hop заголовков, журнал direct-сайтов.
use std::net::IpAddr;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use crate::net::dns_guard;
use crate::route_plan::{resolve_route, route_override_for, state_for, MethodAvailability, RouteMethod, RouteOverride};
use crate::routing::{AutoChannel, Channel, Routing};
use crate::state::AppState;
use crate::vless::{WIREPROXY_HTTP_PORT, XRAY_HTTP_PORT};
use crate::wlog;

const HEAD_LIMIT: usize = 65536;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DIRECT_PROBE_TTL: Duration = Duration::from_secs(300);

fn probe_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(0)
            .no_proxy()
            .user_agent("wireproxy-control/direct-probe")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// Проверяет, доступен ли домен напрямую. Вызывается только когда запущен
/// Zapret: его обход применяется к этому же системному трафику.
async fn direct_probe_ok(state: &AppState, host: &str, port: u16) -> bool {
    let key = format!("{host}:{port}");
    if let Ok(cache) = state.direct_probe.lock() {
        if let Some((ok, at)) = cache.get(&key) {
            if at.elapsed() < DIRECT_PROBE_TTL {
                return *ok;
            }
        }
    }
    if port != 80 && port != 443 {
        return false;
    }
    if dns_guard::check_host(host).await.is_err() {
        return false;
    }
    let scheme = if port == 443 { "https" } else { "http" };
    let url = format!("{scheme}://{host}/");
    let ok = match probe_client().head(&url).send().await {
        Ok(response) => response.status().as_u16() < 500,
        Err(_) => false,
    };
    if let Ok(mut cache) = state.direct_probe.lock() {
        cache.insert(key, (ok, Instant::now()));
    }
    wlog!(
        "direct-first {host}:{port} -> {}",
        if ok { "direct" } else { "vpn" }
    );
    ok
}

/// Автоматический direct для доменов вне списков, которые резолвятся в
/// частные адреса OpenVPN/LAN. Включается только настройкой пользователя.
async fn auto_private_direct(state: &AppState, host: &str) -> bool {
    if !state.settings_snapshot().auto_direct_private {
        return false;
    }
    dns_guard::resolve_direct(host)
        .await
        .map(|addrs| addrs.iter().any(|ip| dns_guard::is_local_private_ip(*ip)))
        .unwrap_or(false)
}


fn dpi_fail_map() -> &'static std::sync::Mutex<std::collections::HashMap<String, (u8, i64)>> {
    static MAP: OnceLock<std::sync::Mutex<std::collections::HashMap<String, (u8, i64)>>> = OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn note_dpi_connect_failure(state: &Arc<AppState>, host: &str, err: &str) {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return;
    }
    let now = chrono::Utc::now().timestamp();
    let mut map = dpi_fail_map().lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(host.clone()).or_insert((0, now));
    if now.saturating_sub(entry.1) > 120 {
        *entry = (0, now);
    }
    entry.0 = entry.0.saturating_add(1);
    let count = entry.0;
    drop(map);
    if count >= 2 {
        crate::route_auto::mark_dpi_degraded(state, &host, &format!("dpi connect failed: {err}"));
        if let Ok(mut map) = dpi_fail_map().lock() {
            map.remove(&host);
        }
    }
}

fn clear_dpi_connect_failure(host: &str) {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return;
    }
    if let Ok(mut map) = dpi_fail_map().lock() {
        map.remove(&host);
    }
}

fn is_local_domain(state: &AppState, host: &str) -> bool {
    let enabled = state
        .settings
        .lock()
        .map(|settings| settings.local_domains_enabled)
        .unwrap_or(false);
    if !enabled {
        return false;
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    state
        .local_domains
        .lock()
        .map(|list| {
            list.iter()
                .any(|item| item.domain.eq_ignore_ascii_case(&host))
        })
        .unwrap_or(false)
}

async fn connect_local(port: u16) -> Result<TcpStream> {
    tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(("127.0.0.1", port)))
        .await
        .context("локальный прокси не ответил")?
        .with_context(|| format!("локальный прокси 127.0.0.1:{port} недоступен"))
}

#[derive(Debug, Clone, Copy)]
enum RouteTarget {
    Direct,
    Channel(Channel),
    Dpi(u16),
}

impl RouteTarget {
    fn is_direct(self) -> bool {
        matches!(self, Self::Direct)
    }

    fn is_proxy(self) -> bool {
        !self.is_direct()
    }
}

async fn effective_route(
    state: &AppState,
    routing: &Routing,
    host: &str,
    port: u16,
) -> RouteTarget {
    // Домены локального плагина всегда идут в локальный HTTP/HTTPS-прокси,
    // даже если системный прокси включён.
    if is_local_domain(state, host) {
        return RouteTarget::Direct;
    }
    if routing.is_direct_override(host) {
        return RouteTarget::Direct;
    }
    let settings = state.settings_snapshot();
    let sets = state.domain_sets_snapshot();
    let states = state.store.domain_states().unwrap_or_default();
    let has_state = state_for(host, &states).is_some();
    let override_mode = route_override_for(host, &sets);
    let dpi_port = if settings.dpi_enabled {
        crate::dpi_engine::active_port()
    } else {
        None
    };
    let vpn_healthy = routing.vless_healthy || routing.wg_healthy;

    // Закреплённый профиль важнее авто-выбора: идёт через Xray. Если
    // VPN-канал недоступен, пробуем DPI/напрямую, чтобы прокси не рвал
    // соединение "upstream не отвечает".
    if routing.pin_for(host).is_some() {
        if routing.vless_healthy {
            return RouteTarget::Channel(Channel::Vless);
        }
        if routing.wg_healthy {
            return RouteTarget::Channel(Channel::Wireguard);
        }
        if let Some(proxy_port) = dpi_port {
            return RouteTarget::Dpi(proxy_port);
        }
        return RouteTarget::Direct;
    }
    if has_state || !matches!(override_mode, RouteOverride::Auto) {
        let resolved = resolve_route(
            host,
            &sets,
            &states,
            MethodAvailability {
                vpn: vpn_healthy,
                dpi: dpi_port.is_some(),
            },
        );
        return match resolved.method {
            RouteMethod::Direct => RouteTarget::Direct,
            RouteMethod::Dpi => {
                if let Some(proxy_port) = dpi_port {
                    RouteTarget::Dpi(proxy_port)
                } else if vpn_healthy {
                    RouteTarget::Channel(routing.available(routing.vpn_default))
                } else {
                    RouteTarget::Direct
                }
            }
            RouteMethod::Vpn => {
                if vpn_healthy {
                    RouteTarget::Channel(routing.available(routing.vpn_default))
                } else if let Some(proxy_port) = dpi_port {
                    RouteTarget::Dpi(proxy_port)
                } else {
                    RouteTarget::Direct
                }
            }
        };
    }
    // Автопроверка уже сравнила скорость путей — её решение не переопределяем.
    if let Some(choice) = routing.auto_for(host) {
        return match choice.channel {
            AutoChannel::Direct => RouteTarget::Direct,
            AutoChannel::Wireguard => {
                if vpn_healthy {
                    RouteTarget::Channel(routing.available(Channel::Wireguard))
                } else if let Some(proxy_port) = dpi_port {
                    RouteTarget::Dpi(proxy_port)
                } else {
                    RouteTarget::Direct
                }
            }
            AutoChannel::Vless => {
                if vpn_healthy {
                    RouteTarget::Channel(routing.available(Channel::Vless))
                } else if let Some(proxy_port) = dpi_port {
                    RouteTarget::Dpi(proxy_port)
                } else {
                    RouteTarget::Direct
                }
            }
        };
    }
    let Some(route) = routing.route_for(host) else {
        return RouteTarget::Direct;
    };
    if !vpn_healthy {
        return if let Some(proxy_port) = dpi_port {
            RouteTarget::Dpi(proxy_port)
        } else {
            RouteTarget::Direct
        };
    }
    if !settings.direct_first {
        return RouteTarget::Channel(route);
    }
    if direct_probe_ok(state, host, port).await {
        RouteTarget::Direct
    } else {
        RouteTarget::Channel(route)
    }
}

pub async fn serve(state: Arc<AppState>) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", crate::api::smart_proxy_port())).await?;
    state
        .smart_proxy_ready
        .store(true, std::sync::atomic::Ordering::SeqCst);
    struct ReadyGuard<'a>(&'a std::sync::atomic::AtomicBool);
    impl Drop for ReadyGuard<'_> {
        fn drop(&mut self) {
            self.0.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let _ready = ReadyGuard(&state.smart_proxy_ready);
    wlog!(
        "умный прокси: 127.0.0.1:{} (режим {})",
        crate::api::smart_proxy_port(),
        crate::lists::MODE
    );
    loop {
        match listener.accept().await {
            Ok((sock, _)) => {
                let st = state.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle(sock, st).await {
                        wlog!("прокси: {e}");
                    }
                });
            }
            Err(e) => {
                // Не оставляем системный прокси включённым без слушателя:
                // временная ошибка accept не должна убивать сервис.
                wlog!("умный прокси: accept — {e}");
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    }
}

async fn handle(mut client: TcpStream, state: Arc<AppState>) -> Result<()> {
    let (head, rest) = read_head(&mut client).await.context("чтение заголовка")?;
    let text = String::from_utf8_lossy(&head).to_string();
    let mut lines = text.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();

    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        return tunnel(client, state, &target, rest).await;
    }
    if target.to_ascii_lowercase().starts_with("http://") {
        return forward_http(client, state, &method, &target, &headers, rest).await;
    }
    client
        .write_all(
            b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await?;
    Ok(())
}

async fn tunnel(
    mut client: TcpStream,
    state: Arc<AppState>,
    target: &str,
    rest: Vec<u8>,
) -> Result<()> {
    let (host, port) = parse_hostport(target, 443)?;

    let routing = state.routing_snapshot();
    let local = is_local_domain(&state, &host);
    let route = effective_route(&state, &routing, &host, port).await;
    let explicit_direct = routing.is_direct_override(&host);
    let auto_direct =
        route.is_direct() && !explicit_direct && !local && auto_private_direct(&state, &host).await;
    let allow_private = explicit_direct || auto_direct || local;
    if !local {
        if route.is_proxy() || !allow_private {
            reject_forbidden(&host)?;
        } else {
            reject_forbidden_direct(&host)?;
        }
    }
    if let Err(e) = state.store.note_visit(&host) {
        wlog!("история сайтов: {e:#}");
    }
    let pinned = matches!(route, RouteTarget::Channel(_)) && routing.pin_for(&host).is_some();
    let route_label = if local {
        "local"
    } else if pinned {
        "pin"
    } else {
        match route {
            RouteTarget::Channel(Channel::Wireguard) => "wireguard",
            RouteTarget::Channel(Channel::Vless) => "vless",
            RouteTarget::Dpi(_) => "dpi",
            RouteTarget::Direct => {
                if auto_direct {
                    "direct-auto"
                } else {
                    "direct"
                }
            }
        }
    };
    wlog!("CONNECT {host}:{port} [VPN:{route_label}]");

    let mut upstream = if local {
        let settings = state.settings_snapshot();
        let local_port = if port == 443 {
            settings.local_https_port
        } else {
            settings.local_proxy_port
        };
        connect_local(local_port).await?
    } else {
        match route {
            RouteTarget::Channel(ch) => connect_proxy_tunnel(ch, target).await?,
            RouteTarget::Dpi(dpi_port) => match connect_socks_tunnel(dpi_port, &host, port).await {
                Ok(s) => {
                    clear_dpi_connect_failure(&host);
                    s
                }
                Err(e) => {
                    note_dpi_connect_failure(&state, &host, &format!("{e:#}"));
                    return Err(e);
                }
            },
            RouteTarget::Direct => direct_connect(&host, port, allow_private).await?,
        }
    };
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    if !rest.is_empty() {
        upstream.write_all(&rest).await?;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

async fn forward_http(
    mut client: TcpStream,
    state: Arc<AppState>,
    method: &str,
    target: &str,
    headers: &[(String, String)],
    rest: Vec<u8>,
) -> Result<()> {
    let url = Url::parse(target).context("некорректный URL")?;
    if url.scheme() != "http" {
        bail!("plain-прокси принимает только http:// (https — через CONNECT)");
    }
    let host = url.host_str().context("нет хоста в URL")?.to_string();
    let port = url.port_or_known_default().unwrap_or(80);

    let routing = state.routing_snapshot();
    let local = is_local_domain(&state, &host);
    let route = effective_route(&state, &routing, &host, port).await;
    let explicit_direct = routing.is_direct_override(&host);
    let auto_direct =
        route.is_direct() && !explicit_direct && !local && auto_private_direct(&state, &host).await;
    let allow_private = explicit_direct || auto_direct || local;
    if !local {
        if route.is_proxy() || !allow_private {
            reject_forbidden(&host)?;
        } else {
            reject_forbidden_direct(&host)?;
        }
    }
    if let Err(e) = state.store.note_visit(&host) {
        wlog!("история сайтов: {e:#}");
    }
    let pinned = matches!(route, RouteTarget::Channel(_)) && routing.pin_for(&host).is_some();
    let route_label = if local {
        "local"
    } else if pinned {
        "pin"
    } else {
        match route {
            RouteTarget::Channel(Channel::Wireguard) => "wireguard",
            RouteTarget::Channel(Channel::Vless) => "vless",
            RouteTarget::Dpi(_) => "dpi",
            RouteTarget::Direct => {
                if auto_direct {
                    "direct-auto"
                } else {
                    "direct"
                }
            }
        }
    };
    let path = match route {
        RouteTarget::Channel(_) => url.to_string(),
        RouteTarget::Direct | RouteTarget::Dpi(_) => match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        },
    };
    wlog!("{method} {host} [VPN:{route_label}]");

    let mut out = format!("{method} {path} HTTP/1.1\r\n");
    let mut has_host = false;
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "proxy-connection"
                | "connection"
                | "keep-alive"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
        ) {
            continue;
        }
        if lower == "host" {
            has_host = true;
        }
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_host {
        out.push_str(&format!("Host: {host}\r\n"));
    }
    out.push_str("Connection: close\r\n\r\n");

    let mut upstream = if local {
        let local_port = state.settings_snapshot().local_proxy_port;
        connect_local(local_port).await?
    } else {
        match route {
            RouteTarget::Channel(ch) => {
                let proxy_port = match ch {
                    Channel::Wireguard => WIREPROXY_HTTP_PORT,
                    Channel::Vless => XRAY_HTTP_PORT,
                };
                TcpStream::connect(("127.0.0.1", proxy_port))
                    .await
                    .with_context(|| format!("upstream-прокси недоступен ({proxy_port})"))?
            }
            RouteTarget::Dpi(dpi_port) => match connect_socks_tunnel(dpi_port, &host, port).await {
                Ok(s) => {
                    clear_dpi_connect_failure(&host);
                    s
                }
                Err(e) => {
                    note_dpi_connect_failure(&state, &host, &format!("{e:#}"));
                    return Err(e);
                }
            },
            RouteTarget::Direct => direct_connect(&host, port, allow_private).await?,
        }
    };
    upstream.write_all(out.as_bytes()).await?;
    if !rest.is_empty() {
        upstream.write_all(&rest).await?;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

fn reject_forbidden(host: &str) -> Result<()> {
    if dns_guard::forbidden_hostname(host) {
        bail!("запрещённый адрес назначения: {host}");
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if dns_guard::is_forbidden_ip(ip) {
            bail!("запрещённый адрес назначения: {host}");
        }
    }
    Ok(())
}

/// Исключения из direct-списка могут указывать на частные адреса OpenVPN/LAN.
/// Loopback, link-local и прочие служебные диапазоны всё равно запрещены.
fn reject_forbidden_direct(host: &str) -> Result<()> {
    if dns_guard::forbidden_hostname(host) {
        bail!("запрещённый адрес назначения: {host}");
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if dns_guard::is_forbidden_direct_ip(ip) {
            bail!("запрещённый адрес назначения: {host}");
        }
    }
    Ok(())
}

async fn connect_socks_tunnel(proxy_port: u16, host: &str, dest_port: u16) -> Result<TcpStream> {
    if host.is_empty() || host.len() > 255 {
        bail!("некорректный хост для SOCKS5");
    }
    let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, async {
        let mut stream = connect_local(proxy_port).await?;
        stream.write_all(&[5, 1, 0]).await?;
        let mut greeting = [0u8; 2];
        stream.read_exact(&mut greeting).await?;
        if greeting != [5, 0] {
            bail!("ciadpi отклонил SOCKS5-приветствие");
        }
        let mut request = vec![5u8, 1, 0, 3, host.len() as u8];
        request.extend_from_slice(host.as_bytes());
        request.extend_from_slice(&dest_port.to_be_bytes());
        stream.write_all(&request).await?;
        let mut head = [0u8; 4];
        stream.read_exact(&mut head).await?;
        if head[0] != 5 || head[1] != 0 {
            bail!("ciadpi SOCKS5 connect error {}", head[1]);
        }
        match head[3] {
            1 => {
                let mut skip = [0u8; 6];
                stream.read_exact(&mut skip).await?;
            }
            4 => {
                let mut skip = [0u8; 18];
                stream.read_exact(&mut skip).await?;
            }
            3 => {
                let mut len = [0u8; 1];
                stream.read_exact(&mut len).await?;
                let mut skip = vec![0u8; len[0] as usize + 2];
                stream.read_exact(&mut skip).await?;
            }
            other => bail!("ciadpi SOCKS5 неизвестный тип адреса {other}"),
        }
        Ok::<TcpStream, anyhow::Error>(stream)
    })
    .await
    .context("таймаут SOCKS5-подключения к ciadpi")??;
    let _ = &mut stream;
    Ok(stream)
}

async fn connect_proxy_tunnel(channel: Channel, target: &str) -> Result<TcpStream> {
    let port = match channel {
        Channel::Wireguard => WIREPROXY_HTTP_PORT,
        Channel::Vless => XRAY_HTTP_PORT,
    };
    let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(("127.0.0.1", port)))
        .await
        .context("таймаут подключения к upstream")?
        .with_context(|| format!("upstream-прокси не отвечает (порт {port})"))?;
    let request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let (head, _) = read_head(&mut stream)
        .await
        .context("upstream: нет ответа")?;
    let status_line = String::from_utf8_lossy(&head)
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    if !status_line.contains(" 200") {
        bail!("upstream отказал: {status_line}");
    }
    Ok(stream)
}

async fn direct_connect(host: &str, port: u16, allow_private: bool) -> Result<TcpStream> {
    let addrs = if allow_private {
        dns_guard::resolve_direct(host).await?
    } else {
        dns_guard::resolve_checked(host).await?
    };
    let mut last_err: Option<String> = None;
    for ip in addrs {
        match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((ip, port))).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => last_err = Some(e.to_string()),
            Err(_) => last_err = Some("таймаут".into()),
        }
    }
    bail!(
        "не удалось подключиться к {host}:{port}: {}",
        last_err.unwrap_or_default()
    )
}

fn find_sub(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn read_head(stream: &mut TcpStream) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(pos) = find_sub(&buf, b"\r\n\r\n") {
            let end = pos + 4;
            return Ok((buf[..end].to_vec(), buf[end..].to_vec()));
        }
        if buf.len() > HEAD_LIMIT {
            bail!("заголовок слишком большой");
        }
        let n = tokio::time::timeout(Duration::from_secs(15), stream.read(&mut chunk))
            .await
            .context("таймаут чтения заголовка")??;
        if n == 0 {
            bail!("соединение закрыто до заголовка");
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn parse_hostport(target: &str, default_port: u16) -> Result<(String, u16)> {
    match target.rsplit_once(':') {
        Some((host, port)) => {
            let host = host.trim_matches(|c| c == '[' || c == ']').to_string();
            let port: u16 = port.parse().context("некорректный порт")?;
            Ok((host, port))
        }
        None => Ok((
            target.trim_matches(|c| c == '[' || c == ']').to_string(),
            default_port,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostport_parsing() {
        assert_eq!(
            parse_hostport("example.com:443", 443).unwrap(),
            ("example.com".into(), 443)
        );
        assert_eq!(
            parse_hostport("[::1]:8443", 443).unwrap(),
            ("::1".into(), 8443)
        );
        assert_eq!(
            parse_hostport("example.com", 443).unwrap(),
            ("example.com".into(), 443)
        );
    }

    #[test]
    fn head_finder() {
        assert_eq!(find_sub(b"abc\r\n\r\ndef", b"\r\n\r\n"), Some(3));
        assert_eq!(find_sub(b"abc", b"\r\n\r\n"), None);
    }
}
