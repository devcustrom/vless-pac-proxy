//! Автоматический выбор маршрута для пользовательского списка доменов.
//!
//! Раз в 10 минут (и сразу после добавления) домен проверяется напрямую,
//! через WireGuard и через VLESS. Выбирается самый быстрый рабочий путь.
//! Решения хранятся в SQLite (`wireproxy.db`, таблица `auto_routes`)
//! и переживают перезапуск. Старый `auto-routes.json` импортируется один раз.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::routing::AutoChannel;
use crate::state::AppState;
use crate::wlog;

const RECHECK_SECS: i64 = 600;
const BATCH: usize = 12;
const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
/// Новый путь должен быть быстрее текущего минимум на 20% и на 30 мс.
const HYSTERESIS_PERCENT: u64 = 80;
const HYSTERESIS_MS: u64 = 30;
const ROUTES_FILE: &str = "auto-routes.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProbeResult {
    pub code: String,
    pub ms: u64,
    /// Контентная проба: код может быть 200, но контент — заглушка/ошибка.
    #[serde(default = "default_true")]
    pub content_ok: bool,
}

fn default_true() -> bool {
    true
}

impl ProbeResult {
    fn new(code: impl Into<String>, ms: u64) -> Self {
        Self {
            code: code.into(),
            ms,
            content_ok: true,
        }
    }

    fn broken(code: impl Into<String>, ms: u64) -> Self {
        Self {
            code: code.into(),
            ms,
            content_ok: false,
        }
    }

