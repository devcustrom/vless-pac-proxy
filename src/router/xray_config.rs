//! Прозрачный Xray-конфиг router-режима. Строится поверх активного
//! desktop-профиля (pins, chain, outbound) и общих domain_sets.
use serde_json::{json, Value};

use crate::router::state::RouterSettings;

pub const TPROXY_PORT: u16 = 12345;
pub const XRAY_HTTP_PORT: u16 = crate::vless::XRAY_HTTP_PORT;

pub const YOUTUBE_DOMAINS: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "yt.be",
    "youtube-nocookie.com",
    "googlevideo.com",
    "ytimg.com",
    "ggpht.com",
    "youtubei.googleapis.com",
    "youtube.googleapis.com",
    "lh3.googleusercontent.com",
];

const PRIVATE_IPS: &[&str] = &[
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "::1/128",
    "fc00::/7",
    "fe80::/10",
];

const DIRECT_TAG: &str = "direct";
const BYEDPI_TAG: &str = "byedpi";
const DNS_TAG: &str = "dns-out";
const BLOCK_TAG: &str = "block";
const BALANCER_TAG: &str = "direct-first";

fn fragment_stream() -> Value {
    json!({
        "finalmask": {
            "tcp": [{
                "type": "fragment",
                "settings": { "packets": "tlshello", "length": "100-200", "delay": "10-20" }
            }]
        }
    })
}

fn direct_outbound(dpi: bool) -> Value {
    let mut outbound = json!({
        "tag": DIRECT_TAG,
        "protocol": "freedom",
        "settings": { "domainStrategy": "UseIP" }
    });
    if dpi {
        outbound["streamSettings"] = fragment_stream();
    }
    outbound
}

fn byedpi_outbound(port: u16) -> Value {
    json!({
        "tag": BYEDPI_TAG,
        "protocol": "socks",
        "settings": {
            "servers": [{ "address": "127.0.0.1", "port": port }]
        }
    })
}

fn transparent_inbounds() -> Value {
    json!([
        {
            "tag": "wpr-tproxy-in",
            "listen": "0.0.0.0",
            "port": TPROXY_PORT,
            "protocol": "dokodemo-door",
            "settings": {
                "network": "tcp",
                "followRedirect": true
            },
            "sniffing": {
                "enabled": true,
                "destOverride": ["http", "tls", "quic"],
                "routeOnly": true
            }
        },
        {
            "tag": "wpr-http-in",
            "listen": "127.0.0.1",
            "port": XRAY_HTTP_PORT,
            "protocol": "http",
            "settings": { "allowTransparent": false }
        }
    ])
}

pub fn normalize_rule(raw: &str) -> Option<String> {
    let mut value = raw.trim().to_lowercase();
    if value.is_empty() || value.starts_with('#') {
        return None;
    }
    value = value
        .trim_start_matches("domain:")
        .trim_start_matches("full:")
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .to_string();
    value = value
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim_matches('.')
        .to_string();
    if value.is_empty() {
        return None;
    }
    Some(format!("domain:{value}"))
}

fn direct_rules(domains: &[String]) -> Vec<String> {
    domains.iter().filter_map(|d| normalize_rule(d)).collect()
}

fn base_dns() -> Value {
    json!({
        "servers": ["https://1.1.1.1/dns-query", "https://8.8.8.8/dns-query"],
        "queryStrategy": "UseIP"
    })
}

fn add_inbound(config: &mut Value) {
    let mut inbounds = config
        .get("inbounds")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    inbounds.retain(|item| {
        let port = item.get("port").and_then(Value::as_u64);
        port != Some(TPROXY_PORT as u64)
    });
    inbounds.extend(
        transparent_inbounds()
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|item| item.get("port").and_then(Value::as_u64) != Some(XRAY_HTTP_PORT as u64)),
    );
    config["inbounds"] = json!(inbounds);
}

