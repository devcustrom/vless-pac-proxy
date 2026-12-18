//! Router-gateway: ByeDPI (ciadpi), nftables REDIRECT, DNS local-домен,
//! dnsmasq addnhosts и согласование с движками desktop-ядра.
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::Serialize;
use tokio::process::{Child, Command};

use crate::route_plan::{resolve_route, MethodAvailability, RouteMethod};
use crate::state::AppState;

use super::engines::{bin_dir, ensure_ciadpi};
use super::state::RouterFileState;
use super::xray_config;
use super::RouterContext;

const BYEDPI_DEFAULT_PORT: u16 = 11081;

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatus {
    pub gateway_active: bool,
    pub xray_running: bool,
    pub byedpi_running: bool,
    pub tgws_running: bool,
    pub byedpi_port: u16,
    /// strategy id -> локальный порт ciadpi (per-domain пул стратегий).
    #[serde(default)]
    pub byedpi_ports: HashMap<String, u16>,
    pub tgws_port: u16,
    pub tproxy_port: u16,
    pub local_ip: String,
    pub lan_if: String,
    pub last_error: Option<String>,
}

impl RouterContext {
    pub fn byedpi_ports(&self) -> HashMap<String, u16> {
        self.status
            .lock()
            .map(|s| s.byedpi_ports.clone())
            .unwrap_or_default()
    }

    pub fn byedpi_port(&self) -> Option<u16> {
        let port = self
            .status
            .lock()
            .map(|s| s.byedpi_port)
            .unwrap_or(0);
        (port > 0).then_some(port)
    }

    pub fn byedpi_port_for(&self, strategy: Option<&str>) -> Option<u16> {
        let status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(id) = strategy {
            if let Some(port) = status.byedpi_ports.get(id) {
                return (*port > 0).then_some(*port);
            }
        }
        if status.byedpi_port > 0 {
            Some(status.byedpi_port)
        } else {
            status
                .byedpi_ports
                .values()
                .copied()
                .filter(|p| *p > 0)
                .min()
        }
    }
}

fn candidate_domains(
    sets: &crate::store::DomainSets,
    states: &HashMap<String, crate::store::DomainState>,
) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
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
    all
}

/// Набор стратегий, которые нужны работающему шлюзу: глобальный fallback +
/// сохранённые стратегии DPI-доменов (не более 6 процессов на NanoPi).
fn dpi_strategies_needed(st: &Arc<AppState>, file: &RouterFileState) -> Vec<String> {
    let global = file.settings.dpi_strategy.trim().to_string();
    let mut out: Vec<String> = Vec::new();
    let mut push = |id: String, out: &mut Vec<String>| {
        let value = id.trim().to_string();
        if !value.is_empty() && !out.iter().any(|item| item == &value) {
            out.push(value);
        }
    };
    if !global.is_empty() {
        push(global.clone(), &mut out);
    }
    let sets = st.store.domain_sets().unwrap_or_default();
    let states: HashMap<String, crate::store::DomainState> = st
        .store
        .domain_states()
        .unwrap_or_default()
        .into_iter()
        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value))
        .collect();
    for domain in candidate_domains(&sets, &states) {
        if out.len() >= 6 {
            break;
        }
        let resolved = resolve_route(
            &domain,
            &sets,
            &states,
            MethodAvailability {
                vpn: true,
                dpi: true,
            },
        );
        if resolved.method != RouteMethod::Dpi {
            continue;
        }
        if let Some(strategy) = resolved.dpi_strategy {
            push(strategy, &mut out);
        }
    }
    out
}

