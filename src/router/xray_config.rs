//! Прозрачный Xray-конфиг router-режима. Строится поверх активного
//! desktop-профиля (pins, chain, outbound) и единых доменных решений
//! `route_plan`: прямые правила формируются из override/direct_state, а не из
//! захардкоженных сервисов.
use std::collections::{BTreeSet, HashMap};

use serde_json::{json, Value};

use crate::route_plan::{resolve_route, MethodAvailability, RouteMethod, RouteOverride};
use crate::store::{DomainSets, DomainState, Store};

pub const TPROXY_PORT: u16 = 12345;
pub const XRAY_HTTP_PORT: u16 = crate::vless::XRAY_HTTP_PORT;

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

fn direct_outbound() -> Value {
    json!({
        "tag": DIRECT_TAG,
        "protocol": "freedom",
        "settings": { "domainStrategy": "UseIP" }
    })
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

fn route_snapshot(store: &Store) -> (DomainSets, HashMap<String, DomainState>) {
    let sets = store.domain_sets().unwrap_or_default();
    let states: HashMap<String, DomainState> = store
        .domain_states()
        .unwrap_or_default()
        .into_iter()
        .map(|(key, state)| (key.trim().to_ascii_lowercase(), state))
        .collect();
    (sets, states)
}

/// Собирает доменные правила Xray из route_plan. Домены с auto и доступным
/// direct не получают правила (дефолт Xray — direct). Явные override и
/// помеченные «напрямую не открывается» получают правило выбранного способа.
fn build_domain_rules(
    sets: &DomainSets,
    states: &HashMap<String, DomainState>,
    availability: MethodAvailability,
    vpn_tag: Option<&str>,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut all: BTreeSet<String> = BTreeSet::new();
    for list in [&sets.extra, &sets.direct, &sets.vpn_only, &sets.dpi] {
        for domain in list {
            let value = domain.trim().trim_end_matches('.').to_ascii_lowercase();
            if !value.is_empty() {
                all.insert(value);
            }
        }
    }
    for domain in states.keys() {
        let value = domain.trim().trim_end_matches('.').to_ascii_lowercase();
        if !value.is_empty() {
            all.insert(value);
        }
    }
    let mut direct_rules = Vec::new();
    let mut dpi_rules = Vec::new();
    let mut vpn_rules = Vec::new();
    for domain in all {
        let resolved = resolve_route(&domain, sets, states, availability);
        let explicit = resolved.override_mode != RouteOverride::Auto;
        if !explicit && !resolved.direct_broken {
            continue;
        }
        match resolved.method {
            RouteMethod::Direct => {
                // Явный direct-override и direct-fallback после broken
                // фиксируем, чтобы desktop-пины не увели трафик в VPN.
                if let Some(rule) = normalize_rule(&domain) {
                    direct_rules.push(rule);
                }
            }
            RouteMethod::Dpi => {
                if availability.dpi {
                    if let Some(rule) = normalize_rule(&domain) {
                        dpi_rules.push(rule);
                    }
                }
            }
            RouteMethod::Vpn => {
                if availability.vpn && vpn_tag.is_some() {
                    if let Some(rule) = normalize_rule(&domain) {
                        vpn_rules.push(rule);
                    }
                }
            }
        }
    }
    (direct_rules, dpi_rules, vpn_rules)
}

fn apply_router_rules(
    store: &Store,
    config: &mut Value,
    availability: MethodAvailability,
    byedpi_port: Option<u16>,
) {
    let (sets, states) = route_snapshot(store);

    let mut outbounds = config
        .get("outbounds")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut vpn_tag: Option<String> = None;
    if availability.vpn {
        if let Some(first) = outbounds.first_mut() {
            if first
                .get("tag")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
            {
                first["tag"] = json!("vpn-out");
            }
            vpn_tag = first
                .get("tag")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    outbounds.retain(|item| {
        let tag = item.get("tag").and_then(Value::as_str).unwrap_or("");
        !matches!(tag, DIRECT_TAG | BYEDPI_TAG | DNS_TAG | BLOCK_TAG)
    });
    outbounds.push(direct_outbound());
    if availability.dpi {
        if let Some(port) = byedpi_port {
            outbounds.push(byedpi_outbound(port));
        }
    }
    outbounds.push(json!({ "tag": DNS_TAG, "protocol": "dns" }));
    outbounds.push(json!({ "tag": BLOCK_TAG, "protocol": "blackhole" }));
    config["outbounds"] = json!(outbounds);

    let (direct_rules, dpi_rules, vpn_rules) =
        build_domain_rules(&sets, &states, availability, vpn_tag.as_deref());

    let mut rules = vec![
        json!({ "type": "field", "port": 53, "outboundTag": DNS_TAG }),
        json!({ "type": "field", "ip": ["1.1.1.1/32", "8.8.8.8/32"], "outboundTag": DIRECT_TAG }),
        json!({ "type": "field", "ip": PRIVATE_IPS, "outboundTag": DIRECT_TAG }),
    ];
    if !direct_rules.is_empty() {
        rules.push(json!({
            "type": "field",
            "network": "tcp",
            "domain": direct_rules,
            "outboundTag": DIRECT_TAG
        }));
    }
    if !dpi_rules.is_empty() && availability.dpi {
        rules.push(json!({
            "type": "field",
            "network": "tcp",
            "domain": dpi_rules,
            "outboundTag": BYEDPI_TAG
        }));
    }
    if !vpn_rules.is_empty() && availability.vpn {
        if let Some(tag) = vpn_tag.as_deref() {
            rules.push(json!({
                "type": "field",
                "network": "tcp",
                "domain": vpn_rules,
                "outboundTag": tag
            }));
        }
    }
    if availability.vpn || availability.dpi {
        rules.push(json!({
            "type": "field",
            "network": "udp",
            "port": 443,
            "outboundTag": BLOCK_TAG
        }));
    }

    let mut routing = config.get("routing").cloned().unwrap_or_else(|| json!({}));
    routing["domainStrategy"] = json!("AsIs");
    let existing_rules = routing
        .get("rules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    rules.extend(existing_rules);
    routing["rules"] = json!(rules);
    // Старые leastPing-балансировщики больше не используются.
    if let Some(map) = routing.as_object_mut() {
        map.remove("balancers");
    }
    config["routing"] = routing;
    if let Some(map) = config.as_object_mut() {
        map.remove("observatory");
    }

    if config.get("dns").is_none() {
        config["dns"] = base_dns();
    }
    if config.get("log").is_none() {
        config["log"] = json!({ "loglevel": "warning" });
    }
    add_inbound(config);
}

/// Добавляет прозрачный inbound и router-правила к конфигу активного
/// desktop-профиля (pins и chain сохраняются).
pub fn augment_config(store: &Store, config: &mut Value) {
    let Some(ctx) = crate::router::context() else {
        return;
    };
    let file = ctx.file_snapshot();
    if !file.settings.gateway_requested() {
        return;
    }
    let settings = &file.settings;
    let dpi_available = settings.dpi_enabled && ctx.byedpi_port().is_some();
    let vpn_available = settings.vpn_enabled()
        && config
            .get("outbounds")
            .and_then(Value::as_array)
            .map(|items| !items.is_empty())
            .unwrap_or(false);
    apply_router_rules(
        store,
        config,
        MethodAvailability {
            vpn: vpn_available,
            dpi: dpi_available,
        },
        dpi_available.then(|| ctx.byedpi_port()).flatten(),
    );
}

/// Шлюз без VPN-профиля: весь трафик по умолчанию напрямую, DPI/override
/// домены уходят в ciadpi. Используется для DPI-only и fallback при
/// отсутствии рабочих VPN-конфигов.
pub fn build_direct_config(
    store: &Store,
    byedpi_port: Option<u16>,
    dpi_available: bool,
) -> Value {
    let mut config = json!({
        "log": { "loglevel": "warning" },
        "dns": base_dns(),
        "inbounds": transparent_inbounds(),
        "outbounds": [direct_outbound()]
    });
    let port = dpi_available.then_some(byedpi_port).flatten();
    apply_router_rules(
        store,
        &mut config,
        MethodAvailability {
            vpn: false,
            dpi: dpi_available && port.is_some(),
        },
        port,
    );
    config
}

/// VPN-конфиг для WireGuard-канала: VPN-outbound идёт в локальный wireproxy
/// (SOCKS5 25344), router-правила добавляются тем же augment-слоем.
pub fn build_wireproxy_vpn_config(
    store: &Store,
    _settings: &crate::router::state::RouterSettings,
    byedpi_port: Option<u16>,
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
    let Some(ctx) = crate::router::context() else {
        return config;
    };
    let file = ctx.file_snapshot();
    let settings = &file.settings;
    let dpi_available = settings.dpi_enabled && byedpi_port.is_some();
    apply_router_rules(
        store,
        &mut config,
        MethodAvailability {
            vpn: settings.vpn_enabled(),
            dpi: dpi_available,
        },
        dpi_available.then_some(byedpi_port).flatten(),
    );
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::DomainState;

    fn test_sets() -> DomainSets {
        DomainSets {
            extra: vec!["auto.test".into()],
            direct: vec!["direct.test".into()],
            vpn_only: vec!["vpn.test".into()],
            dpi: vec!["dpi.test".into()],
        }
    }

    #[test]
    fn domain_rules_follow_route_plan_without_hardcoded_services() {
        let sets = test_sets();
        let mut states: HashMap<String, DomainState> = HashMap::new();
        states.insert(
            "broken.test".into(),
            DomainState {
                domain: "broken.test".into(),
                direct_broken: true,
                ..DomainState::default()
            },
        );
        let both = MethodAvailability {
            vpn: true,
            dpi: true,
        };
        let (direct, dpi, vpn) = build_domain_rules(&sets, &states, both, Some("vpn-out"));
        assert!(direct.iter().any(|r| r == "domain:direct.test"));
        assert!(!direct.iter().any(|r| r == "domain:broken.test"));
        assert!(dpi.iter().any(|r| r == "domain:dpi.test"));
        assert!(dpi.iter().any(|r| r == "domain:broken.test"));
        assert!(vpn.iter().any(|r| r == "domain:vpn.test"));
        let joined = format!("{direct:?}{dpi:?}{vpn:?}").to_lowercase();
        assert!(!joined.contains("youtube"));
    }

    #[test]
    fn dpi_fallback_to_vpn_when_dpi_failed() {
        let sets = DomainSets {
            dpi: vec!["broken-dpi.test".into()],
            ..DomainSets::default()
        };
        let mut states = HashMap::new();
        states.insert(
            "broken-dpi.test".into(),
            DomainState {
                domain: "broken-dpi.test".into(),
                direct_broken: true,
                dpi_ok: Some(false),
                ..DomainState::default()
            },
        );
        let (_, dpi, vpn) = build_domain_rules(
            &sets,
            &states,
            MethodAvailability {
                vpn: true,
                dpi: true,
            },
            Some("vpn-out"),
        );
        assert!(dpi.is_empty());
        assert!(vpn.iter().any(|r| r == "domain:broken-dpi.test"));
    }

    #[test]
    fn dpi_only_config_routes_dpi_and_no_vpn() {
        let sets = DomainSets {
            dpi: vec!["onlydpi.test".into()],
            ..DomainSets::default()
        };
        let states = HashMap::new();
        let (direct, dpi, vpn) = build_domain_rules(
            &sets,
            &states,
            MethodAvailability {
                vpn: false,
                dpi: true,
            },
            None,
        );
        assert!(direct.is_empty());
        assert!(dpi.iter().any(|r| r == "domain:onlydpi.test"));
        assert!(vpn.is_empty());
        let mut cfg = json!({ "outbounds": [direct_outbound()] });
        cfg["inbounds"] = transparent_inbounds();
        let text = serde_json::to_string(&cfg).unwrap();
        assert!(text.contains("wpr-tproxy-in"));
        assert!(text.contains("12345"));
        assert!(!text.contains("youtube"));
    }
}
