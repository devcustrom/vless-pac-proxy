use std::fs::{self, File};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::Serialize;
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, RwLock};

use crate::dns::DnsConfig;
use crate::engines::{bin_dir, ensure_engine, EngineKind};
use crate::log_line;
use crate::state::StoredState;
use crate::strategies;
use crate::xray_config::{self, TPROXY_PORT, XRAY_HTTP_PORT};

pub const TG_PAGE_PORT: u16 = 8788;
const BYEDPI_DEFAULT_PORT: u16 = 11081;

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSnapshot {
    pub gateway_active: bool,
    pub xray_running: bool,
    pub byedpi_running: bool,
    pub tgws_running: bool,
    pub byedpi_port: u16,
    pub tgws_port: u16,
    pub tproxy_port: u16,
    pub local_ip: String,
    pub lan_if: String,
    pub last_error: Option<String>,
}

struct Children {
    xray: Option<Child>,
    byedpi: Option<Child>,
    tgws: Option<Child>,
    byedpi_port: u16,
    tgws_port: u16,
    gateway_active: bool,
    nft_active: bool,
    local_ip: String,
    lan_if: String,
    last_error: Option<String>,
}

impl Default for Children {
    fn default() -> Self {
        Self {
            xray: None,
            byedpi: None,
            tgws: None,
            byedpi_port: 0,
            tgws_port: 0,
            gateway_active: false,
            nft_active: false,
            local_ip: String::new(),
            lan_if: String::new(),
            last_error: None,
        }
    }
}

pub struct Runtime {
    data_dir: PathBuf,
    children: Mutex<Children>,
    dns_config: Arc<RwLock<DnsConfig>>,
    apply_lock: Mutex<()>,
}

impl Runtime {
    pub fn new(data_dir: PathBuf, dns_config: Arc<RwLock<DnsConfig>>) -> Self {
        Self {
            data_dir,
            children: Mutex::new(Children::default()),
            dns_config,
            apply_lock: Mutex::new(()),
        }
    }

    pub async fn snapshot(&self) -> RuntimeSnapshot {
        let mut guard = self.children.lock().await;
        let xray_running = child_alive(&mut guard.xray);
        let byedpi_running = child_alive(&mut guard.byedpi);
        let tgws_running = child_alive(&mut guard.tgws);
        RuntimeSnapshot {
            gateway_active: guard.gateway_active && xray_running,
            xray_running,
            byedpi_running,
            tgws_running,
            byedpi_port: guard.byedpi_port,
            tgws_port: guard.tgws_port,
            tproxy_port: TPROXY_PORT,
            local_ip: guard.local_ip.clone(),
            lan_if: guard.lan_if.clone(),
            last_error: guard.last_error.clone(),
        }
    }

    pub async fn shutdown(&self) {
        let _guard = self.apply_lock.lock().await;
        let mut children = self.children.lock().await;
        stop_child(&mut children.xray).await;
        stop_child(&mut children.byedpi).await;
        stop_child(&mut children.tgws).await;
        cleanup_firewall(
            &children.local_ip,
            &children.lan_if,
            children.gateway_active,
            children.nft_active,
        )
        .await;
        let _ = sync_dnsmasq_hosts(&self.data_dir, None, None).await;
        children.gateway_active = false;
        children.nft_active = false;
        children.byedpi_port = 0;
        children.tgws_port = 0;
    }

