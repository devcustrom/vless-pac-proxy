use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

use crate::openvpn::configs::{self, OpenVpnProfile};
use crate::openvpn::resources::OpenVpnResource;
use crate::store::Store;
use crate::wlog;

#[derive(Clone)]
pub struct OpenVpnManager {
    inner: Arc<Mutex<HashMap<String, Running>>>,
}

struct Running {
    stop: watch::Sender<bool>,
    #[allow(dead_code)]
    dev: String,
}

impl Default for OpenVpnManager {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl OpenVpnManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_running(&self, slug: &str) -> bool {
        self.inner
            .lock()
            .map(|m| m.contains_key(slug))
            .unwrap_or(false)
    }

    pub fn running_slugs(&self) -> Vec<String> {
        self.inner
            .lock()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn stop(&self, slug: &str) {
        let tx = self
            .inner
            .lock()
            .ok()
            .and_then(|mut m| m.remove(slug).map(|r| r.stop));
        if let Some(tx) = tx {
            let _ = tx.send(true);
        }
    }

    pub fn stop_all(&self) {
        for slug in self.running_slugs() {
            self.stop(&slug);
        }
    }

    pub async fn start_profile(&self, store: &Store, dir: &Path, slug: &str) -> Result<()> {
        configs::validate_slug(slug)?;
        if self.is_running(slug) {
            return Ok(());
        }
        let Some(row) = store.openvpn_profile(slug)? else {
            bail!("профиль {slug} не найден");
        };
        let profile = configs::row_to_profile(row);
        if profile.resources.is_empty() {
            bail!("у профиля нет ресурсов (CIDR/хостов). Добавьте маршруты, которые должны идти через этот OpenVPN.");
        }
        configs::ensure_no_overlap(store, slug, true, &profile.resources)?;
        let dev = tun_name_for(slug);
        let runtime = write_runtime_config(dir, &profile, &dev)?;
        let bin = ensure_openvpn_binary(dir).await.context(
            "OpenVPN не найден. Не удалось скачать автоматически; установите OpenVPN вручную или проверьте интернет.",
        )?;

        let mut cmd = Command::new(&bin);
        cmd.arg("--config")
            .arg(&runtime)
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            #[allow(unused_imports)]
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut child = cmd
            .spawn()
            .with_context(|| format!("не удалось запустить {}", bin.display()))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (stop_tx, stop_rx) = watch::channel(false);
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(
                slug.to_string(),
                Running {
                    stop: stop_tx.clone(),
                    dev: dev.clone(),
                },
            );
        }

        let inner = self.inner.clone();
        let slug_for_task = slug.to_string();
        let resources = profile.resources.clone();
        let dev_name = dev.clone();
        let store_dir = dir.to_path_buf();
        let log_name = format!("openvpn:{}", slug_for_task);

        tokio::spawn(async move {
            let mut stop_rx2 = stop_rx.clone();
            let (txl, mut rxl) = tokio::sync::mpsc::unbounded_channel::<String>();
            if let Some(out) = stdout {
                spawn_log_reader(out, txl.clone(), log_name.clone());
            }
            if let Some(err) = stderr {
                spawn_log_reader(err, txl, log_name.clone());
            }
            let mut routes_applied = false;
            loop {
                tokio::select! {
                    _ = stop_rx2.changed() => {
                        if *stop_rx2.borrow() {
                            let _ = child.kill().await;
                            break;
                        }
                    }
                    line = rxl.recv() => {
                        if let Some(line) = line {
                            let low = line.to_ascii_lowercase();
                            if !routes_applied && (low.contains("initialization sequence completed") || low.contains("connection established")) {
                                match apply_resources(&dev_name, &resources).await {
                                    Ok(()) => {
                                        routes_applied = true;
                                        wlog!("openvpn[{}]: маршруты ресурсов применены ({})", slug_for_task, dev_name);
                                        if let Ok(store) = Store::open(&store_dir) {
                                            let _ = store.set_openvpn_profile_error(&slug_for_task, None);
                                        }
                                    }
                                    Err(e) => {
                                        let msg = format!("туннель поднят, но маршруты не применены: {e:#}");
                                        wlog!("openvpn[{}]: {}", slug_for_task, msg);
                                        if let Ok(store) = Store::open(&store_dir) {
                                            let _ = store.set_openvpn_profile_error(&slug_for_task, Some(&msg));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    status = child.wait() => {
                        let msg = match status {
                            Ok(s) => format!("процесс завершился: {s}"),
                            Err(e) => format!("ошибка процесса: {e}"),
                        };
                        wlog!("openvpn[{}]: {msg}", slug_for_task);
                        if let Ok(mut guard) = inner.lock() {
                            guard.remove(&slug_for_task);
                        }
                        let _ = remove_resources(&dev_name, &resources).await;
                        if let Ok(store) = Store::open(&store_dir) {
                            let _ = store.set_openvpn_profile_error(&slug_for_task, Some(&msg));
                        }
                        return;
                    }
                }
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = remove_resources(&dev_name, &resources).await;
            if let Ok(mut guard) = inner.lock() {
                guard.remove(&slug_for_task);
            }
            if let Ok(store) = Store::open(&store_dir) {
                let _ = store.set_openvpn_profile_error(&slug_for_task, None);
            }
        });

        let _ = store.set_openvpn_profile_error(slug, None);
        Ok(())
    }

    pub async fn apply_enabled(&self, store: &Store, dir: &Path) -> Result<()> {
        let profiles = store.openvpn_profiles()?;
        for p in &profiles {
            if !p.enabled && self.is_running(&p.slug) {
                self.stop(&p.slug);
            }
        }
        for p in profiles {
            if p.enabled && !self.is_running(&p.slug) {
                if let Err(e) = self.start_profile(store, dir, &p.slug).await {
                    wlog!("openvpn[{}]: автозапуск — {e:#}", p.slug);
                    let _ = store.set_openvpn_profile_error(&p.slug, Some(&format!("{e:#}")));
                }
            }
        }
        Ok(())
    }

    pub fn status(&self, store: &Store) -> Vec<configs::OpenVpnProfileInfo> {
        configs::list(store, |slug| self.is_running(slug)).unwrap_or_default()
    }
}

fn tun_name_for(slug: &str) -> String {
    let mut base: String = slug
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(10)
        .collect();
    if base.is_empty() {
        base = "ovpn".to_string();
    }
    format!("wpc{}", base)
}

async fn ensure_openvpn_binary(dir: &Path) -> Result<PathBuf> {
    if let Some(path) = find_openvpn_binary(dir) {
        return Ok(path);
    }
    if cfg!(target_os = "linux") {
        bail!("OpenVPN не найден. На Linux/NanoPi установите пакет openvpn (opkg install openvpn-openssl / apt install openvpn).");
    }
    wlog!("openvpn: бинарник не найден, скачиваю…");
    let downloaded =
        crate::engines::downloads::ensure(dir, crate::engines::EngineKind::Openvpn, None).await?;
    if downloaded.is_file() {
        return Ok(downloaded);
    }
    find_openvpn_binary(dir).context("OpenVPN скачан, но исполняемый файл не найден")
}

fn find_openvpn_binary(data_dir: &Path) -> Option<PathBuf> {
    if let Ok(p) = std::env::var("WPC_OPENVPN_BIN") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let name = if cfg!(windows) {
        "openvpn.exe"
    } else {
        "openvpn"
    };

    // App-managed binary (downloaded by wireproxy) has priority for portability.
    let managed = data_dir.join(name);
    if managed.is_file() {
        return Some(managed);
    }
    let managed_bin = data_dir.join("bin").join(name);
    if managed_bin.is_file() {
        return Some(managed_bin);
    }

    if let Some(paths) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&paths) {
            let c = p.join(name);
            if c.is_file() {
                return Some(c);
            }
        }
    }
    let candidates: &[&str] = if cfg!(windows) {
        &[
            "C:\\Program Files\\OpenVPN\\bin\\openvpn.exe",
            "C:\\Program Files (x86)\\OpenVPN\\bin\\openvpn.exe",
        ]
    } else {
        &[
            "/usr/sbin/openvpn",
            "/usr/bin/openvpn",
            "/sbin/openvpn",
            "/usr/local/sbin/openvpn",
        ]
    };
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn write_runtime_config(dir: &Path, profile: &OpenVpnProfile, dev: &str) -> Result<PathBuf> {
    let name = format!("openvpn-{}.ovpn", profile.slug);
    let path = crate::paths::in_dir(dir, &name)?;
    let log_name = format!("openvpn-{}.log", profile.slug);
    let log_path = crate::paths::in_dir(dir, &log_name)?;
    let mut out = String::new();
    out.push_str("# Managed by wireproxy-control. Source config is stored in wireproxy.db.\n");
    out.push_str(
        "# Resource routes are applied by wireproxy-control (route-nopull + managed routes).\n",
    );
    out.push_str(&profile.config);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("\n# --- wireproxy managed overrides ---\n");
    out.push_str("route-nopull\n");
    out.push_str("pull-filter ignore \"redirect-gateway\"\n");
    out.push_str("pull-filter ignore \"redirect-private\"\n");
    out.push_str("script-security 0\n");
    out.push_str("pull-filter ignore \"dhcp-option DNS\"\n");
    out.push_str("pull-filter ignore \"dhcp-option DOMAIN\"\n");
    out.push_str(&format!("dev {dev}\n"));
    out.push_str("dev-type tun\n");
    out.push_str("persist-tun\n");
    out.push_str("persist-key\n");
    out.push_str("connect-retry 5 30\n");
    out.push_str("resolv-retry infinite\n");
    out.push_str(&format!("log-append {}\n", log_path.display()));
    out.push_str("verb 3\n");
    std::fs::write(&path, out)?;
    Ok(path)
}

fn spawn_log_reader<R>(reader: R, tx: tokio::sync::mpsc::UnboundedSender<String>, name: String)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let low = line.to_ascii_lowercase();
            if low.contains("initialization sequence completed")
                || low.contains("auth_failed")
                || low.contains("fatal")
                || low.contains("error")
                || low.contains("exiting")
                || low.contains("cannot")
            {
                wlog!("{}: {}", name, sanitize_log_line(&line));
            }
            let _ = tx.send(line);
        }
    });
}

fn sanitize_log_line(line: &str) -> String {
    let mut out = line.to_string();
    if out.len() > 280 {
        out.truncate(280);
        out.push_str("...");
    }
    out
}

async fn apply_resources(dev: &str, resources: &[OpenVpnResource]) -> Result<()> {
    validate_dev_name(dev)?;
    for r in resources {
        match r {
            OpenVpnResource::Cidr { value } => apply_cidr_route(dev, value).await?,
            OpenVpnResource::Host { value } => {
                for ip in resolve_host_ips(value).await {
                    let cidr = match ip {
                        std::net::IpAddr::V4(_) => format!("{ip}/32"),
                        std::net::IpAddr::V6(_) => format!("{ip}/128"),
                    };
                    let _ = apply_cidr_route(dev, &cidr).await;
                }
            }
        }
    }
    Ok(())
}

async fn remove_resources(dev: &str, resources: &[OpenVpnResource]) -> Result<()> {
    let _ = validate_dev_name(dev);
    for r in resources {
        match r {
            OpenVpnResource::Cidr { value } => {
                let _ = remove_cidr_route(dev, value).await;
            }
            OpenVpnResource::Host { value } => {
                for ip in resolve_host_ips(value).await {
                    let cidr = match ip {
                        std::net::IpAddr::V4(_) => format!("{ip}/32"),
                        std::net::IpAddr::V6(_) => format!("{ip}/128"),
                    };
                    let _ = remove_cidr_route(dev, &cidr).await;
                }
            }
        }
    }
    Ok(())
}

fn validate_dev_name(dev: &str) -> Result<()> {
    if dev.is_empty()
        || dev.len() > 32
        || !dev
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("некорректное имя туннеля");
    }
    Ok(())
}

fn validate_cidr(value: &str) -> Result<()> {
    let ok = value
        .chars()
        .all(|c| c.is_ascii_hexdigit() || c == '.' || c == ':' || c == '/');
    if !ok || !value.contains('/') {
        bail!("некорректный CIDR");
    }
    Ok(())
}

async fn resolve_host_ips(host: &str) -> Vec<std::net::IpAddr> {
    use tokio::net::lookup_host;
    lookup_host((host, 443))
        .await
        .map(|it| it.map(|s| s.ip()).collect())
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
async fn apply_cidr_route(dev: &str, cidr: &str) -> Result<()> {
    validate_dev_name(dev)?;
    validate_cidr(cidr)?;
    let status = Command::new("ip")
        .args(["route", "replace", cidr, "dev", dev])
        .status()
        .await
        .context("не удалось выполнить ip route")?;
    if !status.success() {
        bail!("ip route replace {cidr} dev {dev} завершился с ошибкой");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
async fn remove_cidr_route(dev: &str, cidr: &str) -> Result<()> {
    if validate_dev_name(dev).is_err() || validate_cidr(cidr).is_err() {
        return Ok(());
    }
    let _ = Command::new("ip")
        .args(["route", "del", cidr, "dev", dev])
        .status()
        .await;
    Ok(())
}

#[cfg(target_os = "macos")]
async fn apply_cidr_route(dev: &str, cidr: &str) -> Result<()> {
    validate_dev_name(dev)?;
    validate_cidr(cidr)?;
    let status = Command::new("/sbin/route")
        .args(["-n", "add", "-net", cidr, "-interface", dev])
        .status()
        .await
        .context("не удалось выполнить route add")?;
    if !status.success() {
        let _ = Command::new("/sbin/route")
            .args(["-n", "delete", "-net", cidr])
            .status()
            .await;
        let status2 = Command::new("/sbin/route")
            .args(["-n", "add", "-net", cidr, "-interface", dev])
            .status()
            .await?;
        if !status2.success() {
            bail!("route add {cidr} dev {dev} завершился с ошибкой");
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
async fn remove_cidr_route(dev: &str, cidr: &str) -> Result<()> {
    if validate_dev_name(dev).is_err() || validate_cidr(cidr).is_err() {
        return Ok(());
    }
    let _ = Command::new("/sbin/route")
        .args(["-n", "delete", "-net", cidr, "-interface", dev])
        .status()
        .await;
    let _ = Command::new("/sbin/route")
        .args(["-n", "delete", "-net", cidr])
        .status()
        .await;
    Ok(())
}

#[cfg(windows)]
async fn apply_cidr_route(dev: &str, cidr: &str) -> Result<()> {
    validate_dev_name(dev)?;
    validate_cidr(cidr)?;
    // Windows: avoid shell interpolation. Use netsh with validated args.
    // On Windows the OpenVPN adapter name may differ from requested dev name.
    let status = Command::new("netsh")
        .args([
            "interface",
            "ipv4",
            "add",
            "route",
            cidr,
            dev,
            "store=active",
        ])
        .status()
        .await
        .context("не удалось выполнить netsh для маршрута")?;
    if !status.success() {
        bail!("не удалось добавить маршрут {cidr} через интерфейс {dev} (нужны права администратора; на Windows имя адаптера OpenVPN может отличаться от {dev})");
    }
    Ok(())
}

#[cfg(windows)]
async fn remove_cidr_route(dev: &str, cidr: &str) -> Result<()> {
    if validate_dev_name(dev).is_err() || validate_cidr(cidr).is_err() {
        return Ok(());
    }
    let _ = Command::new("netsh")
        .args([
            "interface",
            "ipv4",
            "delete",
            "route",
            cidr,
            dev,
            "store=active",
        ])
        .status()
        .await;
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
async fn apply_cidr_route(_dev: &str, _cidr: &str) -> Result<()> {
    bail!("автоматическая установка маршрутов для этой ОС пока не реализована")
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
async fn remove_cidr_route(_dev: &str, _cidr: &str) -> Result<()> {
    Ok(())
}
