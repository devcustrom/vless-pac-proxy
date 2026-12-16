use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::profiles::build_vpn_outbound;
use crate::state::{Profile, Settings};

pub const TPROXY_PORT: u16 = 12345;
pub const XRAY_HTTP_PORT: u16 = 25346;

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
        "tag": "direct",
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
        "tag": "byedpi",
        "protocol": "socks",
        "settings": {
            "servers": [{ "address": "127.0.0.1", "port": port }]
        }
    })
}

fn tproxy_inbounds() -> Value {
    json!([
        {
            "tag": "tproxy-in",
            "listen": "0.0.0.0",
            "port": TPROXY_PORT,
            "protocol": "dokodemo-door",
            "settings": {
                "network": "tcp",
                "followRedirect": true
            },
            "streamSettings": {
                "sockopt": { "tproxy": "tproxy" }
            },
            "sniffing": {
                "enabled": true,
                "destOverride": ["http", "tls", "quic"],
                "routeOnly": true
            }
        },
        {
            "tag": "local-http",
            "listen": "127.0.0.1",
            "port": XRAY_HTTP_PORT,
            "protocol": "http",
            "settings": { "allowTransparent": false }
        }
    ])
}

fn normalize_rule(raw: &str) -> Option<String> {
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

#[cfg(test)]
fn is_youtube_domain(domain: &str) -> bool {
    let plain = domain
        .trim_start_matches("domain:")
        .trim_start_matches("full:");
    YOUTUBE_DOMAINS
        .iter()
        .any(|yt| plain == *yt || plain.ends_with(&format!(".{yt}")))
}

pub fn build_config(
    settings: &Settings,
    profile: Option<&Profile>,
    byedpi_port: Option<u16>,
) -> Result<Value> {
    let mode = settings.mode.as_str();
    if mode == "vpn" && profile.is_none() {
        bail!("не выбран активный VPN-профиль");
    }
    let dpi_requested = settings.dpi_enabled || mode == "dpi";
    let byedpi_port = if dpi_requested { byedpi_port } else { None };
    if mode == "dpi" && byedpi_port.is_none() {
        bail!("DPI-режим требует запущенный ByeDPI (ciadpi)");
    }
    // In VPN mode a dead ByeDPI must not take the whole tunnel down:
    // degrade to direct routing without DPI bypass.
    let dpi = dpi_requested && byedpi_port.is_some();

    let direct_domains: Vec<String> = settings
        .direct_domains
        .iter()
        .filter_map(|d| normalize_rule(d))
        .collect();
    let youtube_requested = settings.youtube_dpi;
    let direct_tag = if byedpi_port.is_some() { "byedpi" } else { "direct" };

    if mode == "dpi" {
        // DPI-only: default traffic stays direct; only YouTube and configured
        // direct domains are desynced through ciadpi. Sending every destination
        // through strategy-yt-new-fix breaks some sites (e.g. Cloudflare-backed),
        // so keep it scoped exactly like the VPN direct-domain policy.
        let byedpi_port = byedpi_port.unwrap_or(11081);
        let outbounds = vec![
            direct_outbound(true),
            json!({
                "tag": "byedpi",
                "protocol": "socks",
                "settings": { "servers": [{ "address": "127.0.0.1", "port": byedpi_port }] }
            }),
            json!({ "tag": "dns-out", "protocol": "dns" }),
            json!({ "tag": "block", "protocol": "blackhole" }),
        ];
        let mut rules = vec![
            json!({ "type": "field", "port": 53, "outboundTag": "dns-out" }),
            json!({ "type": "field", "ip": ["1.1.1.1/32", "8.8.8.8/32"], "outboundTag": "direct" }),
            json!({ "type": "field", "ip": PRIVATE_IPS, "outboundTag": "direct" }),
        ];
        if youtube_requested {
            let youtube_rules: Vec<String> = YOUTUBE_DOMAINS
                .iter()
                .map(|d| format!("domain:{d}"))
                .collect();
            rules.push(json!({
                "type": "field",
                "network": "tcp",
                "domain": youtube_rules,
                "outboundTag": "byedpi"
            }));
        }
        if !direct_domains.is_empty() {
            rules.push(json!({
                "type": "field",
                "network": "tcp",
                "domain": direct_domains,
                "outboundTag": "byedpi"
            }));
        }
        rules.push(json!({ "type": "field", "network": "udp", "port": 443, "outboundTag": "block" }));
        return Ok(json!({
            "log": { "loglevel": "warning" },
            "dns": {
                "servers": ["https://1.1.1.1/dns-query", "https://8.8.8.8/dns-query"],
                "queryStrategy": "UseIP"
            },
            "inbounds": tproxy_inbounds(),
            "outbounds": outbounds,
            "routing": {
                "domainStrategy": "AsIs",
                "rules": rules
            }
        }));
    }

    let mut outbounds = Vec::new();
    let vpn_outbound = if mode == "vpn" {
        let profile = profile.ok_or_else(|| anyhow::anyhow!("не выбран VPN-профиль"))?;
        let mut outbound = build_vpn_outbound(profile)?;
        if outbound
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            outbound["tag"] = json!("vpn-out");
        }
        let tag = outbound["tag"].as_str().unwrap_or("vpn-out").to_string();
        outbounds.push(outbound.clone());
        Some((outbound, tag))
    } else {
        None
    };

    outbounds.push(direct_outbound(dpi));
    if let Some(port) = byedpi_port {
        outbounds.push(byedpi_outbound(port));
    }
    outbounds.push(json!({ "tag": "dns-out", "protocol": "dns" }));
    outbounds.push(json!({ "tag": "block", "protocol": "blackhole" }));

    let mut rules = vec![
        json!({ "type": "field", "port": 53, "outboundTag": "dns-out" }),
        json!({ "type": "field", "ip": ["1.1.1.1/32", "8.8.8.8/32"], "outboundTag": "direct" }),
    ];

    let vpn_tag = vpn_outbound.as_ref().map(|(_, tag)| tag.as_str());
    let mut use_balancer = false;
    let mut probe_url = "https://cp.cloudflare.com/generate_204";
    if let Some(vpn_tag) = vpn_tag {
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
                "balancerTag": "direct-first"
            }));
        }
        if !direct_domains.is_empty() {
            let route = if dpi && direct_tag != vpn_tag {
                use_balancer = true;
                if !youtube_requested {
                    probe_url = "https://cp.cloudflare.com/generate_204";
                }
                json!({ "balancerTag": "direct-first" })
            } else {
                json!({ "outboundTag": direct_tag })
            };
            let mut rule = json!({
                "type": "field",
                "network": "tcp",
                "domain": direct_domains
            });
            for (key, value) in route.as_object().unwrap() {
                rule[key] = value.clone();
            }
            rules.push(rule);
        }
    } else {
        // No VPN profile: direct domains and YouTube can still use direct/byedpi.
        rules.push(
            json!({ "type": "field", "network": "tcp", "domain": direct_domains, "outboundTag": direct_tag }),
        );
    }

    if dpi {
        rules.push(json!({ "type": "field", "network": "udp", "port": 443, "outboundTag": "block" }));
        if !direct_domains.is_empty() {
            rules.push(json!({
                "type": "field",
                "network": "udp",
                "domain": direct_domains,
                "outboundTag": "direct"
            }));
        }
    }
    rules.push(json!({ "type": "field", "ip": PRIVATE_IPS, "outboundTag": "direct" }));

    let mut routing = json!({
        "domainStrategy": "AsIs",
        "rules": rules
    });
    if use_balancer {
        let selector = match direct_tag {
            "byedpi" => json!(["byedpi"]),
            _ => json!(["direct"]),
        };
        let vpn_tag = vpn_tag.unwrap_or("direct");
        routing["balancers"] = json!([{
            "tag": "direct-first",
            "selector": selector,
            "fallbackTag": vpn_tag,
            "strategy": { "type": "leastPing" }
        }]);
        return Ok(json!({
            "log": { "loglevel": "warning" },
            "dns": {
                "servers": ["https://1.1.1.1/dns-query", "https://8.8.8.8/dns-query"],
                "queryStrategy": "UseIP"
            },
            "inbounds": tproxy_inbounds(),
            "outbounds": outbounds,
            "routing": routing,
            "observatory": {
                "subjectSelector": selector,
                "probeURL": probe_url,
                "probeInterval": "15s",
                "enableConcurrency": true
            }
        }));
    }

    let _ = vpn_outbound;
    Ok(json!({
        "log": { "loglevel": "warning" },
        "dns": {
            "servers": ["https://1.1.1.1/dns-query", "https://8.8.8.8/dns-query"],
            "queryStrategy": "UseIP"
        },
        "inbounds": tproxy_inbounds(),
        "outbounds": outbounds,
        "routing": routing
    }))
}

pub fn direct_domains_count(settings: &Settings) -> usize {
    settings
        .direct_domains
        .iter()
        .filter(|d| !d.trim().is_empty() && !d.trim().starts_with('#'))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_domains() {
        assert_eq!(normalize_rule("https://Example.com/x").as_deref(), Some("domain:example.com"));
        assert_eq!(normalize_rule("domain:youtube.com").as_deref(), Some("domain:youtube.com"));
        assert_eq!(normalize_rule("  ").as_deref(), None);
    }

    #[test]
    fn youtube_flag_detected() {
        assert!(is_youtube_domain("domain:googlevideo.com"));
        assert!(is_youtube_domain("www.youtube.com"));
        assert!(!is_youtube_domain("example.com"));
    }
}
