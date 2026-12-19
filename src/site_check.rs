//! Проверка доменов по единой модели (контентная проба direct → DPI → VPN)
//! и фоновая проверка новых доменов из «Недавних сайтов».
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::route_auto::{ProbeResult, ProbeSet, RouteDecision};
use crate::routing::AutoChannel;
use crate::state::{AppState, CheckEntry};
use crate::wlog;

fn visited_notify() -> &'static tokio::sync::Notify {
    static NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();
    NOTIFY.get_or_init(tokio::sync::Notify::new)
}

/// Будит планировщик автопроверки после появления новых доменов из DNS LAN.
pub fn notify_visited() {
    visited_notify().notify_one();
}

/// Нормализует имя из DNS-запроса LAN для списка посещённых сайтов:
/// только публичные доменные имена, без локальных зон и reverse-DNS.
pub fn normalize_visited_domain(raw: &str) -> Option<String> {
    let domain = crate::lists::validate_hostname(raw)?;
    if domain.ends_with(".lan")
        || domain.ends_with(".local")
        || domain.ends_with(".localhost")
        || domain.ends_with(".arpa")
        || domain.ends_with(".home")
        || domain.ends_with(".internal")
        || domain == "localhost"
    {
        return None;
    }
    Some(domain)
}

pub struct CheckOutcome {
    pub entry: CheckEntry,
    pub probes: ProbeSet,
    pub best: Option<RouteDecision>,
    pub in_auto: bool,
}

fn best_vpn(probes: &ProbeSet) -> Option<(AutoChannel, &ProbeResult)> {
    let mut items: Vec<(AutoChannel, &ProbeResult)> = Vec::new();
    if let Some(item) = probes.wireguard.as_ref().filter(|item| item.usable()) {
        items.push((AutoChannel::Wireguard, item));
    }
    if let Some(item) = probes.vless.as_ref().filter(|item| item.usable()) {
        items.push((AutoChannel::Vless, item));
    }
    items.into_iter().min_by_key(|(_, item)| item.ms)
}

pub async fn check_domain_full(st: &Arc<AppState>, domain: &str) -> CheckOutcome {
    let outcome = match crate::route_auto::check_domain_route(st, domain).await {
        Ok(outcome) => outcome,
        Err(e) => {
            wlog!("проверка {domain}: {e:#}");
            let probes = ProbeSet {
                direct: ProbeResult {
                    code: "000".to_string(),
                    ms: 0,
                    content_ok: false,
                },
                ..ProbeSet::default()
            };
            let entry = CheckEntry {
                domain: domain.to_string(),
                direct: "000".into(),
                vpn: "n/a".into(),
                zapret: "n/a".into(),
                zapret_running: false,
                zapret_supported: false,
                verdict: "blocked-everywhere".into(),
                at: chrono::Utc::now().to_rfc3339(),
            };
            let _ = st.store.insert_check(&entry);
            return CheckOutcome {
                entry,
                probes,
                best: None,
                in_auto: false,
            };
        }
    };
    let probes = outcome.probes;
    let state = outcome.state;
    let direct_ok = probes.direct.usable();
    let direct = if direct_ok {
        probes.direct.code.clone()
    } else if probes.direct.code == "000" {
        "000".to_string()
    } else {
        format!("{} (контент)", probes.direct.code)
    };
    let vpn_best = best_vpn(&probes);
    let vpn = vpn_best
        .map(|(channel, item)| {
            let name = match channel {
                AutoChannel::Wireguard => "wg",
                AutoChannel::Vless => "vless",
                AutoChannel::Direct => "direct",
            };
            format!("{name} {}", item.code)
        })
        .or_else(|| match state.last_route.as_deref() {
            Some("vpn") => Some("vpn настроен".to_string()),
            Some("dpi") => Some("dpi".to_string()),
            _ => None,
        })
        .unwrap_or_else(|| "n/a".to_string());
    let verdict = if direct_ok {
        "direct-only"
    } else if state.last_route.as_deref() == Some("dpi") {
        "dpi-helps"
    } else if state.last_route.as_deref() == Some("vpn") {
        "vpn-helps"
    } else if vpn_best.is_some() {
        "vpn-helps"
    } else {
        "blocked-everywhere"
    };

    let in_auto = st
        .domains
        .lock()
        .map(|domains| domains.extra.iter().any(|item| item == domain))
        .unwrap_or(false);
    let best = outcome.decision.clone();
    let entry = CheckEntry {
        domain: domain.to_string(),
        direct,
        vpn,
        zapret: "n/a".to_string(),
        zapret_running: false,
        zapret_supported: false,
        verdict: verdict.to_string(),
        at: chrono::Utc::now().to_rfc3339(),
    };
    if let Err(e) = st.store.insert_check(&entry) {
        wlog!("история проверок: {e:#}");
    }
    wlog!(
        "проверка {domain}: напрямую {}, маршрут {} -> {verdict}",
        entry.direct,
        state.last_route.as_deref().unwrap_or("?")
    );
    CheckOutcome {
        entry,
        probes,
        best,
        in_auto,
    }
}