    pub async fn apply(&self, state: &StoredState) -> Result<()> {
        let _guard = self.apply_lock.lock().await;
        let settings = &state.settings;
        log_line("применяю настройки Wireproxy Router…");

        {
            let mut children = self.children.lock().await;
            stop_child(&mut children.xray).await;
            stop_child(&mut children.byedpi).await;
            stop_child(&mut children.tgws).await;
            cleanup_stale_engines(&self.data_dir);
            cleanup_firewall(
                &children.local_ip,
                &children.lan_if,
                children.gateway_active,
                children.nft_active,
            )
            .await;
            children.gateway_active = false;
            children.nft_active = false;
            children.byedpi_port = 0;
            children.tgws_port = 0;
            children.last_error = None;
        }

        let mut errors: Vec<String> = Vec::new();
        let mode = settings.mode.as_str();
        let mut byedpi_port = 0u16;
        let mut xray_started = false;
        let mut byedpi_child: Option<Child> = None;
        let mut xray_child: Option<Child> = None;
        let mut tgws_child: Option<Child> = None;
        let mut tgws_port = 0u16;

        let want_byedpi = mode == "dpi" || (mode == "vpn" && settings.dpi_enabled);
        if want_byedpi {
            match self.start_byedpi(state).await {
                Ok((child, port)) => {
                    byedpi_child = Some(child);
                    byedpi_port = port;
                }
                Err(error) => {
                    let message = format!("ByeDPI: {error:#}");
                    log_line(&message);
                    errors.push(message);
                }
            }
        }

        if mode == "vpn" || mode == "dpi" {
            let profile = if mode == "vpn" {
                settings.active_profile.and_then(|id| state.profile(id))
            } else {
                None
            };
            if mode == "vpn" && profile.is_none() {
                errors.push("не выбран VPN-профиль".into());
            } else {
                let byedpi_for_xray = if want_byedpi && byedpi_port > 0 {
                    Some(byedpi_port)
                } else {
                    None
                };
                match xray_config::build_config(settings, profile, byedpi_for_xray) {
                    Ok(config) => match self.start_xray(&config).await {
                        Ok(child) => {
                            xray_child = Some(child);
                            xray_started = true;
                        }
                        Err(error) => {
                            let message = format!("Xray: {error:#}");
                            log_line(&message);
                            errors.push(message);
                        }
                    },
                    Err(error) => {
                        let message = format!("конфиг Xray: {error:#}");
                        log_line(&message);
                        errors.push(message);
                    }
                }
            }
        }

        if settings.telegram_enabled {
            match self.start_tgws(state, xray_started).await {
                Ok((child, port)) => {
                    tgws_child = Some(child);
                    tgws_port = port;
                }
                Err(error) => {
                    let message = format!("Telegram-прокси: {error:#}");
                    log_line(&message);
                    errors.push(message);
                }
            }
        }

        let local_ip = settings.effective_local_ip();
        let lan_if = safe_ifname(&settings.lan_if);
        let nft_active = mode != "off" || settings.telegram_enabled;
        let mut nft_installed = false;
        if nft_active {
            {
                let mut dns = self.dns_config.write().await;
                dns.local_domain = Some(settings.local_domain.trim().to_lowercase());
                dns.local_ip = local_ip.parse::<Ipv4Addr>().ok();
            }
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
            match setup_firewall(&lan_if, &local_ip, xray_started, alias_added).await {
                Ok(()) => nft_installed = true,
                Err(error) => {
                    let message = format!("nftables: {error:#}");
                    log_line(&message);
                    errors.push(message);
                }
            }
        } else {
            let mut dns = self.dns_config.write().await;
            *dns = DnsConfig::default();
        }

        let dnsmasq_result = if nft_active {
            sync_dnsmasq_hosts(&self.data_dir, Some(&settings.local_domain), Some(&local_ip)).await
        } else {
            sync_dnsmasq_hosts(&self.data_dir, None, None).await
        };
        if let Err(error) = dnsmasq_result {
            let message = format!("dnsmasq: {error:#}");
            log_line(&message);
            errors.push(message);
        }

        let last_error = if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
        {
            let mut children = self.children.lock().await;
            children.xray = xray_child;
            children.byedpi = byedpi_child;
            children.tgws = tgws_child;
            children.byedpi_port = byedpi_port;
            children.tgws_port = tgws_port;
            children.gateway_active = xray_started && mode != "off";
            children.nft_active = nft_active && nft_installed;
            children.local_ip = local_ip;
            children.lan_if = lan_if;
            children.last_error = last_error.clone();
        }
        if let Some(error) = last_error {
            log_line(&format!("применение завершено с ошибками: {error}"));
        } else {
            log_line("Wireproxy Router: настройки применены");
        }
        Ok(())
    }

