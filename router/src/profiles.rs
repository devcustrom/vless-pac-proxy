use std::time::Duration;

use anyhow::{bail, Context, Result};
use base64::Engine;
use serde_json::Value;
use wireproxy_mobile_core::{build_outbound, parse_any};

use crate::state::{Profile, StoredState, Subscription};

pub struct ProfileMeta {
    pub name: String,
    pub protocol: String,
    pub address: String,
    pub port: u16,
}

pub fn parse_profile(raw: &str) -> Result<ProfileMeta> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("пустая ссылка профиля");
    }
    if trimmed.contains("[Interface]") && trimmed.contains("[Peer]") {
        let wg = wireproxy_mobile_core::wireguard::parse(trimmed)
            .context("не удалось разобрать WireGuard-конфиг")?;
        let endpoint = wg
            .peers
            .first()
            .map(|p| p.endpoint.clone())
            .unwrap_or_default();
        let (address, port) = split_endpoint(&endpoint);
        return Ok(ProfileMeta {
            name: format!("WireGuard {address}"),
            protocol: "wireguard".into(),
            address,
            port,
        });
    }
    let parsed = parse_any(trimmed)?;
    let name = if parsed.name.trim().is_empty() {
        format!("{} {}:{}", parsed.protocol, parsed.address, parsed.port)
    } else {
        parsed.name.trim().to_string()
    };
    Ok(ProfileMeta {
        name,
        protocol: parsed.protocol.clone(),
        address: parsed.address.clone(),
        port: parsed.port,
    })
}

fn split_endpoint(endpoint: &str) -> (String, u16) {
    let value = endpoint.trim();
    if let Some(rest) = value.strip_prefix('[') {
        if let Some((host, tail)) = rest.split_once(']') {
            let port = tail
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(51820);
            return (host.to_string(), port);
        }
    }
    match value.rsplit_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>().unwrap_or(51820),
        ),
        None => (value.to_string(), 51820),
    }
}

pub fn build_vpn_outbound(profile: &Profile) -> Result<Value> {
    let raw = profile.raw.trim();
    if raw.contains("[Interface]") && raw.contains("[Peer]") {
        let wg = wireproxy_mobile_core::wireguard::parse(raw)
            .context("не удалось разобрать WireGuard-профиль")?;
        return Ok(wireproxy_mobile_core::wireguard::build_outbound(
            &wg, "vpn-out",
        ));
    }
    let parsed = parse_any(raw).context("не удалось разобрать профиль")?;
    Ok(build_outbound(&parsed, "vpn-out"))
}

pub fn make_profile(state: &mut StoredState, raw: &str, source_id: Option<u64>) -> Result<Profile> {
    let meta = parse_profile(raw)?;
    let id = state.alloc_id();
    Ok(Profile {
        id,
        name: meta.name,
        protocol: meta.protocol,
        address: meta.address,
        port: meta.port,
        source_id,
        raw: raw.trim().to_string(),
    })
}

pub fn subscription_display_name(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_else(|| "subscription".into())
}

pub async fn fetch_subscription(url: &str) -> Result<Vec<String>> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        bail!("URL подписки должен начинаться с http(s)://");
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .cookie_store(true)
        .user_agent(format!("wireproxy-router/{}", crate::state::APP_VERSION))
        .build()?;
    let response = client
        .get(url)
        .header("Accept", "*/*")
        .send()
        .await
        .context("не удалось загрузить подписку")?
        .error_for_status()
        .context("сервер подписки вернул ошибку")?;
    let text = response.text().await?;
    let decoded = decode_subscription_text(&text);
    let mut links = Vec::new();
    for line in decoded.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("vless://")
            || lower.starts_with("vmess://")
            || lower.starts_with("trojan://")
            || lower.starts_with("ss://")
        {
            if !links.iter().any(|item| item == line) {
                links.push(line.to_string());
            }
        }
    }
    Ok(links)
}

fn decode_subscription_text(body: &str) -> String {
    if body.contains("://") {
        return body.to_string();
    }
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return body.to_string();
    }
    let mut padded = compact.clone();
    while padded.len() % 4 != 0 {
        padded.push('=');
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(padded.as_bytes())
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(padded.as_bytes()));
    match bytes {
        Ok(bytes) => String::from_utf8(bytes).unwrap_or_else(|_| body.to_string()),
        Err(_) => body.to_string(),
    }
}

pub async fn refresh_subscription_url(
    url: &str,
) -> (Vec<(String, String)>, Option<String>) {
    match fetch_subscription(url).await {
        Ok(links) => {
            let mut profiles = Vec::new();
            for link in links {
                match parse_profile(&link) {
                    Ok(meta) => profiles.push((meta.name, link)),
                    Err(_) => continue,
                }
            }
            if profiles.is_empty() {
                (
                    Vec::new(),
                    Some("в подписке не найдено поддерживаемых профилей".into()),
                )
            } else {
                (profiles, None)
            }
        }
        Err(error) => (Vec::new(), Some(format!("{error:#}"))),
    }
}

pub fn add_subscription(state: &mut StoredState, url: &str) -> Subscription {
    let id = state.alloc_id();
    Subscription {
        id,
        name: subscription_display_name(url),
        url: url.trim().to_string(),
        updated_at: 0,
        last_error: None,
    }
}
