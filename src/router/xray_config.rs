//! Прозрачный Xray-конфиг router-режима. Строится поверх активного
//! desktop-профиля (pins, chain, outbound) и единых доменных решений
//! `route_plan`: прямые правила формируются из override/direct_state, а не из
//! захардкоженных сервисов. Для каждой DPI-стратегии создаётся отдельный
//! outbound на свой локальный ciadpi-порт (per-domain пул стратегий).
use std::collections::{BTreeMap, BTreeSet, HashMap};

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
const DNS_TAG: &str = "dns-out";
const BLOCK_TAG: &str = "block";

pub fn byedpi_tag(strategy_id: &str) -> String {
    let clean: String = strategy_id
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    if clean.is_empty() {
        "byedpi-default".into()
    } else {
        format!("byedpi-{clean}")
    }
}

fn is_byedpi_tag(tag: &str) -> bool {
    tag == "byedpi" || tag.starts_with("byedpi-")
}

fn direct_outbound() -> Value {
    json!({
        "tag": DIRECT_TAG,
        "protocol": "freedom",
        "settings": { "domainStrategy": "UseIP" }
    })
}

fn byedpi_outbound(tag: &str, port: u16) -> Value {
    json!({
        "tag": tag,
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

fn pick_strategy(
    resolved_strategy: Option<&str>,
    dpi_ports: &HashMap<String, u16>,
    global_strategy: &str,
) -> String {
    if let Some(explicit) = resolved_strategy.map(str::trim).filter(|s| !s.is_empty()) {
        if dpi_ports.contains_key(explicit) {
            return explicit.to_string();
        }
    }
    if dpi_ports.contains_key(global_strategy) {
        return global_strategy.to_string();
    }
    dpi_ports
        .keys()
        .min()
        .cloned()
        .unwrap_or_else(|| global_strategy.to_string())
}

/// Собирает доменные правила Xray из route_plan. Домены с auto и доступным
/// direct не получают правила (дефолт Xray — direct). DPI-домены группируются
/// по выбранной/сохранённой стратегии.
fn covered_by_parent(domain: &str, emitted: &std::collections::HashSet<String>) -> bool {
    let mut current = domain.to_string();
    while let Some(index) = current.find('.') {
        current = current[index + 1..].to_string();
        if emitted.contains(&current) {
            return true;
        }
    }
    false
}

fn build_domain_rules(
    sets: &DomainSets,
    states: &HashMap<String, DomainState>,
    availability: MethodAvailability,
    vpn_tag: Option<&str>,
    dpi_ports: &HashMap<String, u16>,
    global_strategy: &str,
) -> (Vec<String>, BTreeMap<String, Vec<String>>, Vec<String>) {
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
    // Родители раньше детей: если родитель уже даёт тот же маршрут,
    // дочернее правило не нужно (xray domain: матчится по суффиксу) и не
    // будет конфликтовать с другими дочерними правилами.
    let mut ordered: Vec<String> = all.into_iter().collect();
    ordered.sort_by(|a, b| {
        let la = a.matches('.').count();
        let lb = b.matches('.').count();
        la.cmp(&lb).then_with(|| a.cmp(b))
    });

    let mut direct_rules = Vec::new();
    let mut dpi_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut vpn_rules = Vec::new();
    let mut emitted_direct: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut emitted_vpn: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut emitted_dpi: std::collections::HashSet<String> = std::collections::HashSet::new();

    for domain in ordered {
        let resolved = resolve_route(&domain, sets, states, availability);
        let explicit = resolved.override_mode != RouteOverride::Auto;
        if !explicit && !resolved.direct_broken {
            continue;
        }
        match resolved.method {
            RouteMethod::Direct => {
                if covered_by_parent(&domain, &emitted_direct) {
                    continue;
                }
                // Явный direct-override и direct-fallback после broken
                // фиксируем, чтобы desktop-пины не увели трафик в VPN.
                if let Some(rule) = normalize_rule(&domain) {
                    emitted_direct.insert(domain.clone());
                    direct_rules.push(rule);
                }
            }
            RouteMethod::Dpi => {
                if availability.dpi && !dpi_ports.is_empty() {
                    let strategy = pick_strategy(
                        resolved.dpi_strategy.as_deref(),
                        dpi_ports,
                        global_strategy,
                    );
                    let bucket = format!("{strategy}\n{domain}");
                    let _ = bucket;
                    if covered_by_parent(&domain, &emitted_dpi) {
                        continue;
                    }
                    if let Some(rule) = normalize_rule(&domain) {
                        emitted_dpi.insert(domain.clone());
                        dpi_groups.entry(strategy).or_default().push(rule);
                    }
                }
            }
            RouteMethod::Vpn => {
                if availability.vpn && vpn_tag.is_some() {
                    if covered_by_parent(&domain, &emitted_vpn) {
                        continue;
                    }
                    if let Some(rule) = normalize_rule(&domain) {
                        emitted_vpn.insert(domain.clone());
                        vpn_rules.push(rule);
                    }
                }
            }
        }
    }
    (direct_rules, dpi_groups, vpn_rules)
}

fn apply_router_rules(
    store: &Store,
    config: &mut Value,
    availability: MethodAvailability,
    dpi_ports: &HashMap<String, u16>,
    global_strategy: &str,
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
            vpn_tag = first.get("tag").and_then(Value::as_str).map(str::to_string);
        }
    }
    outbounds.retain(|item| {
        let tag = item.get("tag").and_then(Value::as_str).unwrap_or("");
        tag != DIRECT_TAG && tag != DNS_TAG && tag != BLOCK_TAG && !is_byedpi_tag(tag)
    });
    outbounds.push(direct_outbound());
    if availability.dpi && !dpi_ports.is_empty() {
        let sorted: BTreeMap<&String, &u16> = dpi_ports.iter().collect();
        for (strategy, port) in sorted {
            outbounds.push(byedpi_outbound(&byedpi_tag(strategy), *port));
        }
    }
    outbounds.push(json!({ "tag": DNS_TAG, "protocol": "dns" }));
    outbounds.push(json!({ "tag": BLOCK_TAG, "protocol": "blackhole" }));
    // Router-mode invariant: the Xray first outbound is the default route.
    // Domain rules are emitted only for explicit overrides / broken-auto
    // resolutions, so unmatched auto-direct traffic must fall back to DIRECT.
    // Keep direct first even when VPN is enabled; VPN is selected by rules.
    if let Some(pos) = outbounds
        .iter()
        .position(|item| item.get("tag").and_then(Value::as_str) == Some(DIRECT_TAG))
    {
        let direct = outbounds.remove(pos);
        outbounds.insert(0, direct);
    }
    config["outbounds"] = json!(outbounds);

    let (direct_rules, dpi_groups, vpn_rules) = build_domain_rules(
        &sets,
        &states,
        availability,
        vpn_tag.as_deref(),
        dpi_ports,
        global_strategy,
    );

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
    if availability.dpi {
        for (strategy, domains) in &dpi_groups {
            if domains.is_empty() {
                continue;
            }
            rules.push(json!({
                "type": "field",
                "network": "tcp",
                "domain": domains,
                "outboundTag": byedpi_tag(strategy)
            }));
        }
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
    let dpi_ports = ctx.byedpi_ports();
    let dpi_available = settings.dpi_enabled && !dpi_ports.is_empty();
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
        &dpi_ports,
        &settings.dpi_strategy,
    );
}

/// Шлюз без VPN-профиля: весь трафик по умолчанию напрямую, DPI/override
/// домены уходят в ciadpi. Используется для DPI-only и fallback при
/// отсутствии рабочих VPN-конфигов.
pub fn build_direct_config(
    store: &Store,
    dpi_ports: &HashMap<String, u16>,
    global_strategy: &str,
) -> Value {
    let mut config = json!({
        "log": { "loglevel": "warning" },
        "dns": base_dns(),
        "inbounds": transparent_inbounds(),
        "outbounds": [direct_outbound()]
    });
    apply_router_rules(
        store,
        &mut config,
        MethodAvailability {
            vpn: false,
            dpi: !dpi_ports.is_empty(),
        },
        dpi_ports,
        global_strategy,
    );
    config
}

/// VPN-конфиг для WireGuard-канала: VPN-outbound идёт в локальный wireproxy
/// (SOCKS5 25344), router-правила добавляются тем же augment-слоем.
pub fn build_wireproxy_vpn_config(
    store: &Store,
    settings: &crate::router::state::RouterSettings,
    dpi_ports: &HashMap<String, u16>,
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
    let dpi_available = settings.dpi_enabled && !dpi_ports.is_empty();
    apply_router_rules(
        store,
        &mut config,
        MethodAvailability {
            vpn: settings.vpn_enabled(),
            dpi: dpi_available,
        },
        dpi_ports,
        &settings.dpi_strategy,
    );
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::DomainState;

    #[test]
    fn direct_becomes_default_outbound_when_vpn_disabled() {
        let mut config = json!({
            "outbounds": [
                {"tag": "vpn-out", "protocol": "vless", "settings": {}},
                {"tag": "legacy-direct", "protocol": "freedom", "settings": {}}
            ]
        });
        apply_router_rules(
            &Store::memory(),
            &mut config,
            MethodAvailability { vpn: false, dpi: false },
            &HashMap::new(),
            "strategy-default",
        );
        let outs = config["outbounds"].as_array().unwrap();
        assert_eq!(outs[0]["tag"].as_str(), Some(DIRECT_TAG));
        assert!(outs.iter().any(|o| o["tag"] == "vpn-out"));
    }

    #[test]
    fn direct_stays_default_outbound_when_vpn_enabled() {
        let mut config = json!({
            "outbounds": [
                {"tag": "vpn-out", "protocol": "vless", "settings": {}}
            ]
        });
        apply_router_rules(
            &Store::memory(),
            &mut config,
            MethodAvailability { vpn: true, dpi: false },
            &HashMap::new(),
            "strategy-default",
        );
        let outs = config["outbounds"].as_array().unwrap();
        assert_eq!(outs[0]["tag"].as_str(), Some(DIRECT_TAG));
        assert!(outs.iter().any(|o| o["tag"] == "vpn-out"));
    }


    fn test_sets() -> DomainSets {
        DomainSets {
            extra: vec!["auto.test".into()],
            direct: vec!["direct.test".into()],
            vpn_only: vec!["vpn.test".into()],
            dpi: vec!["dpi.test".into()],
        }
    }

    fn ports(strategy: &str) -> HashMap<String, u16> {
        HashMap::from([(strategy.to_string(), 11081)])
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
        let dpi_ports = ports("strategy-default");
        let (direct, dpi, vpn) = build_domain_rules(
            &sets,
            &states,
            both,
            Some("vpn-out"),
            &dpi_ports,
            "strategy-default",
        );
        assert!(direct.iter().any(|r| r == "domain:direct.test"));
        assert!(!direct.iter().any(|r| r == "domain:broken.test"));
        let dpi_rules: Vec<&String> = dpi.values().flatten().collect();
        assert!(dpi_rules.iter().any(|r| *r == "domain:dpi.test"));
        // Авто-домен со сломанным direct, но без подтверждённого DPI при наличии VPN
        // уходит в VPN (стабильный fallback), а не в неподтверждённый DPI.
        assert!(!dpi_rules.iter().any(|r| *r == "domain:broken.test"));
        assert!(vpn.iter().any(|r| r == "domain:vpn.test"));
        assert!(vpn.iter().any(|r| r == "domain:broken.test"));
        let joined = format!("{direct:?}{dpi:?}{vpn:?}").to_lowercase();
        assert!(!joined.contains("youtube"));
    }

    #[test]
    fn dpi_rules_are_grouped_by_saved_strategy() {
        let sets = DomainSets {
            dpi: vec!["one.test".into(), "two.test".into()],
            ..DomainSets::default()
        };
        let mut states = HashMap::new();
        states.insert(
            "one.test".into(),
            DomainState {
                domain: "one.test".into(),
                direct_broken: true,
                dpi_strategy: Some("strategy-one".into()),
                ..DomainState::default()
            },
        );
        states.insert(
            "two.test".into(),
            DomainState {
                domain: "two.test".into(),
                direct_broken: true,
                dpi_strategy: Some("strategy-two".into()),
                ..DomainState::default()
            },
        );
        let dpi_ports = HashMap::from([
            ("strategy-default".to_string(), 11081),
            ("strategy-one".to_string(), 11082),
            ("strategy-two".to_string(), 11083),
        ]);
        let (_, dpi, _) = build_domain_rules(
            &sets,
            &states,
            MethodAvailability {
                vpn: true,
                dpi: true,
            },
            Some("vpn-out"),
            &dpi_ports,
            "strategy-default",
        );
        assert!(dpi["strategy-one"].contains(&"domain:one.test".to_string()));
        assert!(dpi["strategy-two"].contains(&"domain:two.test".to_string()));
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
        let dpi_ports = ports("strategy-default");
        let (_, dpi, vpn) = build_domain_rules(
            &sets,
            &states,
            MethodAvailability {
                vpn: true,
                dpi: true,
            },
            Some("vpn-out"),
            &dpi_ports,
            "strategy-default",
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
        let dpi_ports = ports("strategy-default");
        let (direct, dpi, vpn) = build_domain_rules(
            &sets,
            &states,
            MethodAvailability {
                vpn: false,
                dpi: true,
            },
            None,
            &dpi_ports,
            "strategy-default",
        );
        assert!(direct.is_empty());
        assert!(dpi["strategy-default"]
            .iter()
            .any(|r| r == "domain:onlydpi.test"));
        assert!(vpn.is_empty());
        let mut cfg = json!({ "outbounds": [direct_outbound()] });
        cfg["inbounds"] = transparent_inbounds();
        let text = serde_json::to_string(&cfg).unwrap();
        assert!(text.contains("wpr-tproxy-in"));
        assert!(text.contains("12345"));
        assert!(!text.contains("youtube"));
    }
}