    async fn start_byedpi(&self, state: &StoredState) -> Result<(Child, u16)> {
        ensure_engine(&self.data_dir, EngineKind::ByeDpi).await?;
        let port = pick_free_port(BYEDPI_DEFAULT_PORT);
        let tokens = strategies::args_for(state, &state.settings.dpi_strategy);
        let log = open_log(&self.data_dir, "byedpi.log")?;
        log_line(&format!(
            "запускаю ciadpi :{port} стратегия {}",
            state.settings.dpi_strategy
        ));
        let mut child = Command::new("./ciadpi")
            .current_dir(bin_dir(&self.data_dir))
            .arg("--ip")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("-x")
            .arg("0")
            .args(&tokens)
            .process_group(0)
            .stdout(std::process::Stdio::from(log.try_clone()?))
            .stderr(std::process::Stdio::from(log))
            .kill_on_drop(true)
            .spawn()
            .context("не удалось запустить ciadpi")?;
        if !wait_tcp(&mut child, "127.0.0.1", port, 3000).await {
            let _ = child.kill().await;
            bail!("ciadpi не открыл порт {port}");
        }
        Ok((child, port))
    }

    async fn start_xray(&self, config: &serde_json::Value) -> Result<Child> {
        ensure_engine(&self.data_dir, EngineKind::Xray).await?;
        let config_path = self.data_dir.join("xray-config.json");
        fs::write(&config_path, serde_json::to_string_pretty(config)?)?;
        let test = Command::new("./xray")
            .current_dir(bin_dir(&self.data_dir))
            .arg("run")
            .arg("-test")
            .arg("-c")
            .arg(&config_path)
            .output()
            .await
            .context("не удалось проверить конфиг Xray")?;
        if !test.status.success() {
            let stderr = String::from_utf8_lossy(&test.stderr);
            let stdout = String::from_utf8_lossy(&test.stdout);
            bail!("xray -test: {} {}", stdout.trim(), stderr.trim());
        }
        let log = open_log(&self.data_dir, "xray.log")?;
        let mut child = Command::new("./xray")
            .current_dir(bin_dir(&self.data_dir))
            .arg("run")
            .arg("-c")
            .arg(&config_path)
            .process_group(0)
            .stdout(std::process::Stdio::from(log.try_clone()?))
            .stderr(std::process::Stdio::from(log))
            .kill_on_drop(true)
            .spawn()
            .context("не удалось запустить xray")?;
        if !wait_tcp(&mut child, "127.0.0.1", XRAY_HTTP_PORT, 5000).await {
            let _ = child.kill().await;
            bail!("xray не открыл локальный HTTP-порт {XRAY_HTTP_PORT}");
        }
        Ok(child)
    }

    async fn start_tgws(
        &self,
        state: &StoredState,
        xray_running: bool,
    ) -> Result<(Child, u16)> {
        ensure_engine(&self.data_dir, EngineKind::Tgws).await?;
        let port = pick_free_port(state.settings.telegram_port);
        let mut upstream_order = vec!["direct"];
        if xray_running {
            upstream_order.push("vless");
        }
        let config = serde_json::json!({
            "host": "0.0.0.0",
            "port": port,
            "secret": state.settings.telegram_secret,
            "dcRedirects": { "2": "149.154.167.220", "4": "149.154.167.220" },
            "mediaDcRedirects": { "2": "149.154.167.220", "4": "149.154.167.220" },
            "bufferSize": 262144,
            "poolSize": 4,
            "fallbackCfproxy": true,
            "cfproxyInsecure": true,
            "upstreamOrder": upstream_order,
            "vlessProxy": format!("127.0.0.1:{XRAY_HTTP_PORT}"),
            "statusFile": self.data_dir.join("tgws-status.json").to_string_lossy(),
            "parentPid": std::process::id()
        });
        let config_path = self.data_dir.join("tgws-config.json");
        fs::write(&config_path, serde_json::to_string_pretty(&config)?)?;
        let log = open_log(&self.data_dir, "tgws.log")?;
        let mut child = Command::new("./tgws-proxy")
            .current_dir(bin_dir(&self.data_dir))
            .arg("--config")
            .arg(&config_path)
            .arg("--log-file")
            .arg(self.data_dir.join("tgws-proxy.log"))
            .process_group(0)
            .stdout(std::process::Stdio::from(log.try_clone()?))
            .stderr(std::process::Stdio::from(log))
            .kill_on_drop(true)
            .spawn()
            .context("не удалось запустить tgws-proxy")?;
        if !wait_tcp(&mut child, "127.0.0.1", port, 4000).await {
            let _ = child.kill().await;
            bail!("tgws-proxy не открыл порт {port}");
        }
        log_line(&format!("Telegram-прокси запущен на 0.0.0.0:{port}"));
        Ok((child, port))
    }
}

