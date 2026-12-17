use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{OriginalUri, State};
use axum::http::header::{HeaderName, HeaderValue};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as UpstreamWsMessage;
use tokio_tungstenite::{client_async_tls_with_config, WebSocketStream};

pub const TG_WEB_PORT: u16 = 8790;
const UPSTREAM_ORIGIN: &str = "https://web.telegram.org";
const TG_WEB_IP: Ipv4Addr = Ipv4Addr::new(149, 154, 167, 220);
const TG_WEB_REDIRECT_NEEDLE: &str =
    "`wss://${H.suffix.toLowerCase()}ws${r}${i}.web.telegram.org/${a}`";
const TG_WEB_PROXY_REPLACEMENT: &str =
    " (self.location.protocol==='https:'?'wss://':'ws://')+self.location.host+`/tgws/${H.suffix.toLowerCase()}ws${r}${i}/${a}`";

pub struct TgWebState {
    client: reqwest::Client,
}

pub fn state() -> anyhow::Result<Arc<TgWebState>> {
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 Chrome/131.0 Safari/537.36")
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .resolve(
            "web.telegram.org",
            SocketAddr::from((TG_WEB_IP, 443)),
        )
        .build()?;
    Ok(Arc::new(TgWebState { client }))
}

pub fn router(state: Arc<TgWebState>) -> Router {
    Router::new()
        .route("/tgws/{node}/{path}", get(ws_proxy))
        .fallback(http_proxy)
        .with_state(state)
}

async fn ws_proxy(
    ws: WebSocketUpgrade,
    State(state): State<Arc<TgWebState>>,
    OriginalUri(uri): OriginalUri,
    axum::extract::Path((node, path)): axum::extract::Path<(String, String)>,
) -> Response {
    let Some(host) = ws_host(&node) else {
        return (StatusCode::BAD_REQUEST, "bad websocket host").into_response();
    };
    if !valid_ws_path(&path) {
        return (StatusCode::BAD_REQUEST, "bad websocket path").into_response();
    }
    if let Err(error) = ensure_public_host(&host).await {
        return (StatusCode::BAD_GATEWAY, error).into_response();
    }
    let mut query = String::new();
    if let Some(raw) = uri.query() {
        query.push('?');
        query.push_str(raw);
    }
    let upstream_url = format!("wss://{host}/{path}{query}");
    let Ok(mut request) = upstream_url.as_str().into_client_request() else {
        return (StatusCode::BAD_REQUEST, "bad upstream url").into_response();
    };
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static("binary"),
    );
    let tcp = match tokio::net::TcpStream::connect((TG_WEB_IP, 443)).await {
        Ok(stream) => stream,
        Err(error) => {
            crate::logging::log(format!("Telegram Web WS connect: {error}"));
            return (StatusCode::BAD_GATEWAY, "telegram websocket unavailable").into_response();
        }
    };
    let upstream = match client_async_tls_with_config(request, tcp, None, None).await {
        Ok((stream, _)) => stream,
        Err(error) => {
            crate::logging::log(format!("Telegram Web WS: {host}: {error}"));
            return (StatusCode::BAD_GATEWAY, "telegram websocket unavailable").into_response();
        }
    };
    let _ = state;
    ws.protocols(["binary"])
        .on_upgrade(move |client| relay(client, upstream))
}