/// Применяет router-настройки и текущее состояние desktop-ядра.
pub async fn apply(ctx: &Arc<RouterContext>, st: &Arc<AppState>) -> Result<()> {
    let _apply_guard = ctx.apply_lock.lock().await;
    let file = ctx.file_snapshot();
    let settings = file.settings.clone();
    let desktop = st.settings_snapshot();
    crate::logging::log("router: применяю настройки шлюза…");

    let skip_firewall = std::env::var_os("WPR_SKIP_FIREWALL").is_some();
    // 1) Останавливаем прежний ByeDPI и снимаем firewall/alias.
    stop_byedpi(&ctx.byedpi).await;
    cleanup_stale_ciadpi(&ctx.data_dir);
    let (local_ip, lan_if) = {
        let status = ctx.status.lock().unwrap_or_else(|e| e.into_inner());
        (status.local_ip.clone(), status.lan_if.clone())
    };
    if !skip_firewall {
        cleanup_firewall(&local_ip, &lan_if).await;
    }
    {
        let mut status = ctx.status.lock().unwrap_or_else(|e| e.into_inner());
        status.byedpi_running = false;
        status.byedpi_port = 0;
        status.byedpi_ports.clear();
        status.gateway_active = false;
        status.last_error = None;
    }

    let mut errors: Vec<String> = Vec::new();
    let vpn_enabled = settings.vpn_enabled();
    let dpi_enabled = settings.dpi_enabled;
    let gateway_requested = settings.gateway_requested();

    let mut byedpi_ports: HashMap<String, u16> = HashMap::new();
    if dpi_enabled {
        let strategies = dpi_strategies_needed(st, &file);
        let mut next_port = BYEDPI_DEFAULT_PORT;
        let mut children: Vec<(String, Child)> = Vec::new();
        for strategy in strategies {
            match start_byedpi(&ctx.data_dir, &file, &strategy, next_port).await {
                Ok((child, port)) => {
                    next_port = port.saturating_add(1);
                    byedpi_ports.insert(strategy.clone(), port);
                    children.push((strategy, child));
                }
                Err(error) => {
                    let message = format!("ByeDPI ({strategy}): {error:#}");
                    crate::logging::log(&message);
                    errors.push(message);
                }
            }
        }
        *ctx.byedpi.lock().await = children;
    }
    {
        let mut status = ctx.status.lock().unwrap_or_else(|e| e.into_inner());
        status.byedpi_running = !byedpi_ports.is_empty();
        status.byedpi_port = byedpi_ports
            .get(&file.settings.dpi_strategy)
            .copied()
            .or_else(|| byedpi_ports.values().copied().min())
            .unwrap_or(0);
        status.byedpi_ports = byedpi_ports.clone();
    }

    // 2) Конфиг Xray и запуск движка. Единая модель: VPN и DPI — независимые
    // способы; маршрут по домену решает route_plan. Если VPN включён, но
    // рабочего профиля нет — fallback на direct/DPI.
    let mut gateway_allowed = gateway_requested;
    if gateway_requested {
        let mut vpn_applied = false;
        if vpn_enabled {
            match apply_vpn_config(ctx, st, &settings).await {
                Ok(true) => vpn_applied = true,
                Ok(false) => {}
                Err(error) => {
                    let message = format!("VPN недоступен — fallback direct/DPI: {error:#}");
                    crate::logging::log(&message);
                    errors.push(message);
                }
            }
        }
        if !vpn_applied {
            if let Err(error) =
                apply_direct_config(ctx, st, dpi_enabled && !byedpi_ports.is_empty()).await
            {
                let message = format!("Xray direct/DPI: {error:#}");
                crate::logging::log(&message);
                errors.push(message);
                gateway_allowed = false;
            }
        }
    } else if let Err(error) = restore_desktop_config(st).await {
        let message = format!("Xray: восстановление конфига — {error:#}");
        crate::logging::log(&message);
        errors.push(message);
    }

    // Ждём, пока движок поднимется (или упадёт).
    let xray_should_run = gateway_requested || desktop.xray_enabled;
    let xray_running = if xray_should_run {
        let port_ok = wait_xray_ready(&ctx.data_dir).await;
        port_ok && st.xr.is_running()
    } else {
        false
    };
    // Шлюз направляет LAN только если Xray реально поднялся.
    let gateway_active = gateway_allowed && gateway_requested && xray_running;

    // 3) Firewall + DNS локальных доменов.
    let local_ip = settings.effective_local_ip();
    let lan_if = safe_ifname(&settings.lan_if);
    let domain_names: Vec<String> = st
        .local_domains
        .lock()
        .map(|list| {
            list.iter()
                .map(|item| item.domain.trim().to_lowercase())
                .filter(|domain| !domain.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let nft_active = gateway_requested || desktop.telegram_enabled || !domain_names.is_empty();
    let mut nft_installed = false;
    if nft_active {
        {
            let dns_config = crate::router::dns_config();
            let mut dns = dns_config.write().await;
            dns.local_domains = domain_names.clone();
            dns.local_ip = local_ip.parse::<Ipv4Addr>().ok();
        }
        if skip_firewall {
            nft_installed = true;
        } else {
            let alias_added = local_ip.parse::<Ipv4Addr>().is_ok()
                && local_ip != settings.lan_ip.trim()
                && !lan_if.is_empty();
            if alias_added {
                let cidr = format!("{local_ip}/32");
                let _ = Command::new("ip")
                    .args(["addr", "replace", &cidr, "dev", &lan_if])
                    .output()
                    .await;
            }
            match setup_firewall(&lan_if, &local_ip, gateway_active, alias_added).await {
                Ok(()) => nft_installed = true,
                Err(error) => {
                    let message = format!("nftables: {error:#}");
                    crate::logging::log(&message);
                    errors.push(message);
                }
            }
        }
    } else {
        let dns_config = crate::router::dns_config();
        let mut dns = dns_config.write().await;
        *dns = super::dns::DnsConfig::default();
    }
    if !skip_firewall {
    if let Err(error) = if nft_active {
        sync_dnsmasq_hosts(&ctx.data_dir, &domain_names, Some(&local_ip)).await
    } else {
        sync_dnsmasq_hosts(&ctx.data_dir, &[], None).await
    } {
        let message = format!("dnsmasq: {error:#}");
        crate::logging::log(&message);
        errors.push(message);
    }
    }

    // 4) Статус.
    let tg = crate::telegram::status::status_json(st);
    let tg_running = tg.get("running").and_then(|v| v.as_bool()).unwrap_or(false);
    let tg_port = tg.get("port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
    let last_error = if errors.is_empty() {
        None
    } else {
        Some(errors.join("; "))
    };
    {
        let mut status = ctx.status.lock().unwrap_or_else(|e| e.into_inner());
        status.gateway_active = gateway_active && nft_installed;
        status.xray_running = xray_running;
        status.tgws_running = tg_running;
        status.tgws_port = tg_port;
        status.tproxy_port = xray_config::TPROXY_PORT;
        status.local_ip = local_ip;
        status.lan_if = lan_if;
        status.last_error = last_error.clone();
    }
    if let Some(error) = last_error {
        crate::logging::log(format!("router: применено с ошибками: {error}"));
    } else {
        crate::logging::log("router: настройки применены");
    }
    Ok(())
}

async fn apply_vpn_config(
    ctx: &Arc<RouterContext>,
    st: &Arc<AppState>,
    settings: &super::state::RouterSettings,
) -> Result<bool> {
    let _ = ctx;
    let active_xray = st
        .store
        .active_xray_profile()
        .context("чтение активного Xray-профиля")?;
    if active_xray.is_some() {
        crate::vless::configs::materialize_active(&st.store, &st.dir)
            .context("сборка Xray-конфига активного профиля")?;
        if !st.dir.join("xray-config.json").is_file() {
            bail!("xray-config.json не создан");
        }
        let _ = st.xr.restart_and_wait().await;
        return Ok(true);
    }
    // Fallback: активный WireGuard через локальный wireproxy (SOCKS5).
    if crate::engines::wireproxy::is_configured(&st.dir) {
        let _ = crate::engines::wg_configs::materialize_active(&st.store, &st.dir);
        if !crate::engines::wireproxy::prepare(&st.dir) {
            bail!("wireproxy.conf не подготовлен");
        }
        if crate::engines::find_engine(crate::engines::EngineKind::Wireproxy).is_none()
            && !st.dir.join(crate::engines::EngineKind::Wireproxy.exe_name()).is_file()
        {
            bail!("движок wireproxy ещё не установлен");
        }
        if !st.wg.restart_and_wait().await {
            bail!("wireproxy не запустился");
        }
        let config =
            xray_config::build_wireproxy_vpn_config(&st.store, settings, &ctx.byedpi_ports());
        write_xray_config(&st.dir, &config)?;
        let _ = st.xr.restart_and_wait().await;
        return Ok(true);
    }
    bail!("не выбран активный VPN-профиль (добавьте и активируйте Xray-конфиг на вкладке «Каналы»)")
}

async fn apply_direct_config(
    ctx: &Arc<RouterContext>,
    st: &Arc<AppState>,
    dpi_available: bool,
) -> Result<()> {
    let file = ctx.file_snapshot();
    let ports = if dpi_available {
        ctx.byedpi_ports()
    } else {
        HashMap::new()
    };
    let config = xray_config::build_direct_config(&st.store, &ports, &file.settings.dpi_strategy);
    write_xray_config(&st.dir, &config)?;
    let _ = st.xr.restart_and_wait().await;
    Ok(())
}

async fn restore_desktop_config(st: &Arc<AppState>) -> Result<()> {
    crate::vless::configs::materialize_active(&st.store, &st.dir)
        .context("materialize_active")?;
    if st.settings_snapshot().xray_enabled
        && crate::engines::xray::has_config(&st.dir)
    {
        let _ = st.xr.restart_and_wait().await;
    } else {
        st.xr.stop();
    }
    Ok(())
}


fn write_xray_config(dir: &Path, config: &serde_json::Value) -> Result<()> {
    let target = crate::paths::in_dir(dir, "xray-config.json")?;
    let tmp = dir.join("xray-config.json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(config)?)?;
    if target.exists() {
        let _ = fs::remove_file(&target);
    }
    fs::rename(&tmp, &target)?;
    Ok(())
}

async fn wait_xray_ready(dir: &Path) -> bool {
    // Даём движку время обработать restart и поднять HTTP-порт.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let _ = dir;
    for _ in 0..35 {
        if tokio::net::TcpStream::connect(("127.0.0.1", xray_config::XRAY_HTTP_PORT))
            .await
            .is_ok()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

async fn start_byedpi(
    data_dir: &Path,
    file: &RouterFileState,
    strategy: &str,
    preferred_port: u16,
) -> Result<(Child, u16)> {
    ensure_ciadpi(data_dir).await?;
    let port = pick_free_port(preferred_port);
    let tokens = super::strategies::args_for(file, strategy);
    let log = open_log(data_dir, "byedpi.log")?;
    crate::logging::log(format!(
        "router: запускаю ciadpi :{port} стратегия {strategy}"
    ));
    let mut cmd = Command::new("./ciadpi");
    cmd.current_dir(bin_dir(data_dir))
        .arg("--ip")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        // На роутере нет IPv6 default route, а ciadpi по умолчанию биндит
        // исходящие на ::. Явный IPv4-bind (-I 0.0.0.0) заставляет резолвить
        // и подключаться по IPv4, иначе доменные запросы падают/висят.
        .arg("-I")
        .arg("0.0.0.0")
        .arg("-x")
        .arg("0")
        .args(&tokens)
        .stdout(std::process::Stdio::from(log.try_clone()?))
        .stderr(std::process::Stdio::from(log))
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().context("не удалось запустить ciadpi")?;
    if !wait_tcp(&mut child, "127.0.0.1", port, 3000).await {
        let _ = child.kill().await;
        bail!("ciadpi не открыл порт {port}");
    }
    Ok((child, port))
}

async fn stop_byedpi(slot: &tokio::sync::Mutex<Vec<(String, Child)>>) {
    let children = {
        let mut guard = slot.lock().await;
        std::mem::take(&mut *guard)
    };
    for (_strategy, mut child) in children {
        let alive = matches!(child.try_wait(), Ok(None));
        #[cfg(unix)]
        if alive {
            if let Some(pid) = child.id() {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
        }
        if alive {
            let _ = child.kill().await;
        }
        let _ = child.wait().await;
    }
}

fn open_log(data_dir: &Path, name: &str) -> Result<File> {
    let dir = data_dir.join("logs");
    fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    Ok(file)
}

fn safe_ifname(name: &str) -> String {
    let trimmed = name.trim();
    if !trimmed.is_empty()
        && trimmed.len() <= 15
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        trimmed.to_string()
    } else {
        "br-lan".into()
    }
}

fn pick_free_port(preferred: u16) -> u16 {
    for port in preferred..=preferred.saturating_add(20) {
        if TcpListener::bind(("0.0.0.0", port)).is_ok() {
            return port;
        }
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    preferred
}

async fn wait_tcp(child: &mut Child, host: &str, port: u16, timeout_ms: u64) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return false;
        }
        if tokio::net::TcpStream::connect((host, port)).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

async fn cleanup_firewall(local_ip: &str, lan_if: &str) {
    let _ = Command::new("nft")
        .args(["delete", "table", "ip", "wpr"])
        .output()
        .await;
    // Older versions used TPROXY policy routing; always remove it.
    let _ = Command::new("ip")
        .args(["rule", "del", "fwmark", "1", "table", "100"])
        .output()
        .await;
    let _ = Command::new("ip")
        .args(["route", "flush", "table", "100"])
        .output()
        .await;
    if let (Ok(ip), false) = (local_ip.parse::<Ipv4Addr>(), lan_if.is_empty()) {
        let cidr = format!("{ip}/32");
        let iface = safe_ifname(lan_if);
        let _ = Command::new("ip")
            .args(["addr", "del", &cidr, "dev", &iface])
            .output()
            .await;
    }
}

async fn setup_firewall(
    lan_if: &str,
    local_ip: &str,
    gateway_active: bool,
    alias_added: bool,
) -> Result<()> {
    if lan_if.is_empty() {
        bail!("пустое имя LAN-интерфейса");
    }
    let _ = Command::new("sysctl")
        .args(["-w", "net.ipv4.ip_forward=1"])
        .output()
        .await;
    let lan_if = safe_ifname(lan_if);
    let local_ip = local_ip
        .parse::<Ipv4Addr>()
        .map(|ip| ip.to_string())
        .unwrap_or_else(|_| "192.168.2.254".into());
    let mut script = String::new();
    script.push_str("table ip wpr {\n");
    script.push_str("  chain prerouting_nat {\n");
    script.push_str("    type nat hook prerouting priority dstnat; policy accept;\n");
    script.push_str(&format!(
        "    iifname \"{lan_if}\" udp dport 53 redirect to :{}\n",
        super::dns::DNS_PORT
    ));
    script.push_str(&format!(
        "    iifname \"{lan_if}\" tcp dport 53 redirect to :{}\n",
        super::dns::DNS_PORT
    ));
    if alias_added {
        script.push_str(&format!(
            "    iifname \"{lan_if}\" ip daddr {local_ip} tcp dport 80 redirect to :{}\n",
            super::lan_page::LOCAL_DOMAINS_PORT
        ));
    }
    if gateway_active {
        script.push_str(&format!(
            "    iifname \"{lan_if}\" ip daddr {{ 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 127.0.0.0/8, 169.254.0.0/16 }} return\n"
        ));
        script.push_str(&format!(
            "    iifname \"{lan_if}\" meta l4proto tcp redirect to :{}\n",
            xray_config::TPROXY_PORT
        ));
    }
    script.push_str("  }\n");
    script.push_str("  chain prerouting {\n");
    script.push_str("    type filter hook prerouting priority filter; policy accept;\n");
    script.push_str(&format!(
        "    iifname \"{lan_if}\" ip daddr {{ 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 127.0.0.0/8, 169.254.0.0/16 }} return\n"
    ));
    if gateway_active {
        script.push_str(&format!(
            "    iifname \"{lan_if}\" udp dport 443 reject\n"
        ));
    }
    script.push_str("  }\n}\n");
    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("не удалось запустить nft")?;
    if let Some(mut stdin) = child.stdin.take() {
        use tokio::io::AsyncWriteExt;
        stdin.write_all(script.as_bytes()).await?;
    }
    let output = child.wait_with_output().await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        bail!("nft {} {}", stdout.trim(), stderr.trim());
    }
    Ok(())
}

async fn sync_dnsmasq_hosts(
    data_dir: &Path,
    domains: &[String],
    ip: Option<&str>,
) -> Result<()> {
    #[cfg(not(unix))]
    {
        let _ = (data_dir, domains, ip);
        Ok(())
    }
    #[cfg(unix)]
    {
        let is_prod = data_dir == Path::new("/opt/wireproxy-router");
        let test_sync = std::env::var_os("WPR_TEST_DNSMASQ").is_some();
        if !is_prod && !test_sync {
            return Ok(());
        }
        let hosts_path = data_dir.join("dnsmasq-hosts");
        let hosts_path_str = hosts_path.to_string_lossy().to_string();
        let desired = match ip {
            Some(ip) if ip.trim().parse::<Ipv4Addr>().is_ok() => {
                let ip = ip.trim();
                let mut lines = String::new();
                for domain in domains {
                    let domain = domain.trim().to_lowercase();
                    if !domain.is_empty() {
                        lines.push_str(&format!("{ip} {domain}
"));
                    }
                }
                lines
            }
            _ => String::new(),
        };
        let exists = hosts_path.exists();
        if desired.is_empty() && !exists {
            return Ok(());
        }
        let current = if exists {
            fs::read_to_string(&hosts_path).unwrap_or_default()
        } else {
            String::new()
        };
        let mut changed = false;
        if !exists || current != desired {
            fs::write(&hosts_path, desired.as_bytes())
                .with_context(|| format!("не удалось записать {}", hosts_path.display()))?;
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&hosts_path, fs::Permissions::from_mode(0o644));
            changed = true;
        }
        if desired.is_empty() {
            if changed {
                let _ = Command::new("/etc/init.d/dnsmasq")
                    .arg("reload")
                    .output()
                    .await;
            }
            return Ok(());
        }
        if !is_prod {
            return Ok(());
        }
        let get = Command::new("uci")
            .args(["-q", "get", "dhcp.@dnsmasq[0].addnhosts"])
            .output()
            .await
            .context("не удалось проверить настройки dnsmasq")?;
        let has_path = String::from_utf8_lossy(&get.stdout)
            .split_whitespace()
            .any(|part| part.trim_matches(|c| c == '\'' || c == '"') == hosts_path_str);
        if !has_path {
            let add = Command::new("uci")
                .args([
                    "add_list",
                    &format!("dhcp.@dnsmasq[0].addnhosts={hosts_path_str}"),
                ])
                .output()
                .await
                .context("не удалось добавить addnhosts в dnsmasq")?;
            if !add.status.success() {
                bail!("uci add_list: {}", String::from_utf8_lossy(&add.stderr).trim());
            }
            let commit = Command::new("uci")
                .args(["commit", "dhcp"])
                .output()
                .await
                .context("не удалось сохранить настройки dnsmasq")?;
            if !commit.status.success() {
                bail!("uci commit: {}", String::from_utf8_lossy(&commit.stderr).trim());
            }
            changed = true;
        }
        if changed {
            let reload = Command::new("/etc/init.d/dnsmasq")
                .arg("reload")
                .output()
                .await
                .context("не удалось перезапустить dnsmasq")?;
            if !reload.status.success() {
                bail!(
                    "dnsmasq reload: {}",
                    String::from_utf8_lossy(&reload.stderr).trim()
                );
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn cleanup_stale_ciadpi(data_dir: &Path) {
    let Ok(bin) = fs::canonicalize(bin_dir(data_dir)) else {
        return;
    };
    let Ok(entries) = fs::read_dir("/proc") else {
        return;
    };
    let own = std::process::id() as i32;
    let mut pids = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_string_lossy()
            .parse::<i32>()
            .ok()
        else {
            continue;
        };
        if pid <= 1 || pid == own {
            continue;
        }
        let Ok(cwd) = fs::read_link(format!("/proc/{pid}/cwd")) else {
            continue;
        };
        if cwd != bin {
            continue;
        }
        let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let argv0 = cmdline.split(|byte| *byte == 0).next().unwrap_or_default();
        let argv0 = String::from_utf8_lossy(argv0);
        if argv0.as_ref() == "./ciadpi" {
            pids.push(pid);
        }
    }
    if pids.is_empty() {
        return;
    }
    for pid in &pids {
        unsafe {
            libc::kill(*pid, libc::SIGTERM);
        }
    }
    std::thread::sleep(Duration::from_millis(150));
    for pid in &pids {
        unsafe {
            libc::kill(*pid, libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn cleanup_stale_ciadpi(_data_dir: &Path) {}

/// Корректно гасит router-часть при завершении процесса.
pub async fn shutdown(ctx: &Arc<RouterContext>) {
    stop_byedpi(&ctx.byedpi).await;
    let (local_ip, lan_if) = {
        let status = ctx.status.lock().unwrap_or_else(|e| e.into_inner());
        (status.local_ip.clone(), status.lan_if.clone())
    };
    cleanup_firewall(&local_ip, &lan_if).await;
    let _ = sync_dnsmasq_hosts(&ctx.data_dir, &[], None).await;
}