fn child_alive(slot: &mut Option<Child>) -> bool {
    let Some(child) = slot.as_mut() else {
        return false;
    };
    match child.try_wait() {
        Ok(None) => true,
        Ok(Some(_)) | Err(_) => {
            *slot = None;
            false
        }
    }
}

async fn stop_child(slot: &mut Option<Child>) {
    if let Some(mut child) = slot.take() {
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

async fn cleanup_firewall(
    local_ip: &str,
    lan_if: &str,
    gateway_active: bool,
    nft_active: bool,
) {
    if nft_active {
        let _ = Command::new("nft")
            .args(["delete", "table", "ip", "wpr"])
            .output()
            .await;
    }
    if gateway_active {
        let _ = Command::new("ip")
            .args(["rule", "del", "fwmark", "1", "table", "100"])
            .output()
            .await;
        let _ = Command::new("ip")
            .args(["route", "flush", "table", "100"])
            .output()
            .await;
    }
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
    if gateway_active {
        let _ = Command::new("ip")
            .args(["rule", "del", "fwmark", "1", "table", "100"])
            .output()
            .await;
        let rule = Command::new("ip")
            .args(["rule", "add", "fwmark", "1", "table", "100"])
            .output()
            .await?;
        if !rule.status.success() {
            bail!("{}", String::from_utf8_lossy(&rule.stderr).trim());
        }
        let route = Command::new("ip")
            .args([
                "route",
                "replace",
                "local",
                "0.0.0.0/0",
                "dev",
                "lo",
                "table",
                "100",
            ])
            .output()
            .await?;
        if !route.status.success() {
            bail!("{}", String::from_utf8_lossy(&route.stderr).trim());
        }
    }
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
        crate::dns::DNS_PORT
    ));
    script.push_str(&format!(
        "    iifname \"{lan_if}\" tcp dport 53 redirect to :{}\n",
        crate::dns::DNS_PORT
    ));
    if alias_added {
        script.push_str(&format!(
            "    iifname \"{lan_if}\" ip daddr {local_ip} tcp dport 80 redirect to :{TG_PAGE_PORT}\n"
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
        script.push_str(&format!(
            "    iifname \"{lan_if}\" meta l4proto tcp meta mark set 1 tproxy to :{TPROXY_PORT} accept\n"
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

async fn sync_dnsmasq_hosts(data_dir: &Path, domain: Option<&str>, ip: Option<&str>) -> Result<()> {
    #[cfg(not(unix))]
    {
        let _ = (data_dir, domain, ip);
        Ok(())
    }
    #[cfg(unix)]
    {
        if data_dir != Path::new("/opt/wireproxy-router") {
            return Ok(());
        }
        let hosts_path = data_dir.join("dnsmasq-hosts");
        let hosts_path_str = hosts_path.to_string_lossy().to_string();
        let desired = match (domain, ip) {
            (Some(domain), Some(ip)) => {
                let domain = domain.trim().to_lowercase();
                let ip = ip.trim();
                if domain.is_empty() || ip.parse::<Ipv4Addr>().is_err() {
                    String::new()
                } else {
                    format!("{ip} {domain}\n")
                }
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
fn cleanup_stale_engines(data_dir: &Path) {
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
        if matches!(argv0.as_ref(), "./xray" | "./ciadpi" | "./tgws-proxy") {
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
fn cleanup_stale_engines(_data_dir: &Path) {}

pub fn telegram_link(settings: &crate::state::Settings, port: u16) -> String {
    format!(
        "tg://proxy?server={}&port={port}&secret=dd{}",
        settings.lan_ip.trim(),
        settings.telegram_secret.trim()
    )
}

pub fn ensure_logs_dir(data_dir: &Path) -> Result<()> {
    fs::create_dir_all(data_dir.join("logs"))?;
    Ok(())
}