pub async fn check_domain(st: &Arc<AppState>, domain: &str) -> CheckEntry {
    check_domain_full(st, domain).await.entry
}

fn valid_candidate(domain: &str) -> bool {
    normalize_visited_domain(domain).is_some()
}

async fn add_unavailable(st: &Arc<AppState>, domain: &str) {
    // Явное исключение «Напрямую» не трогаем: пользователь выбрал его сам.
    if crate::route_auto::is_direct_domain(st, domain) {
        return;
    }
    let mut added = false;
    if let Err(e) = st.mutate_domain_sets(|sets| {
        if !sets.extra.iter().any(|d| d == domain) {
            sets.extra.push(domain.to_string());
            added = true;
        }
    }) {
        wlog!("автопроверка: не удалось добавить {domain} — {e}");
        return;
    }
    if !added {
        return;
    }
    crate::router::notify_apply();
    crate::route_auto::spawn_check_one(st.clone(), domain.to_string());
    wlog!("автопроверка: {domain} недоступен напрямую, добавлен в авто-список");
    let st = st.clone();
    tokio::spawn(async move {
        if let Err(e) = crate::lists::refresh(&st).await {
            wlog!("автопроверка: обновление списков — {e}");
        }
    });
}

async fn run_cycle(st: &Arc<AppState>) {
    let settings = st.settings_snapshot();
    if !settings.auto_check_sites {
        return;
    }
    let now = chrono::Utc::now().timestamp();
    let cutoff = now - 86_400;
    let checked = st.store.checked_domains(cutoff).unwrap_or_default();
    let candidates: Vec<String> = st
        .store
        .visited(cutoff, 50)
        .unwrap_or_default()
        .into_iter()
        .filter(|row| !checked.contains(&row.domain) && valid_candidate(&row.domain))
        .map(|row| row.domain)
        .take(3)
        .collect();
    for domain in candidates {
        if let Err(e) = st.store.mark_checked(&domain, now) {
            wlog!("автопроверка: {e:#}");
        }
        let _entry = check_domain(st, &domain).await;
        let broken = st
            .store
            .domain_state(&domain)
            .ok()
            .flatten()
            .map(|state| state.direct_broken)
            .unwrap_or(false);
        if settings.auto_add_unavailable && broken {
            add_unavailable(st, &domain).await;
        }
    }
}

pub fn spawn_scheduler(st: Arc<AppState>) {
    tokio::spawn(async move {
        let notify = visited_notify();
        tokio::time::sleep(Duration::from_secs(10)).await;
        loop {
            run_cycle(&st).await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(90)) => {},
                _ = notify.notified() => {
                    tokio::time::sleep(Duration::from_secs(6)).await;
                },
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::valid_candidate;

    #[test]
    fn skips_local_and_invalid_hosts() {
        assert!(valid_candidate("example.com"));
        assert!(!valid_candidate("app.localhost"));
        assert!(!valid_candidate("printer.local"));
        assert!(!valid_candidate("panel.lan"));
        assert!(!valid_candidate("127.0.0.1"));
        assert!(!valid_candidate("bad host"));
    }
}