async fn relay(
    client: WebSocket,
    upstream: WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
) {
    let (mut client_tx, mut client_rx) = client.split();
    let (mut upstream_tx, mut upstream_rx) = upstream.split();
    let client_to_upstream = async {
        while let Some(Ok(message)) = client_rx.next().await {
            let outgoing = match message {
                AxumWsMessage::Binary(bytes) => UpstreamWsMessage::Binary(bytes),
                AxumWsMessage::Text(text) => UpstreamWsMessage::Text(text.as_str().into()),
                AxumWsMessage::Ping(bytes) => UpstreamWsMessage::Ping(bytes),
                AxumWsMessage::Pong(bytes) => UpstreamWsMessage::Pong(bytes),
                AxumWsMessage::Close(_) => {
                    let _ = upstream_tx.send(UpstreamWsMessage::Close(None)).await;
                    break;
                }
            };
            if upstream_tx.send(outgoing).await.is_err() {
                break;
            }
        }
    };
    let upstream_to_client = async {
        while let Some(Ok(message)) = upstream_rx.next().await {
            let outgoing = match message {
                UpstreamWsMessage::Binary(bytes) => AxumWsMessage::Binary(bytes),
                UpstreamWsMessage::Text(text) => AxumWsMessage::Text(text.as_str().into()),
                UpstreamWsMessage::Ping(bytes) => AxumWsMessage::Ping(bytes),
                UpstreamWsMessage::Pong(bytes) => AxumWsMessage::Pong(bytes),
                UpstreamWsMessage::Close(_) => {
                    let _ = client_tx.send(AxumWsMessage::Close(None)).await;
                    break;
                }
                UpstreamWsMessage::Frame(_) => continue,
            };
            if client_tx.send(outgoing).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        _ = client_to_upstream => {},
        _ = upstream_to_client => {},
    }
}

async fn http_proxy(
    State(state): State<Arc<TgWebState>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let path_query = uri
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/");
    let Ok(url) = reqwest::Url::parse(&format!("{UPSTREAM_ORIGIN}{path_query}")) else {
        return (StatusCode::BAD_REQUEST, "bad path").into_response();
    };
    if url.scheme() != "https"
        || url.host_str() != Some("web.telegram.org")
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.port(), None | Some(443))
    {
        return (StatusCode::BAD_REQUEST, "bad upstream").into_response();
    }
    let body = match to_bytes(body, 32 * 1024 * 1024).await {
        Ok(bytes) => bytes,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "body too large").into_response(),
    };
    let upstream_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(value) => value,
        Err(_) => return (StatusCode::METHOD_NOT_ALLOWED, "bad method").into_response(),
    };
    let mut request = state.client.request(upstream_method, url);
    for name in [
        "accept",
        "accept-language",
        "cache-control",
        "content-type",
        "if-modified-since",
        "if-none-match",
        "pragma",
        "range",
        "user-agent",
        "x-requested-with",
    ] {
        if let Some(value) = headers.get(name) {
            request = request.header(name, value);
        }
    }
    if headers.contains_key("origin") {
        request = request.header("origin", UPSTREAM_ORIGIN);
    }
    if headers.contains_key("referer") {
        request = request.header("referer", format!("{UPSTREAM_ORIGIN}/k/"));
    }
    let upstream = match request.body(body).send().await {
        Ok(response) => response,
        Err(error) => {
            crate::logging::log(format!("Telegram Web HTTP: {error}"));
            return (StatusCode::BAD_GATEWAY, "telegram unavailable").into_response();
        }
    };
    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response_headers = HeaderMap::new();
    for (name, value) in upstream.headers() {
        if matches!(
            name.as_str(),
            "connection"
                | "transfer-encoding"
                | "content-length"
                | "content-encoding"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "upgrade"
        ) {
            continue;
        }
        if name == "location" {
            if let Ok(location) = value.to_str() {
                if let Some(rest) = location.strip_prefix(UPSTREAM_ORIGIN) {
                    if let Ok(rewritten) = HeaderValue::from_str(rest) {
                        response_headers.insert(HeaderName::from_static("location"), rewritten);
                    }
                    continue;
                }
            }
        }
        response_headers.append(name.clone(), value.clone());
    }
    let mut bytes = match upstream.bytes().await {
        Ok(bytes) => bytes,
        Err(_) => return (StatusCode::BAD_GATEWAY, "upstream read failed").into_response(),
    };
    if path_query.contains("index.worker-") || path_query.contains(".js") {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            if text.contains(TG_WEB_REDIRECT_NEEDLE) {
                let rewritten = text.replace(TG_WEB_REDIRECT_NEEDLE, TG_WEB_PROXY_REPLACEMENT);
                bytes = axum::body::Bytes::from(rewritten);
            }
        }
    }
    let mut response = Response::builder().status(status);
    if let Some(builder_headers) = response.headers_mut() {
        *builder_headers = response_headers;
    }
    match response.body(Body::from(bytes)) {
        Ok(response) => response,
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "response build failed").into_response(),
    }
}

fn ws_host(node: &str) -> Option<String> {
    if node.is_empty() || node.len() > 40 {
        return None;
    }
    if !node
        .chars()
        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
    {
        return None;
    }
    if !(node.starts_with("ws") || node.starts_with("kws")) {
        return None;
    }
    Some(format!("{node}.web.telegram.org"))
}

fn valid_ws_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 40
        && path
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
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

async fn ensure_public_host(host: &str) -> Result<(), String> {
    if !host.ends_with(".web.telegram.org") {
        return Err("host is not allowed".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if public_ip(ip) {
            Ok(())
        } else {
            Err("host resolves to private address".into())
        };
    }
    let addrs = tokio::net::lookup_host((host, 443))
        .await
        .map_err(|_| "host resolve failed".to_string())?;
    let mut found = false;
    for addr in addrs {
        found = true;
        if !public_ip(addr.ip()) {
            return Err("host resolves to private address".into());
        }
    }
    if found {
        Ok(())
    } else {
        Err("host resolve failed".into())
    }
}
