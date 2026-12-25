//! Проверка доменов по единой модели (контентная проба direct → DPI → VPN)
//! и фоновая проверка новых доменов из «Недавних сайтов».
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// Домен для автопроверки: используем фактический наблюдаемый хост.
/// Не схлопываем поддомены в apex: apex может открываться напрямую, а
/// конкретный поддомен быть заблокирован (и наоборот). Любой домен —
/// обычная запись с собственной контентной пробой и маршрутом.
pub fn check_domain_for_auto(raw: &str) -> Option<String> {
    normalize_visited_domain(raw)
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
    if !crate::router::is_active() {
        crate::route_auto::spawn_check_one(st.clone(), domain.to_string());
    }
    wlog!("автопроверка: {domain} недоступен напрямую, добавлен в авто-список");
    if !crate::router::is_active() {
        let st = st.clone();
        tokio::spawn(async move {
            if let Err(e) = crate::lists::refresh(&st).await {
                wlog!("автопроверка: обновление списков — {e}");
            }
        });
    }
}

async fn run_cycle(st: &Arc<AppState>) {
    let settings = st.settings_snapshot();
    if !settings.auto_check_sites {
        return;
    }
    let now = chrono::Utc::now().timestamp();
    let cutoff = now - 86_400;
    let checked = st.store.checked_domains(cutoff).unwrap_or_default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut candidates: Vec<String> = Vec::new();
    for row in st.store.visited(cutoff, 300).unwrap_or_default() {
        let Some(domain) = check_domain_for_auto(&row.domain) else {
            continue;
        };
        if checked.contains(&domain) || !seen.insert(domain.clone()) {
            continue;
        }
        if crate::route_auto::is_direct_domain(st, &domain) {
            continue;
        }
        candidates.push(domain);
        if candidates.len() >= 2 {
            break;
        }
    }

    // Домены, которым нужен быстрый повторный подбор DPI/маршрута:
    // direct_broken, но DPI не подтверждён (или был сброшен деградацией).
    if candidates.len() < 4 {
        let states = st.store.domain_states().unwrap_or_default();
        let mut degraded: Vec<(String, i64)> = states
            .into_iter()
            .filter_map(|(domain, state)| {
                let domain = check_domain_for_auto(&domain)?;
                if seen.contains(&domain) || crate::route_auto::is_direct_domain(st, &domain) {
                    return None;
                }
                if !state.direct_broken {
                    return None;
                }
                let age = now.saturating_sub(state.last_checked);
                let cooldown = match state.dpi_ok {
                    Some(false) => 45,  // деградация: перепробовать быстро
                    Some(true) => 600,  // DPI работал, но периодически подтверждаем
                    None => 120,        // DPI ещё не подтверждён
                };
                if age < cooldown {
                    return None;
                }
                Some((domain, state.last_checked))
            })
            .collect();
        degraded.sort_by_key(|(_, checked_at)| *checked_at);
        for (domain, _) in degraded {
            if seen.insert(domain.clone()) {
                candidates.push(domain);
                if candidates.len() >= 4 {
                    break;
                }
            }
        }
    }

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
        tokio::time::sleep(Duration::from_secs(15)).await;
        loop {
            run_cycle(&st).await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(60)) => {},
                _ = notify.notified() => {
                    // Не даём потоку новых DNS-запросов крутить проверку
                    // непрерывно: не чаще одного цикла в 20 секунд.
                    tokio::time::sleep(Duration::from_secs(20)).await;
                },
            }
        }
    });
}

static REPAIRING: AtomicBool = AtomicBool::new(false);

/// Флаг на время одноразовой починки: watcher не перезапускает шлюз на
/// каждое исправленное состояние, а делает один apply в конце.
pub fn set_repairing(value: bool) {
    REPAIRING.store(value, Ordering::SeqCst);
}

pub fn repair_in_progress() -> bool {
    REPAIRING.load(Ordering::SeqCst)
}