/// Добавляет прозрачный inbound и router-правила к конфигу активного
/// desktop-профиля (pins и chain сохраняются).
pub fn augment_config(store: &crate::store::Store, config: &mut Value) {
    let Some(ctx) = crate::router::context() else {
        return;
    };
    let file = ctx.file_snapshot();
    if file.settings.mode == "off" {
        return;
    }
    let settings = &file.settings;
    if settings.mode == "dpi" {
        let direct_domains: Vec<String> = store
            .domain_sets()
            .map(|sets| direct_rules(&sets.direct))
            .unwrap_or_default();
        *config = build_dpi_config(settings, &direct_domains, ctx.byedpi_port());
        return;
    }
    if settings.mode != "vpn" {
        return;
    }
    let byedpi_port = ctx.byedpi_port();
    let dpi_requested = settings.dpi_enabled;
    let dpi = dpi_requested && byedpi_port.is_some();
    let direct_domains: Vec<String> = store
        .domain_sets()
        .map(|sets| direct_rules(&sets.direct))
        .unwrap_or_default();
    let youtube_requested = settings.youtube_dpi;

    let mut outbounds = config
        .get("outbounds")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let Some(first) = outbounds.first_mut() else {
        return;
    };
    if first
        .get("tag")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        first["tag"] = json!("vpn-out");
    }
    let vpn_tag = first
        .get("tag")
        .and_then(Value::as_str)
        .unwrap_or("vpn-out")
        .to_string();

    // Убираем старые router-outbounds, если конфиг уже дополнялся.
    outbounds.retain(|item| {
        let tag = item.get("tag").and_then(Value::as_str).unwrap_or("");
        !matches!(tag, DIRECT_TAG | BYEDPI_TAG | DNS_TAG | BLOCK_TAG)
    });
    outbounds.push(direct_outbound(dpi));
    if let Some(port) = byedpi_port {
        outbounds.push(byedpi_outbound(port));
    }
    outbounds.push(json!({ "tag": DNS_TAG, "protocol": "dns" }));
    outbounds.push(json!({ "tag": BLOCK_TAG, "protocol": "blackhole" }));
    config["outbounds"] = json!(outbounds);

    let direct_tag = if byedpi_port.is_some() {
        BYEDPI_TAG
    } else {
        DIRECT_TAG
    };
    let mut rules = vec![
        json!({ "type": "field", "port": 53, "outboundTag": DNS_TAG }),
        json!({ "type": "field", "ip": ["1.1.1.1/32", "8.8.8.8/32"], "outboundTag": DIRECT_TAG }),
    ];
    let mut use_balancer = false;
    let mut probe_url = "https://cp.cloudflare.com/generate_204";

    if youtube_requested && direct_tag != vpn_tag {
        use_balancer = true;
        probe_url = "https://www.youtube.com/";
        let youtube_rules: Vec<String> = YOUTUBE_DOMAINS
            .iter()
            .map(|d| format!("domain:{d}"))
            .collect();
        rules.push(json!({
            "type": "field",
            "network": "tcp",
            "domain": youtube_rules,
            "balancerTag": BALANCER_TAG
        }));
    }
    if !direct_domains.is_empty() {
        let route = if dpi && direct_tag != vpn_tag {
            use_balancer = true;
            if !youtube_requested {
                probe_url = "https://cp.cloudflare.com/generate_204";
            }
            json!({ "balancerTag": BALANCER_TAG })
        } else {
            json!({ "outboundTag": direct_tag })
        };
        let mut rule = json!({
            "type": "field",
            "network": "tcp",
            "domain": direct_domains
        });
        if let Some(map) = route.as_object() {
            for (key, value) in map {
                rule[key] = value.clone();
            }
        }
        rules.push(rule);
    }
    if dpi {
        rules.push(json!({ "type": "field", "network": "udp", "port": 443, "outboundTag": BLOCK_TAG }));
        if !direct_domains.is_empty() {
            rules.push(json!({
                "type": "field",
                "network": "udp",
                "domain": direct_domains,
                "outboundTag": DIRECT_TAG
            }));
        }
    }
    rules.push(json!({ "type": "field", "ip": PRIVATE_IPS, "outboundTag": DIRECT_TAG }));

    let mut routing = config
        .get("routing")
        .cloned()
        .unwrap_or_else(|| json!({}));
    routing["domainStrategy"] = json!("AsIs");
    let existing_rules = routing
        .get("rules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    rules.extend(existing_rules);
    routing["rules"] = json!(rules);

    let mut balancers = routing
        .get("balancers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    balancers.retain(|item| item.get("tag").and_then(Value::as_str) != Some(BALANCER_TAG));
    if use_balancer {
        let selector = if direct_tag == BYEDPI_TAG {
            json!([BYEDPI_TAG])
        } else {
            json!([DIRECT_TAG])
        };
        balancers.push(json!({
            "tag": BALANCER_TAG,
            "selector": selector,
            "fallbackTag": vpn_tag,
            "strategy": { "type": "leastPing" }
        }));
        config["observatory"] = json!({
            "subjectSelector": selector,
            "probeURL": probe_url,
            "probeInterval": "15s",
            "enableConcurrency": true
        });
    }
    routing["balancers"] = json!(balancers);
    config["routing"] = routing;

    if config.get("dns").is_none() {
        config["dns"] = base_dns();
    }
    if config.get("log").is_none() {
        config["log"] = json!({ "loglevel": "warning" });
    }
    add_inbound(config);
}

/// DPI-only режим: весь трафик напрямую, YouTube и direct-домены через ByeDPI.
pub fn build_dpi_config(
    settings: &RouterSettings,
    direct_domains: &[String],
    byedpi_port: Option<u16>,
) -> Value {
    let direct_domains = direct_rules(direct_domains);
    let mut outbounds = vec![
        direct_outbound(false),
    ];
    if let Some(port) = byedpi_port {
        outbounds.push(byedpi_outbound(port));
    }
    outbounds.push(json!({ "tag": DNS_TAG, "protocol": "dns" }));
    outbounds.push(json!({ "tag": BLOCK_TAG, "protocol": "blackhole" }));

    let mut rules = vec![
        json!({ "type": "field", "port": 53, "outboundTag": DNS_TAG }),
        json!({ "type": "field", "ip": ["1.1.1.1/32", "8.8.8.8/32"], "outboundTag": DIRECT_TAG }),
        json!({ "type": "field", "ip": PRIVATE_IPS, "outboundTag": DIRECT_TAG }),
    ];
    if byedpi_port.is_some() {
        if settings.youtube_dpi {
            let youtube_rules: Vec<String> = YOUTUBE_DOMAINS
                .iter()
                .map(|d| format!("domain:{d}"))
                .collect();
            rules.push(json!({
                "type": "field",
                "network": "tcp",
                "domain": youtube_rules,
                "outboundTag": BYEDPI_TAG
            }));
        }
        if !direct_domains.is_empty() {
            rules.push(json!({
                "type": "field",
                "network": "tcp",
                "domain": direct_domains,
                "outboundTag": BYEDPI_TAG
            }));
        }
    }
    rules.push(json!({ "type": "field", "network": "udp", "port": 443, "outboundTag": BLOCK_TAG }));

    let _ = byedpi_port;
    json!({
        "log": { "loglevel": "warning" },
        "dns": base_dns(),
        "inbounds": transparent_inbounds(),
        "outbounds": outbounds,
        "routing": {
            "domainStrategy": "AsIs",
            "rules": rules
        }
    })
}

/// VPN-конфиг для WireGuard-канала: VPN-outbound идёт в локальный wireproxy
/// (SOCKS5 25344), router-правила добавляются тем же augment-слоем.
pub fn build_wireproxy_vpn_config(
    store: &crate::store::Store,
    settings: &RouterSettings,
    _byedpi_port: Option<u16>,
) -> Value {
    let mut config = json!({
        "log": { "loglevel": "warning" },
        "dns": base_dns(),
        "inbounds": transparent_inbounds(),
        "outbounds": [{
            "tag": "vpn-out",
            "protocol": "socks",
            "settings": {
                "servers": [{
                    "address": "127.0.0.1",
                    "port": crate::vless::WIREPROXY_SOCKS_PORT
                }]
            }
        }]
    });
    // Применяем router-правила; mode уже vpn.
    let _ = (settings, store);
    augment_config(store, &mut config);
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpi_config_routes_only_youtube_and_direct_to_byedpi() {
        let mut settings = RouterSettings::default();
        settings.mode = "dpi".into();
        settings.youtube_dpi = true;
        let direct = vec!["example.com".to_string()];
        let config = build_dpi_config(&settings, &direct, Some(11081));
        let text = serde_json::to_string(&config).unwrap();
        assert!(text.contains("wpr-tproxy-in"));
        assert!(text.contains("\"port\":12345") || text.contains("\"port\": 12345"));
        let rules = config["routing"]["rules"].as_array().unwrap();
        assert!(rules.iter().any(|r| {
            r.get("outboundTag").and_then(Value::as_str) == Some("byedpi")
                && r.get("domain")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().any(|d| d == "domain:example.com"))
                    .unwrap_or(false)
        }));
        assert!(rules.iter().any(|r| {
            r.get("outboundTag").and_then(Value::as_str) == Some("byedpi")
                && r.get("domain")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().any(|d| d == "domain:youtube.com"))
                    .unwrap_or(false)
        }));
        assert!(rules.iter().any(|r| {
            r.get("outboundTag").and_then(Value::as_str) == Some("block")
                && r.get("port").and_then(Value::as_u64) == Some(443)
        }));
    }
}