    /// 000/403/451, 5xx и провал контентной пробы не считаем рабочим путём.
    /// 000/5xx и явные ошибки контента не считаем рабочим путем.
    /// 403/451 сами по себе считаем достижимостью сервера (не DPI-блоком):
    /// корень CDN/ресурсного домена часто отдаёт 403, а реальный контент доступен.
    pub fn usable(&self) -> bool {
        if !self.content_ok || self.code == "000" {
            return false;
        }
        match self.code.parse::<u16>() {
            Ok(code) => (200..500).contains(&code),
            Err(_) => false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProbeSet {
    pub direct: ProbeResult,
    pub wireguard: Option<ProbeResult>,
    pub vless: Option<ProbeResult>,
    pub zapret_running: bool,
    pub dpi: Option<ProbeResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteDecision {
    #[serde(rename = "route")]
    pub channel: AutoChannel,
    pub available: bool,
    pub latency_ms: u64,
    pub direct: ProbeResult,
    pub wireguard: Option<ProbeResult>,
    pub vless: Option<ProbeResult>,
    pub via_zapret: bool,
    pub checked_at: i64,
}

impl RouteDecision {
    /// Более быстрый из двух VPN-путей, даже если прямой оказался быстрее.
    pub fn fastest_vpn(&self) -> Option<AutoChannel> {
        let mut items = Vec::new();
        if let Some(probe) = self.wireguard.as_ref().filter(|probe| probe.code != "000") {
            items.push((AutoChannel::Wireguard, probe.ms));
        }
        if let Some(probe) = self.vless.as_ref().filter(|probe| probe.code != "000") {
            items.push((AutoChannel::Vless, probe.ms));
        }
        items
            .into_iter()
            .min_by_key(|(_, ms)| *ms)
            .map(|(channel, _)| channel)
    }
}

#[derive(Debug, Clone, Default)]
pub struct AutoRoutes {
    pub routes: HashMap<String, RouteDecision>,
    pub checking: HashSet<String>,
}

impl AutoRoutes {
    pub fn from_store(store: &crate::store::Store) -> Self {
        Self {
            routes: store.auto_routes().unwrap_or_default(),
            checking: HashSet::new(),
        }
    }

    pub fn decision(&self, domain: &str) -> Option<RouteDecision> {
        self.routes.get(domain).cloned()
    }
}

#[derive(Deserialize)]
struct LegacyRoutes {
    #[serde(default)]
    routes: HashMap<String, RouteDecision>,
}

/// Импортирует старый auto-routes.json в SQLite и убирает файл.
pub fn import_legacy_json(dir: &std::path::Path, store: &crate::store::Store) {
    let Ok(path) = crate::paths::in_dir(dir, ROUTES_FILE) else {
        return;
    };
    if !path.is_file() {
        return;
    }
    let already = store
        .auto_routes()
        .map(|routes| !routes.is_empty())
        .unwrap_or(false);
    if !already {
        match std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<LegacyRoutes>(&text).ok())
        {
            Some(legacy) => {
                for (domain, decision) in legacy.routes {
                    if let Err(e) = store.save_auto_route(&domain, &decision) {
                        wlog!("авто-маршрут: импорт {domain} в БД — {e:#}");
                    }
                }
            }
            None => wlog!("авто-маршрут: не удалось разобрать старый {ROUTES_FILE}"),
        }
    }
    let target = path.with_extension("json.migrated");
    let _ = std::fs::remove_file(&target);
    if let Err(e) = std::fs::rename(&path, &target) {
        wlog!("авто-маршрут: не удалось убрать старый {ROUTES_FILE} — {e:#}");
    }
}

/// Возвращает выбранный маршрут для домена из сохранённых решений.
pub fn decision_for(st: &AppState, domain: &str) -> Option<RouteDecision> {
    st.auto_routes
        .lock()
        .ok()
        .and_then(|routes| routes.decision(&domain.to_lowercase()))
}

pub fn remove_decision(st: &AppState, domain: &str) {
    let domain = domain.to_lowercase();
    st.auto_routes
        .lock()
        .map(|mut routes| routes.routes.remove(&domain))
        .ok();
    if let Err(e) = st.store.delete_auto_route(&domain) {
        wlog!("авто-маршрут: удаление {domain} из БД — {e:#}");
    }
}

/// Убирает решения для доменов, которых больше нет в авто-списке.
pub fn prune_decisions(st: &AppState) {
    let keep: HashSet<String> = auto_domains(st).into_iter().collect();
    if let Ok(mut routes) = st.auto_routes.lock() {
        routes.routes.retain(|domain, _| keep.contains(domain));
    }
    if let Err(e) = st.store.prune_auto_routes(&keep) {
        wlog!("авто-маршрут: очистка БД — {e:#}");
    }
}

pub fn auto_domains(st: &AppState) -> Vec<String> {
    st.domain_sets_snapshot().extra
}

fn direct_domains(st: &AppState) -> Vec<String> {
    st.domain_sets_snapshot().direct
}

/// Явное исключение «Напрямую» действует и на поддомены.
pub fn is_direct_domain(st: &AppState, domain: &str) -> bool {
    matches_suffix(&direct_domains(st), domain)
}

fn matches_suffix(items: &[String], domain: &str) -> bool {
    let mut current = domain.to_lowercase();
    loop {
        if items.iter().any(|item| item == &current) {
            return true;
        }
        match current.find('.') {
            Some(i) => current = current[i + 1..].to_string(),
            None => return false,
        }
    }
}

/// Проверяет домен всеми доступными путями (контентная проба).
pub async fn probe(st: &Arc<AppState>, domain: &str) -> Result<ProbeSet> {
    let domain = crate::lists::validate_hostname(domain).context("некорректный домен")?;
    let state = st
        .store
        .domain_state(&domain)
        .ok()
        .flatten()
        .unwrap_or_else(|| crate::store::DomainState {
            domain: domain.clone(),
            ..Default::default()
        });
    let url = crate::probe_util::parse_probe_url(state.probe_url.as_deref(), &domain)?;
    if let Err(e) = crate::probe_util::validate_probe_url(&url).await {
        wlog!("авто-маршрут {domain}: проверка пропущена — {e:#}");
        return Ok(ProbeSet {
            direct: ProbeResult::broken("000", 0),
            ..ProbeSet::default()
        });
    }
    Ok(probe_with_state(st, &domain, &url, &state).await)
}

async fn probe_with_state(
    st: &Arc<AppState>,
    domain: &str,
    url: &url::Url,
    state: &crate::store::DomainState,
) -> ProbeSet {
    let settings = st.settings_snapshot();
    let expect = state.probe_expect.as_deref();
    let router_active = crate::router::is_active();
    let direct_fut = async {
        let outcome = crate::probe_util::fetch_probe(url, expect, None).await;
        if outcome.ok {
            ProbeResult::new(outcome.code, outcome.ms)
        } else {
            ProbeResult::broken(outcome.code, outcome.ms)
        }
    };
    let wg_fut = async {
        if settings.wireguard_enabled && st.wg.is_running() {
            Some(measure_content(Some(crate::vless::WIREPROXY_HTTP_PORT), url, expect).await)
        } else {
            None
        }
    };
    let vless_fut = async {
        if !router_active && settings.xray_enabled && st.xr.is_running() {
            Some(measure_content(Some(crate::vless::XRAY_HTTP_PORT), url, expect).await)
        } else {
            None
        }
    };
    let (direct, wireguard, vless) = tokio::join!(direct_fut, wg_fut, vless_fut);
    let _ = domain;
    ProbeSet {
        direct,
        wireguard,
        vless,
        zapret_running: false,
        dpi: None,
    }
}

async fn measure_content(
    proxy_port: Option<u16>,
    url: &url::Url,
    expect: Option<&str>,
) -> ProbeResult {
    let proxy = proxy_port.map(|port| format!("http://127.0.0.1:{port}"));
    let outcome = crate::probe_util::fetch_probe(url, expect, proxy.as_deref()).await;
    if outcome.ok {
        ProbeResult::new(outcome.code, outcome.ms)
    } else {
        ProbeResult::broken(outcome.code, outcome.ms)
    }
}

fn probe_for(probes: &ProbeSet, channel: AutoChannel) -> Option<&ProbeResult> {
    match channel {
        AutoChannel::Direct => Some(&probes.direct),
        AutoChannel::Wireguard => probes.wireguard.as_ref(),
        AutoChannel::Vless => probes.vless.as_ref(),
    }
}

fn build_decision(
    channel: AutoChannel,
    probes: &ProbeSet,
    checked_at: i64,
    available: bool,
) -> RouteDecision {
    RouteDecision {
        channel,
        available,
        latency_ms: probe_for(probes, channel).map(|p| p.ms).unwrap_or(0),
        direct: probes.direct.clone(),
        wireguard: probes.wireguard.clone(),
        vless: probes.vless.clone(),
        via_zapret: channel == AutoChannel::Direct && probes.zapret_running,
        checked_at,
    }
}

/// Выбирает самый быстрый рабочий путь, не дёргая маршрут из-за шума.
pub fn choose(previous: Option<&RouteDecision>, probes: &ProbeSet) -> Option<RouteDecision> {
    let checked_at = chrono::Utc::now().timestamp();
    let mut candidates: Vec<(AutoChannel, u64)> = Vec::new();
    if probes.direct.usable() {
        candidates.push((AutoChannel::Direct, probes.direct.ms));
    }
    if let Some(item) = probes.wireguard.as_ref().filter(|item| item.usable()) {
        candidates.push((AutoChannel::Wireguard, item.ms));
    }
    if let Some(item) = probes.vless.as_ref().filter(|item| item.usable()) {
        candidates.push((AutoChannel::Vless, item.ms));
    }

    let Some((fastest, fastest_ms)) = candidates.iter().min_by_key(|(_, ms)| *ms).copied() else {
        return previous.map(|prev| RouteDecision {
            available: false,
            direct: probes.direct.clone(),
            wireguard: probes.wireguard.clone(),
            vless: probes.vless.clone(),
            checked_at,
            ..prev.clone()
        });
    };

    if let Some(prev) = previous {
        if let Some(item) = probe_for(probes, prev.channel) {
            if item.usable() {
                let enough_faster = fastest_ms.saturating_mul(100)
                    < item.ms.saturating_mul(HYSTERESIS_PERCENT)
                    && item.ms > fastest_ms.saturating_add(HYSTERESIS_MS);
                if !enough_faster {
                    return Some(build_decision(prev.channel, probes, checked_at, true));
                }
            }
        }
    }

    Some(build_decision(fastest, probes, checked_at, true))
}

/// Сохраняет решение с учётом предыдущего выбора.
pub fn store_decision(
    st: &Arc<AppState>,
    domain: &str,
    probes: &ProbeSet,
) -> Option<RouteDecision> {
    let domain = crate::lists::validate_hostname(domain)?;
    if !auto_domains(st).iter().any(|item| item == &domain) {
        return None;
    }
    let previous = decision_for(st, &domain);
    let decision = choose(previous.as_ref(), probes)?;
    if let Ok(mut routes) = st.auto_routes.lock() {
        routes.routes.insert(domain.clone(), decision.clone());
    }
    let dcode = &decision.direct.code;
    let dms = decision.direct.ms;
    let wcode = decision
        .wireguard
        .as_ref()
        .map(|p| p.code.as_str())
        .unwrap_or("n/a");
    let wms = decision.wireguard.as_ref().map(|p| p.ms).unwrap_or(0);
    let vcode = decision
        .vless
        .as_ref()
        .map(|p| p.code.as_str())
        .unwrap_or("n/a");
    let vms = decision.vless.as_ref().map(|p| p.ms).unwrap_or(0);
    let channel = decision.channel;
    let suffix = if decision.via_zapret { " (Zapret)" } else { "" };
    wlog!(
        "авто-маршрут {domain}: напрямую {dcode}/{dms}мс, WireGuard {wcode}/{wms}мс, \
         VLESS {vcode}/{vms}мс -> {channel:?}{suffix}"
    );
    if let Err(e) = st.store.save_auto_route(&domain, &decision) {
        wlog!("авто-маршрут: сохранение {domain} в БД — {e:#}");
    }
    Some(decision)
}

#[derive(Debug, Clone)]
pub struct DomainRouteOutcome {
    pub state: crate::store::DomainState,
    pub probes: ProbeSet,
    pub resolved: Option<crate::route_plan::ResolvedRoute>,
    pub decision: Option<RouteDecision>,
}

/// Полная проверка домена по единой модели: контентная проба direct →
/// пометка «Напрямую не открывается» → автоподбор DPI-стратегии → VPN.
pub async fn check_domain_route(
    st: &Arc<AppState>,
    domain: &str,
) -> Result<DomainRouteOutcome> {
    use crate::route_plan::{resolve_route, MethodAvailability, RouteMethod};
    let domain = crate::lists::validate_hostname(domain).context("некорректный домен")?;
    let now = chrono::Utc::now().timestamp();
    let mut state = st
        .store
        .domain_state(&domain)
        .ok()
        .flatten()
        .unwrap_or_else(|| crate::store::DomainState {
            domain: domain.clone(),
            ..Default::default()
        });

    let mut probes = ProbeSet {
        direct: ProbeResult::broken("000", 0),
        ..ProbeSet::default()
    };
    let mut url_for_dpi: Option<url::Url> = None;
    let mut probe_error: Option<String> = None;
    // Различаем «сервер реально не отвечает/заблокирован» и «проверка не
    // состоялась» (DNS временно не ответил, URL не прошёл валидацию).
    // Ошибка резолва/валидации не должна помечать домен как «напрямую не
    // открывается» и запускать DPI/VPN-обход — иначе открытые сайты уходят
    // в обход из-за разового сбоя DNS.
    let mut probe_ready = false;
    match crate::probe_util::parse_probe_url(state.probe_url.as_deref(), &domain) {
        Ok(url) => {
            let mut validated = crate::probe_util::validate_probe_url(&url).await;
            if validated.is_err() {
                tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                validated = crate::probe_util::validate_probe_url(&url).await;
            }
            match validated {
                Ok(()) => {
                    probes = probe_with_state(st, &domain, &url, &state).await;
                    url_for_dpi = Some(url);
                    probe_ready = true;
                }
                Err(error) => probe_error = Some(format!("{error:#}")),
            }
        }
        Err(error) => probe_error = Some(format!("{error:#}")),
    }
    if !probe_ready {
        state.last_checked = now;
        state.last_error = probe_error.clone();
        if let Err(error) = st.store.save_domain_state(&state) {
            wlog!("маршрут {domain}: сохранение состояния — {error:#}");
        }
        return Ok(DomainRouteOutcome {
            state,
            probes,
            resolved: None,
            decision: None,
        });
    }
    let direct_ok = probes.direct.usable();
    if !state.direct_manual {
        state.direct_broken = !direct_ok;
    }
    state.last_checked = now;
    if direct_ok {
        state.last_error = None;
    } else if let Some(error) = probe_error {
        state.last_error = Some(error);
    }

    let router_active = crate::router::is_active();
    let router_file = crate::router::context().map(|ctx| ctx.file_snapshot());
    let desktop_settings = st.settings_snapshot();
    let router_dpi_enabled = router_file
        .as_ref()
        .map(|file| file.settings.dpi_enabled)
        .unwrap_or(false);
    let desktop_dpi_enabled = !router_active
        && desktop_settings.dpi_enabled
        && crate::dpi_engine::active_port().is_some();
    let dpi_enabled = if router_active {
        router_dpi_enabled
    } else {
        desktop_dpi_enabled
    };
    if state.direct_broken && dpi_enabled {
        if let Some(url) = url_for_dpi.as_ref() {
            if router_active {
                let outcome = crate::router::probe::probe_domain(
                    &st.dir,
                    url,
                    state.probe_expect.as_deref(),
                    state.dpi_strategy.as_deref(),
                )
                .await;
                state.dpi_ok = Some(outcome.ok);
                if let Some(strategy) = outcome.strategy {
                    state.dpi_strategy = Some(strategy);
                }
                if outcome.ok {
                    probes.dpi = Some(ProbeResult::new("200", 0));
                    state.last_error = None;
                } else {
                    probes.dpi = Some(ProbeResult::broken("000", 0));
                    if let Some(error) = outcome.error {
                        state.last_error = Some(error);
                    }
                }
            } else {
                let ok = crate::dpi_engine::probe_active(url, state.probe_expect.as_deref())
                    .await
                    .unwrap_or(false);
                state.dpi_ok = Some(ok);
                if state.dpi_strategy.is_none() {
                    state.dpi_strategy = Some(desktop_settings.dpi_strategy.clone());
                }
                if ok {
                    probes.dpi = Some(ProbeResult::new("200", 0));
                    state.last_error = None;
                } else {
                    probes.dpi = Some(ProbeResult::broken("000", 0));
                    state.last_error = Some("desktop DPI-проба не прошла".into());
                }
            }
        }
    }

    let sets = st.domain_sets_snapshot();
    let mut states = st.store.domain_states().unwrap_or_default();
    states.insert(domain.clone(), state.clone());
    let vpn_available = if router_active {
        let vpn_enabled = router_file
            .as_ref()
            .map(|file| file.settings.vpn_enabled())
            .unwrap_or(false);
        let has_config = st.store.active_xray_profile().ok().flatten().is_some()
            || crate::engines::wireproxy::is_configured(&st.dir);
        vpn_enabled && has_config
    } else {
        (desktop_settings.xray_enabled && st.xr.is_running())
            || (desktop_settings.wireguard_enabled && st.wg.is_running())
    };
    let dpi_available = dpi_enabled;
    let resolved = resolve_route(
        &domain,
        &sets,
        &states,
        MethodAvailability {
            vpn: vpn_available,
            dpi: dpi_available,
        },
    );
    state.last_route = Some(resolved.method.as_str().to_string());
    if let Err(error) = st.store.save_domain_state(&state) {
        wlog!("маршрут {domain}: сохранение состояния — {error:#}");
    }
    if router_active {
        crate::router::notify_apply();
    }

    let decision = if router_active {
        match resolved.method {
            RouteMethod::Direct => Some(build_decision(
                AutoChannel::Direct,
                &probes,
                now,
                true,
            )),
            RouteMethod::Dpi => None,
            RouteMethod::Vpn => {
                let channel = probes
                    .wireguard
                    .as_ref()
                    .filter(|p| p.usable())
                    .map(|p| (AutoChannel::Wireguard, p.ms))
                    .into_iter()
                    .chain(
                        probes
                            .vless
                            .as_ref()
                            .filter(|p| p.usable())
                            .map(|p| (AutoChannel::Vless, p.ms)),
                    )
                    .min_by_key(|(_, ms)| *ms)
                    .map(|(channel, _)| channel)
                    .unwrap_or(AutoChannel::Vless);
                Some(build_decision(channel, &probes, now, true))
            }
        }
    } else {
        let previous = decision_for(st, &domain);
        choose(previous.as_ref(), &probes)
    };
    let tracked = tracked_domains(st).iter().any(|item| item == &domain);
    if tracked {
        if let Some(decision) = decision.as_ref() {
            save_resolved_decision(st, &domain, decision);
        }
    }
    Ok(DomainRouteOutcome {
        state,
        probes,
        resolved: Some(resolved),
        decision,
    })
}

pub fn tracked_domains(st: &Arc<AppState>) -> Vec<String> {
    let sets = st.domain_sets_snapshot();
    let mut out: Vec<String> = Vec::new();
    for domain in sets
        .extra
        .into_iter()
        .chain(sets.dpi)
        .chain(sets.vpn_only)
        .chain(st.store.domain_states().unwrap_or_default().into_keys())
    {
        let value = domain.trim().to_ascii_lowercase();
        if !value.is_empty() && !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

fn save_resolved_decision(
    st: &Arc<AppState>,
    domain: &str,
    decision: &RouteDecision,
) -> Option<RouteDecision> {
    if let Ok(mut routes) = st.auto_routes.lock() {
        routes.routes.insert(domain.to_string(), decision.clone());
    }
    if let Err(e) = st.store.save_auto_route(domain, decision) {
        wlog!("авто-маршрут: сохранение {domain} в БД — {e:#}");
    }
    Some(decision.clone())
}

struct CheckingGuard {
    state: Arc<AppState>,
    domain: String,
}

impl Drop for CheckingGuard {
    fn drop(&mut self) {
        if let Ok(mut routes) = self.state.auto_routes.lock() {
            routes.checking.remove(&self.domain);
        }
    }
}

/// Проверяет домен и обновляет сохранённое состояние/решение.
/// Помечает DPI-маршрут домена как деградировавший и будит быструю перепроверку.
pub fn mark_dpi_degraded(st: &Arc<AppState>, domain: &str, reason: &str) {
    let Some(domain) = crate::lists::validate_hostname(domain) else {
        return;
    };
    let mut state = st
        .store
        .domain_state(&domain)
        .ok()
        .flatten()
        .unwrap_or_else(|| crate::store::DomainState {
            domain: domain.clone(),
            ..Default::default()
        });
    if !state.direct_broken {
        return;
    }
    state.dpi_ok = Some(false);
    state.dpi_strategy = None;
    state.last_error = Some(reason.to_string());
    state.last_checked = 0;
    if let Err(e) = st.store.save_domain_state(&state) {
        crate::wlog!("dpi degrade: не удалось сохранить {domain} — {e:#}");
        return;
    }
    crate::site_check::notify_visited();
    crate::router::notify_apply();
    crate::wlog!("dpi degrade: {domain} -> перепроверка ({reason})");
}

pub async fn check_and_store(st: &Arc<AppState>, domain: &str) -> Option<RouteDecision> {
    let domain = crate::lists::validate_hostname(domain)?;
    {
        let mut routes = st.auto_routes.lock().ok()?;
        if !routes.checking.insert(domain.clone()) {
            return None;
        }
    }
    let _guard = CheckingGuard {
        state: st.clone(),
        domain: domain.clone(),
    };
    match check_domain_route(st, &domain).await {
        Ok(outcome) => {
            if let Some(decision) = outcome.decision.clone() {
                if tracked_domains(st).iter().any(|item| item == &domain) {
                    return save_resolved_decision(st, &domain, &decision);
                }
                Some(decision)
            } else {
                None
            }
        }
        Err(e) => {
            wlog!("авто-маршрут {domain}: {e:#}");
            None
        }
    }
}

fn network_enabled() -> bool {
    std::env::var_os("WPC_TEST_MODE").is_none()
}

pub fn spawn_check_one(st: Arc<AppState>, domain: String) {
    if !network_enabled() {
        return;
    }
    tokio::spawn(async move {
        check_and_store(&st, &domain).await;
    });
}

pub fn spawn_check_all(st: Arc<AppState>) {
    if !network_enabled() {
        return;
    }
    // На роутере маршруты строятся из живых domainStates, а не из выбранного
    // VPN-профиля. Полный перебор всех отслеживаемых доменов после смены
    // активного Xray-конфига только перезапускает шлюз и грузит NanoPi;
    // новые домены здесь проверяет site_check по DNS-посещениям.
    if crate::router::is_active() {
        return;
    }
    tokio::spawn(async move {
        check_all(&st).await;
    });
}

async fn check_all(st: &Arc<AppState>) {
    let direct = direct_domains(st);
    for domain in tracked_domains(st) {
        if matches_suffix(&direct, &domain) || st.pinned_profile_for(&domain).is_some() {
            continue;
        }
        check_and_store(st, &domain).await;
    }
}

async fn run_cycle(st: &Arc<AppState>) {
    let now = chrono::Utc::now().timestamp();
    let direct = direct_domains(st);
    let states = st.store.domain_states().unwrap_or_default();
    let mut pending: Vec<(String, i64)> = tracked_domains(st)
        .into_iter()
        .filter(|domain| {
            !matches_suffix(&direct, domain) && st.pinned_profile_for(domain).is_none()
        })
        .map(|domain| {
            let checked = states
                .get(&domain)
                .map(|state| state.last_checked)
                .unwrap_or(0);
            (domain, checked)
        })
        .filter(|(_, checked)| now.saturating_sub(*checked) >= RECHECK_SECS)
        .collect();
    pending.sort_by_key(|(_, checked)| *checked);
    pending.truncate(BATCH);
    for (domain, _) in pending {
        check_and_store(st, &domain).await;
    }
}

pub fn spawn_scheduler(st: Arc<AppState>) {
    // На NanoPi периодическую автопроверку новых доменов ведёт site_check
    // (по DNS-посещениям); общий route_auto-цикл нужен desktop-ядру.
    if crate::router::is_active() {
        return;
    }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        loop {
            run_cycle(&st).await;
            tokio::time::sleep(Duration::from_secs(RECHECK_SECS as u64)).await;
        }
    });
}

fn retire_legacy_lists(dir: &std::path::Path) {
    for name in ["vless-domains.txt", "wg-domains.txt"] {
        let Ok(path) = crate::paths::in_dir(dir, name) else {
            continue;
        };
        if !path.exists() {
            continue;
        }
        let target = path.with_extension("txt.migrated");
        let _ = std::fs::remove_file(&target);
        if let Err(e) = std::fs::rename(&path, &target) {
            wlog!("миграция списков: не удалось переименовать {name} — {e:#}");
        }
    }
}

fn merge_forced_lists(
    store: &crate::store::Store,
    dir: &std::path::Path,
) -> Result<Option<crate::store::DomainSets>> {
    let vless = crate::lists::read_domain_file(dir, "vless-domains.txt");
    let wg = crate::lists::read_domain_file(dir, "wg-domains.txt");
    if vless.is_empty() && wg.is_empty() {
        retire_legacy_lists(dir);
        return Ok(None);
    }
    let sets = store.mutate_domain_sets(|sets| {
        let direct = sets.direct.clone();
        for domain in vless.into_iter().chain(wg) {
            if matches_suffix(&direct, &domain) || sets.extra.iter().any(|item| item == &domain) {
                continue;
            }
            sets.extra.push(domain);
        }
    })?;
    retire_legacy_lists(dir);
    Ok(Some(sets))
}

/// Сливает старые списки «только WireGuard/VLESS» в общий авто-список.
pub fn migrate_lists(st: &Arc<AppState>) {
    let sets = match merge_forced_lists(&st.store, &st.dir) {
        Ok(Some(sets)) => sets,
        Ok(None) => return,
        Err(e) => {
            wlog!("миграция списков: {e:#}");
            return;
        }
    };
    if let Ok(mut cached) = st.domains.lock() {
        *cached = sets.clone();
    }
    prune_decisions(st);
    wlog!("миграция списков: старые списки объединены в авто-список");
}

/// Убирает из авто-списка домены, покрытые исключениями, и чинит закрепления.
pub fn reconcile_lists(st: &Arc<AppState>) {
    let current = st.domain_sets_snapshot();
    let direct = current.direct.clone();
    let mut extra = current.extra.clone();
    let mut pins = current.vpn_only.clone();
    let before_extra = extra.len();
    let before_pins = pins.len();
    extra.retain(|domain| !matches_suffix(&direct, domain));
    pins.retain(|domain| !matches_suffix(&direct, domain));
    for domain in &pins {
        if !extra.contains(domain) {
            extra.push(domain.clone());
        }
    }
    if extra.len() == before_extra && pins.len() == before_pins {
        return;
    }
    let _sets = match st.mutate_domain_sets(|sets| {
        sets.extra = extra;
        sets.vpn_only = pins;
    }) {
        Ok(sets) => sets,
        Err(e) => {
            wlog!("маршруты: не удалось обновить списки в БД — {e:#}");
            return;
        }
    };
    prune_decisions(st);
    wlog!("маршруты: списки и закрепления приведены в порядок");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(code: &str, ms: u64) -> ProbeResult {
        ProbeResult::new(code, ms)
    }

    fn set(direct: ProbeResult, wg: Option<ProbeResult>, vless: Option<ProbeResult>) -> ProbeSet {
        ProbeSet {
            direct,
            wireguard: wg,
            vless,
            zapret_running: false,
            dpi: None,
        }
    }

    #[test]
    fn chooses_fastest_working_path() {
        let probes = set(
            probe("200", 120),
            Some(probe("200", 80)),
            Some(probe("200", 200)),
        );
        let choice = choose(None, &probes).unwrap();
        assert_eq!(choice.channel, AutoChannel::Wireguard);
        assert_eq!(choice.latency_ms, 80);
    }

    #[test]
    fn ignores_server_errors_but_treats_http_403_as_reachable() {
        let probes = set(
            probe("403", 30),
            Some(probe("500", 40)),
            Some(probe("200", 90)),
        );
        let choice = choose(None, &probes).unwrap();
        // 403 is an HTTP response (server reachable), 500 is not usable.
        assert_eq!(choice.channel, AutoChannel::Direct);
    }

    #[test]
    fn keeps_previous_route_unless_much_faster() {
        let probes = set(probe("200", 100), Some(probe("200", 90)), None);
        let previous = RouteDecision {
            channel: AutoChannel::Direct,
            available: true,
            latency_ms: 100,
            direct: probe("200", 100),
            wireguard: Some(probe("200", 90)),
            vless: None,
            via_zapret: false,
            checked_at: 0,
        };
        let choice = choose(Some(&previous), &probes).unwrap();
        assert_eq!(choice.channel, AutoChannel::Direct);
    }

    #[test]
    fn switches_when_previous_route_fails() {
        let probes = set(probe("000", 0), Some(probe("200", 150)), None);
        let previous = RouteDecision {
            channel: AutoChannel::Direct,
            available: true,
            latency_ms: 100,
            direct: probe("200", 100),
            wireguard: Some(probe("200", 150)),
            vless: None,
            via_zapret: false,
            checked_at: 0,
        };
        let choice = choose(Some(&previous), &probes).unwrap();
        assert_eq!(choice.channel, AutoChannel::Wireguard);
    }

    #[test]
    fn merges_forced_lists_and_keeps_direct_exceptions() {
        let base = std::env::temp_dir().join(format!(
            "wpc-route-migrate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let list = |items: &[&str]| {
            items
                .iter()
                .map(|item| item.to_string())
                .collect::<Vec<_>>()
        };
        crate::lists::write_domain_file(&base, "extra-domains.txt", &list(&["example.com"]))
            .unwrap();
        crate::lists::write_domain_file(
            &base,
            "vless-domains.txt",
            &list(&["vless.test", "example.com"]),
        )
        .unwrap();
        crate::lists::write_domain_file(&base, "wg-domains.txt", &list(&["wg.test", "lan.test"]))
            .unwrap();
        crate::lists::write_domain_file(&base, "direct-domains.txt", &list(&["lan.test"])).unwrap();

        let store = crate::store::Store::open(&base).unwrap();
        // Старые файлы импортируются до вызова merge; в тесте заносим их в БД.
        store
            .replace_domain_sets(&crate::store::DomainSets {
                extra: list(&["example.com"]),
                direct: list(&["lan.test"]),
                vpn_only: Vec::new(),
                dpi: Vec::new(),
            })
            .unwrap();
        let sets = merge_forced_lists(&store, &base).unwrap().unwrap();
        assert_eq!(sets.extra, vec!["example.com", "vless.test", "wg.test"]);
        assert!(!base.join("vless-domains.txt").exists());
        assert!(!base.join("wg-domains.txt").exists());
        assert!(base.join("vless-domains.txt.migrated").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