/// Ошибка резолва/валидации в сохранённом состоянии означает, что проба
/// тогда не состоялась; такие ложные пометки снимаем без сетевого запроса.
fn stale_probe_error(error: &str) -> bool {
    let lower = error.to_lowercase();
    [
        "разрешить",
        "разрешается",
        "запрещён",
        "некорректн",
        "url пробы",
        "не удалось получить",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// Одноразовая починка данных, накопленных старой автопроверкой NanoPi:
/// раньше проверялись сотни случайных поддоменов (1-courier.push.apple.com,
/// ...fbcdn.net и т.п.), а любой сбой DNS/валидации/403 пометил домен
/// «напрямую не открывается» и добавил его в авто-список. Здесь удаляем
/// автоматические состояния поддоменов (авто-проверка теперь сворачивает их
/// к registrable-домену), снимаем пометки с ошибками резолва и перепроверяем
/// оставшиеся базовые домены быстрой direct-пробой: если прямой ответ
/// рабочий — снимаем пометку и убираем домен из авто-списка.
pub async fn repair_legacy_probe_data(st: &Arc<AppState>, dir: &std::path::Path) {
    let marker = dir.join(".probe-repair-v2");
    if marker.exists() {
        return;
    }
    let now = chrono::Utc::now().timestamp();
    let states = st.store.domain_states().unwrap_or_default();
    let mut clear_domains: HashSet<String> = HashSet::new();
    let mut suspects: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    let mut reset_now = 0usize;
    for (domain, state) in &states {
        if state.direct_manual {
            continue;
        }
        let base = check_domain_for_auto(domain).unwrap_or_default();
        if base != *domain {
            let _ = st.store.delete_domain_state(domain);
            clear_domains.insert(domain.clone());
            continue;
        }
        if !state.direct_broken {
            continue;
        }
        let err = state.last_error.as_deref().unwrap_or("");
        if stale_probe_error(err) {
            let mut fixed = state.clone();
            fixed.direct_broken = false;
            fixed.dpi_strategy = None;
            fixed.dpi_ok = None;
            fixed.last_route = None;
            fixed.last_error = None;
            fixed.last_checked = now;
            if fixed.domain.is_empty() {
                fixed.domain = domain.clone();
            }
            if st.store.save_domain_state(&fixed).is_ok() {
                clear_domains.insert(domain.clone());
                reset_now += 1;
            }
            continue;
        }
        suspects.push((
            domain.clone(),
            state.probe_url.clone(),
            state.probe_expect.clone(),
        ));
    }
    let total = suspects.len() + reset_now;
    let mut fixed_probe = 0usize;
    const CHUNK: usize = 4;
    for chunk in suspects.chunks(CHUNK) {
        let mut futs = Vec::with_capacity(chunk.len());
        for (domain, probe_url, probe_expect) in chunk {
            let domain = domain.clone();
            let probe_url = probe_url.clone();
            let probe_expect = probe_expect.clone();
            futs.push(async move {
                let url = match crate::probe_util::parse_probe_url(probe_url.as_deref(), &domain) {
                    Ok(url) => url,
                    Err(_) => return Some(domain),
                };
                if crate::probe_util::validate_probe_url(&url).await.is_err() {
                    return Some(domain);
                }
                let outcome =
                    crate::probe_util::fetch_probe(&url, probe_expect.as_deref(), None).await;
                if outcome.ok {
                    Some(domain)
                } else {
                    None
                }
            });
        }
        for result in futures_util::future::join_all(futs).await {
            let Some(domain) = result else { continue };
            let Some(mut state) = st.store.domain_state(&domain).ok().flatten() else {
                continue;
            };
            if state.direct_manual {
                continue;
            }
            state.direct_broken = false;
            state.dpi_strategy = None;
            state.dpi_ok = None;
            state.last_route = None;
            state.last_error = None;
            state.last_checked = now;
            if let Err(error) = st.store.save_domain_state(&state) {
                wlog!("починка проб {domain}: {error:#}");
                continue;
            }
            clear_domains.insert(domain);
            fixed_probe += 1;
        }
    }
    let fixed = reset_now + fixed_probe;
    let mut removed_extra = 0usize;
    if let Ok(sets) = st.mutate_domain_sets(|sets| {
        let before = sets.extra.len();
        let manual: HashSet<String> = sets
            .vpn_only
            .iter()
            .chain(sets.direct.iter())
            .map(|d| d.trim().to_ascii_lowercase())
            .collect();
        sets.extra.retain(|item| {
            let value = item.trim().to_ascii_lowercase();
            if manual.contains(&value) {
                return true;
            }
            let base = check_domain_for_auto(&value).unwrap_or_default();
            if base != value {
                return false;
            }
            !clear_domains.contains(&value)
        });
        removed_extra = before - sets.extra.len();
    }) {
        wlog!(
            "починка проб: проверено базовых {total}, снята ложная пометка у {fixed} (без сети {reset_now}, пробой {fixed_probe}), удалено записей авто-списка {removed_extra}, поддоменов очищено {}",
            clear_domains.len().saturating_sub(fixed)
        );
        let _ = sets;
    }
    let _ = std::fs::write(&marker, "1");
    crate::router::notify_apply();
}

#[cfg(test)]
mod tests {
    use super::{check_domain_for_auto, valid_candidate};

    #[test]
    fn keeps_actual_host_for_auto_check() {
        // Не схлопываем в apex: поддомен может быть заблокирован при здоровом apex.
        assert_eq!(
            check_domain_for_auto("rr1---sn-jp4gv8pxnxup-n8me.googlevideo.com").as_deref(),
            Some("rr1---sn-jp4gv8pxnxup-n8me.googlevideo.com")
        );
        assert_eq!(
            check_domain_for_auto("5a16a20b3dfd6f8d.ibw3l76oxijv.opentunnel.xyz").as_deref(),
            Some("5a16a20b3dfd6f8d.ibw3l76oxijv.opentunnel.xyz")
        );
        assert_eq!(
            check_domain_for_auto("api.t-bank-app.ru").as_deref(),
            Some("api.t-bank-app.ru")
        );
        assert_eq!(check_domain_for_auto("panel.lan"), None);
    }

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
