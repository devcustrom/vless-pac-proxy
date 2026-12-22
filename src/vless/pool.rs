//! Пул конфигов из подписок: безопасная загрузка, разбор vless/ss,
//! проверка `xray -test`, мульти-inbound тест с реальными пробами, применение
//! и авто-ротация. Паритет с legacy/vless-pool.js.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::process::Command;

use crate::engines::{find_engine, EngineKind};
use crate::net::dns_guard;
use crate::state::AppState;
use crate::vless::link;
use crate::wlog;

pub const MAX_TEST: usize = 200;
const MAX_PER_SOURCE: usize = 40;
const TEST_BATCH: usize = 10;
const TEST_PORT_START: u16 = 30000;
const TEST_PORT_END: u16 = 60000;
const PROBE_TIMEOUT_MS: u64 = 8000;

pub const IGARECK_REPO: &str = "https://github.com/igareck/vpn-configs-for-russia";

pub struct IgareckGroup {
    pub key: &'static str,
    pub label: &'static str,
    pub files: &'static [&'static str],
}

pub const IGARECK_GROUPS: &[IgareckGroup] = &[
    IgareckGroup {
        key: "black",
        label: "BLACK",
        files: &[
            "BLACK_VLESS_RUS.txt",
            "BLACK_SS+All_RUS.txt",
            "BLACK_VLESS_RUS_mobile.txt",
            "BLACK_SS_WEAK_DPI_RUS.txt",
        ],
    },
    IgareckGroup {
        key: "white",
        label: "WHITE (CIDR/SNI)",
        files: &[
            "Vless-Reality-White-Lists-Rus-Mobile.txt",
            "WHITE-CIDR-RU-all.txt",
            "WHITE-CIDR-RU-checked.txt",
            "WHITE-SNI-RU-all.txt",
        ],
    },
];

fn file_url(name: &str) -> String {
    format!("https://raw.githack.com/igareck/vpn-configs-for-russia/main/{name}")
}

/// Все источники igareck (для обратной совместимости).
pub fn igareck_urls() -> Vec<String> {
    IGARECK_GROUPS
        .iter()
        .flat_map(|group| group.files.iter().map(|name| file_url(name)))
        .collect()
}

/// Источники выбранных групп: black, white или all.
pub fn igareck_group_urls(groups: &[String]) -> Vec<String> {
    let all = groups.is_empty() || groups.iter().any(|group| group == "all");
    IGARECK_GROUPS
        .iter()
        .filter(|group| all || groups.iter().any(|key| key == group.key))
        .flat_map(|group| group.files.iter().map(|name| file_url(name)))
        .collect()
}

/// Один тестовый xray на всех: не даём фоновой перепроверке и ручному
/// применению запускать тесты одновременно.
static TESTING_POOL: AtomicBool = AtomicBool::new(false);

struct TestGuard;

impl Drop for TestGuard {
    fn drop(&mut self) {
        TESTING_POOL.store(false, Ordering::SeqCst);
    }
}

fn claim_test_slot() -> Result<TestGuard> {
    if TESTING_POOL.swap(true, Ordering::SeqCst) {
        bail!("идёт проверка пула конфигов — попробуйте через минуту");
    }
    Ok(TestGuard)
}

pub fn test_busy() -> bool {
    TESTING_POOL.load(Ordering::SeqCst)
}

/// Ждёт освобождения тестового xray. Автовыбор и автовосстановление могут
/// пересечься; вместо мгновенной ошибки даём им завершить проверку по очереди.
async fn claim_test_slot_wait(timeout: Duration) -> Result<TestGuard> {
    let deadline = Instant::now() + timeout;
    loop {
        if !TESTING_POOL.swap(true, Ordering::SeqCst) {
            return Ok(TestGuard);
        }
        if Instant::now() >= deadline {
            bail!("идёт проверка пула конфигов — попробуйте через минуту");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolEntry {
    pub link: String,
    pub name: String,
    pub protocol: String,
    pub address: String,
    pub port: u16,
    pub ok: bool,
    #[serde(default)]
    pub ms: Option<u64>,
    #[serde(default)]
    pub ip: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PoolStateFile {
    #[serde(rename = "updatedAt", default)]
    pub updated_at: Option<String>,
    #[serde(rename = "activeLink", default)]
    pub active_link: Option<String>,
    #[serde(default)]
    pub pool: Vec<PoolEntry>,
}

fn xray_dir() -> Result<PathBuf> {
    find_engine(EngineKind::Xray)
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .context("xray не найден рядом с приложением")
}

#[cfg(windows)]
fn test_engine_name() -> &'static str {
    "xray-pool-test.exe"
}

#[cfg(not(windows))]
fn test_engine_name() -> &'static str {
    "xray-pool-test"
}

#[cfg(windows)]
fn cmd_test() -> Command {
    let mut c = Command::new(".\\xray.exe");
    c.args(["-test", "-c", "xray-pool-one.json"]);
    c.creation_flags(0x08000000); // CREATE_NO_WINDOW: без мигающих консолей
    c
}

#[cfg(not(windows))]
fn cmd_test() -> Command {
    let mut c = Command::new("./xray");
    c.args(["-test", "-c", "xray-pool-one.json"]);
    c
}

/// Тестовый xray запускается под отдельным именем: если менеджер завершится
/// аварийно, такие процессы можно безопасно добить, не задев рабочий канал.
fn ensure_test_engine(dir: &Path) -> Result<()> {
    let src = dir.join(if cfg!(windows) { "xray.exe" } else { "xray" });
    if !src.is_file() {
        bail!("xray не найден: {}", src.display());
    }
    let dst = dir.join(test_engine_name());
    let fresh = match (std::fs::metadata(&src), std::fs::metadata(&dst)) {
        (Ok(src_meta), Ok(dst_meta)) => {
            dst_meta.len() == src_meta.len() && dst_meta.modified().ok() >= src_meta.modified().ok()
        }
        _ => false,
    };
    if !fresh {
        std::fs::copy(&src, &dst)
            .with_context(|| format!("не удалось скопировать xray в {}", dst.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755));
        }
    }
    Ok(())
}

/// Убирает зависшие тестовые xray прошлых запусков. Рабочий xray.exe не
/// затрагивается: у тестового процесса отдельное имя.
pub fn cleanup_test_processes() {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("taskkill");
        cmd.args(["/F", "/IM", test_engine_name()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x08000000);
        let _ = cmd.status();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("pkill")
            .args(["-x", test_engine_name()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(windows)]
fn cmd_run() -> Command {
    let mut c = Command::new(".\\xray-pool-test.exe");
    c.args(["-c", "xray-pool-test.json"]);
    c.creation_flags(0x08000000);
    c
}

#[cfg(not(windows))]
fn cmd_run() -> Command {
    let mut c = Command::new("./xray-pool-test");
    c.args(["-c", "xray-pool-test.json"]);
    c
}

// ---------------- безопасная загрузка ----------------

async fn validate_url(raw: &str) -> Result<url::Url> {
    let u = url::Url::parse(raw).context("некорректный URL")?;
    if u.scheme() != "http" && u.scheme() != "https" {
        bail!("разрешены только http/https");
    }
    let host = u.host_str().context("нет хоста")?;
    dns_guard::check_host(host).await?;
    Ok(u)
}

pub async fn validate_subscription_url(raw: &str) -> Result<()> {
    validate_url(raw).await.map(|_| ())
}

fn os_version() -> String {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            #[cfg(windows)]
            {
                use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
                use winreg::RegKey;
                if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
                    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
                    KEY_READ,
                ) {
                    if let Ok(value) = key.get_value::<String, _>("CurrentVersion") {
                        return value;
                    }
                }
                "Windows".to_string()
            }
            #[cfg(target_os = "macos")]
            {
                if let Ok(out) = std::process::Command::new("sw_vers")
                    .arg("-productVersion")
                    .output()
                {
                    let value = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !value.is_empty() {
                        return value;
                    }
                }
                "macOS".to_string()
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                std::env::consts::OS.to_string()
            }
        })
        .clone()
}

fn hwid_headers(hwid: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    // Happ-compatible naming: panels use these fields to identify a device.
    let os = if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "android") {
        "Android"
    } else if cfg!(target_os = "ios") {
        "iOS"
    } else {
        "Linux"
    };
    let version = os_version();
    let model = if cfg!(windows) {
        "PC"
    } else if cfg!(target_os = "macos") {
        "Mac"
    } else {
        "Desktop"
    };
    let values = [
        ("x-hwid", hwid),
        ("x-device-os", os),
        ("x-ver-os", version.as_str()),
        ("x-device-model", model),
        ("x-hwid-version", "1"),
        ("x-app-version", env!("CARGO_PKG_VERSION")),
    ];
    for (name, value) in values {
        if value.is_empty() {
            continue;
        }
        if let Ok(parsed) = HeaderValue::from_str(value) {
            headers.insert(name, parsed);
        }
    }
    headers
}

fn no_redirect_client(
    proxy_port: Option<u16>,
    hwid: &str,
    jar: Arc<reqwest::cookie::Jar>,
) -> Result<reqwest::Client> {
    let mut b = reqwest::Client::builder()
        .redirect(Policy::none())
        // Некоторые панели отдают 307 на тот же URL и ставят cookie:
        // без cookie-jar ручное следование редиректам уходит в цикл.
        // Jar общий для direct/proxy попыток одного обновления, чтобы
        // cookie из 307 не терялась при fallback и не плодила новые сессии.
        .cookie_provider(jar)
        .timeout(Duration::from_secs(30))
        .default_headers(hwid_headers(hwid))
        .user_agent(concat!("wireproxy-control/", env!("CARGO_PKG_VERSION")));
    if let Some(port) = proxy_port {
        b = b.proxy(reqwest::Proxy::all(format!("http://127.0.0.1:{port}"))?);
    }
    Ok(b.build()?)
}

async fn fetch_once(client: &reqwest::Client, url: &str) -> Result<FetchOutcome> {
    let resp = client.get(url).send().await?;
    let status = resp.status();
    if status.is_redirection() {
        let loc = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .context("редирект без location")?
            .to_string();
        return Ok(FetchOutcome::Redirect(loc));
    }
    if !status.is_success() {
        bail!("HTTP {status}");
    }
    if let Some(len) = resp.content_length() {
        if len > 5 * 1024 * 1024 {
            bail!("ответ слишком большой");
        }
    }
    let text = resp.text().await?;
    if text.len() > 5 * 1024 * 1024 {
        bail!("ответ слишком большой");
    }
    Ok(FetchOutcome::Text(text))
}

enum FetchOutcome {
    Text(String),
    Redirect(String),
}

pub async fn safe_fetch_text(state: &Arc<AppState>, raw: &str) -> Result<String> {
    let hwid = state.settings_snapshot().hwid;
    let jar = Arc::new(reqwest::cookie::Jar::default());
    let direct = no_redirect_client(None, &hwid, jar.clone())?;
    let proxied = no_redirect_client(Some(crate::vless::WIREPROXY_HTTP_PORT), &hwid, jar).ok();
    let mut current = validate_url(raw).await?;
    for _ in 0..=4 {
        let outcome = match fetch_once(&direct, current.as_str()).await {
            Ok(o) => o,
            Err(first) => match &proxied {
                Some(p) => fetch_once(p, current.as_str())
                    .await
                    .map_err(|e| anyhow::anyhow!("{first}; через прокси: {e}"))?,
                None => return Err(first),
            },
        };
        match outcome {
            FetchOutcome::Text(text) => return Ok(text),
            FetchOutcome::Redirect(loc) => {
                let next = current.join(&loc).context("некорректный редирект")?;
                current = validate_url(next.as_str()).await?;
            }
        }
    }
    bail!("слишком много редиректов")
}

/// Загружает динамический ключ Outline (ssconf://) и превращает ответ в
/// обычный Shadowsocks-конфиг для xray.
pub async fn resolve_outline_dynamic(state: &Arc<AppState>, raw: &str) -> Result<link::ParsedLink> {
    let (url, name) = link::outline_dynamic_url(raw)?;
    let body = safe_fetch_text(state, &url)
        .await
        .context("Outline: не удалось загрузить ssconf-конфиг")?;
    link::parse_outline_payload(&body, &name)
}

// ---------------- разбор подписки ----------------

pub fn parse_subscription_links(text: &str) -> Vec<String> {
    let mut body = text.to_string();
    if !body.contains("://") {
        use base64::Engine;
        let cleaned: String = body.chars().filter(|c| !c.is_whitespace()).collect();
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(cleaned.as_bytes()) {
            if let Ok(decoded) = String::from_utf8(bytes) {
                body = decoded;
            }
        }
    }
    let mut out = Vec::new();
    for line in body.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let lower = s.to_ascii_lowercase();
        if lower.starts_with("vless://")
            || lower.starts_with("vmess://")
            || lower.starts_with("trojan://")
            || lower.starts_with("ss://")
        {
            out.push(s.to_string());
        }
    }
    out
}

fn round_robin(sources: Vec<Vec<String>>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut idx = 0usize;
    loop {
        let mut added = false;
        for src in &sources {
            if let Some(link) = src.get(idx) {
                added = true;
                if seen.insert(link.clone()) {
                    out.push(link.clone());
                }
            }
        }
        if !added {
            break;
        }
        idx += 1;
    }
    out
}

// ---------------- проверка и тестирование ----------------

struct Candidate {
    link: String,
    parsed: crate::vless::link::ParsedLink,
}

async fn validate_one(dir: &PathBuf, candidate: &Candidate) -> Result<bool> {
    let (config, _) = link::generate_config(&candidate.link)?;
    let one = dir.join("xray-pool-one.json");
    std::fs::write(&one, serde_json::to_string(&config)?)?;
    let status = cmd_test()
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .context("xray -test не запустился")?;
    let ok = status.success();
    let _ = std::fs::remove_file(&one);
    Ok(ok)
}

async fn wait_ports(ports: &[u16], deadline: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < deadline {
        let mut all = true;
        for port in ports {
            if TcpStream::connect(("127.0.0.1", *port)).await.is_err() {
                all = false;
                break;
            }
        }
        if all {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    false
}

/// Свободный диапазон портов под батч тестовых inbound.
fn free_port_base(count: usize) -> Option<u16> {
    let count = count.max(1) as u16;
    let mut base = TEST_PORT_START;
    while base.saturating_add(count) <= TEST_PORT_END {
        let mut listeners = Vec::with_capacity(count as usize);
        let mut ok = true;
        for offset in 0..count {
            match std::net::TcpListener::bind(("127.0.0.1", base + offset)) {
                Ok(listener) => listeners.push(listener),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        drop(listeners);
        if ok {
            return Some(base);
        }
        base = base.saturating_add(20);
    }
    None
}

async fn probe_via_port(port: u16) -> Option<(u64, String)> {
    let client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("http://127.0.0.1:{port}")).ok()?)
        .timeout(Duration::from_millis(PROBE_TIMEOUT_MS))
        .pool_max_idle_per_host(0)
        .build()
        .ok()?;
    let started = Instant::now();
    let resp = client.get("https://api.ipify.org").send().await.ok()?;
    let ip = resp.text().await.ok()?;
    let ip = ip.trim().to_string();
    if ip.is_empty() {
        None
    } else {
        Some((started.elapsed().as_millis() as u64, ip))
    }
}

pub async fn revalidate_ok(state: &Arc<AppState>) {
    let Ok(_guard) = claim_test_slot() else {
        return;
    };
    let links: Vec<String> = {
        let Ok(pool) = state.pool.lock() else {
            return;
        };
        pool.entries
            .iter()
            .filter(|entry| entry.ok)
            .map(|entry| entry.link.clone())
            .collect()
    };
    if links.is_empty() {
        return;
    }
    let Ok(dir) = xray_dir() else {
        return;
    };
    let fresh = test_links(&dir, links.clone()).await;
    if fresh.is_empty() {
        wlog!("пул: live-проверка не дала результатов — статусы не меняю");
        return;
    }
    let by_link: HashMap<String, (bool, Option<u64>, Option<String>)> = fresh
        .iter()
        .map(|entry| (entry.link.clone(), (entry.ok, entry.ms, entry.ip.clone())))
        .collect();
    let mut alive = 0usize;
    if let Ok(mut pool) = state.pool.lock() {
        for entry in pool.entries.iter_mut().filter(|entry| entry.ok) {
            match by_link.get(&entry.link) {
                Some((ok, ms, ip)) => {
                    entry.ok = *ok;
                    entry.ms = *ms;
                    entry.ip = ip.clone();
                    if *ok {
                        alive += 1;
                    }
                }
                None => {
                    entry.ok = false;
                    entry.ms = None;
                    entry.ip = None;
                }
            }
        }
    }
    save_pool_state(state);
    wlog!("пул: live-проверка — рабочих {alive} из {}", links.len());
}

async fn test_links(dir: &PathBuf, links: Vec<String>) -> Vec<PoolEntry> {
    // 1) per-link xray -test: битые конфиги не роняют общий тест
    let mut prepared: Vec<Candidate> = Vec::new();
    for link in links.into_iter().take(MAX_TEST) {
        let Ok(parsed) = link::parse_any(&link) else {
            continue;
        };
        let candidate = Candidate { link, parsed };
        if validate_one(dir, &candidate).await.unwrap_or(false) {
            prepared.push(candidate);
        }
    }
    if prepared.is_empty() {
        return Vec::new();
    }

    // 2) батчи по TEST_BATCH: ограниченное число inbound/outbound и свежие
    // свободные порты на каждый батч — старые/зависшие тестовые xray не мешают.
    let mut results: Vec<PoolEntry> = Vec::with_capacity(prepared.len());
    let total_batches = prepared.len().div_ceil(TEST_BATCH);
    for (batch_no, chunk) in prepared.chunks(TEST_BATCH).enumerate() {
        let Some(base) = free_port_base(chunk.len()) else {
            wlog!("пул: нет свободных портов для теста");
            results.extend(chunk.iter().map(failed_entry));
            continue;
        };
        let ports: Vec<u16> = (0..chunk.len()).map(|i| base + i as u16).collect();
        let mut inbounds = Vec::new();
        let mut outbounds = Vec::new();
        let mut rules = Vec::new();
        for (i, cand) in chunk.iter().enumerate() {
            inbounds.push(serde_json::json!({
                "listen": "127.0.0.1",
                "port": ports[i],
                "protocol": "http",
                "tag": format!("in{i}")
            }));
            outbounds.push(link::build_outbound(&cand.parsed, &format!("out{i}")));
            rules.push(serde_json::json!({
                "type": "field",
                "inboundTag": [format!("in{i}")],
                "outboundTag": format!("out{i}")
            }));
        }
        let config = serde_json::json!({
            "log": { "loglevel": "none" },
            "inbounds": inbounds,
            "outbounds": outbounds,
            "routing": { "rules": rules }
        });
        let test_cfg = dir.join("xray-pool-test.json");
        if std::fs::write(
            &test_cfg,
            serde_json::to_string(&config).unwrap_or_default(),
        )
        .is_err()
        {
            results.extend(chunk.iter().map(failed_entry));
            continue;
        }
        if let Err(e) = ensure_test_engine(dir) {
            wlog!("пул: тестовый xray недоступен — {e:#}");
            let _ = std::fs::remove_file(&test_cfg);
            results.extend(chunk.iter().map(failed_entry));
            continue;
        }
        let mut child = match cmd_run()
            .current_dir(dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                wlog!("пул: не удалось запустить тестовый xray — {e}");
                let _ = std::fs::remove_file(&test_cfg);
                results.extend(chunk.iter().map(failed_entry));
                continue;
            }
        };
        if wait_ports(&ports, Duration::from_secs(8)).await {
            let probes =
                futures_util::future::join_all(ports.iter().map(|p| probe_via_port(*p))).await;
            for (cand, probe) in chunk.iter().zip(probes) {
                results.push(entry_from_probe(cand, probe));
            }
        } else {
            wlog!("пул: батч {}/{total_batches} не поднял порты", batch_no + 1);
            results.extend(chunk.iter().map(failed_entry));
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        let _ = std::fs::remove_file(&test_cfg);
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    results
}

fn failed_entry(candidate: &Candidate) -> PoolEntry {
    PoolEntry {
        link: candidate.link.clone(),
        name: candidate.parsed.name.clone(),
        protocol: candidate.parsed.protocol.clone(),
        address: candidate.parsed.address.clone(),
        port: candidate.parsed.port,
        ok: false,
        ms: None,
        ip: None,
    }
}

fn entry_from_probe(candidate: &Candidate, probe: Option<(u64, String)>) -> PoolEntry {
    PoolEntry {
        link: candidate.link.clone(),
        name: candidate.parsed.name.clone(),
        protocol: candidate.parsed.protocol.clone(),
        address: candidate.parsed.address.clone(),
        port: candidate.parsed.port,
        ok: probe.is_some(),
        ms: probe.as_ref().map(|(ms, _)| *ms),
        ip: probe.map(|(_, ip)| ip),
    }
}

// ---------------- обновление пула ----------------

pub async fn refresh(state: &Arc<AppState>) -> Result<()> {
    {
        let mut pool = state.pool.lock().unwrap();
        if pool.testing {
            bail!("проверка уже идёт");
        }
        pool.testing = true;
        pool.error = None;
        pool.last_attempt_at = Some(chrono::Utc::now());
    }
    let result = refresh_inner(state).await;
    {
        let mut pool = state.pool.lock().unwrap();
        pool.testing = false;
        if let Err(e) = &result {
            pool.error = Some(e.to_string());
        }
    }
    if result.is_ok() {
        // Пул только что проверен: можно безопасно сравнить его с
        // сохранёнными Xray-конфигами и выбрать самый быстрый.
        crate::config_auto::spawn_once(state.clone());
    }
    result
}

async fn refresh_inner(state: &Arc<AppState>) -> Result<()> {
    let _guard = claim_test_slot()?;
    let subs = read_subscriptions(&state.store);
    if subs.is_empty() {
        bail!("нет подписок: добавьте URL");
    }
    let mut sources: Vec<Vec<String>> = Vec::new();
    for url in &subs {
        match safe_fetch_text(state, url).await {
            Ok(text) => {
                let links = parse_subscription_links(&text);
                wlog!("подписка {}: {} конфигов", host_of(url), links.len());
                sources.push(links);
            }
            Err(e) => wlog!("подписка {}: ошибка — {e}", host_of(url)),
        }
    }
    let sources: Vec<Vec<String>> = sources
        .into_iter()
        .map(|links| links.into_iter().take(MAX_PER_SOURCE).collect())
        .collect();
    let links = round_robin(sources);
    if links.is_empty() {
        bail!("в подписках не найдено поддерживаемых конфигов (vless://, ss://)");
    }
    wlog!(
        "пул: проверяю {} из {} конфигов...",
        links.len().min(MAX_TEST),
        links.len()
    );
    let dir = xray_dir()?;
    let mut entries = test_links(&dir, links).await;
    entries.sort_by(|a, b| {
        b.ok.cmp(&a.ok)
            .then(a.ms.unwrap_or(u64::MAX).cmp(&b.ms.unwrap_or(u64::MAX)))
    });
    let ok_count = entries.iter().filter(|e| e.ok).count();
    {
        let mut pool = state.pool.lock().unwrap();
        pool.entries = entries;
        pool.updated_at = Some(chrono::Utc::now());
        pool.tried.clear();
        pool.error = None;
    }
    save_pool_state(state);
    wlog!("пул обновлён: рабочих {ok_count}");
    Ok(())
}

fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|s| s.to_string()))
        .unwrap_or_else(|| url.to_string())
}

pub fn read_subscriptions(store: &crate::store::Store) -> Vec<String> {
    store.subscription_urls().unwrap_or_default()
}

pub fn write_subscriptions(store: &crate::store::Store, list: &[String]) -> anyhow::Result<()> {
    store.replace_subscription_urls(list)
}

// ---------------- пул: сохранение и применение ----------------

pub fn save_pool_state(state: &Arc<AppState>) {
    let _save_guard = state.pool_save.lock().unwrap();
    let (entries, updated, active) = {
        let pool = state.pool.lock().unwrap();
        (
            pool.entries.clone(),
            pool.updated_at.map(|t| t.to_rfc3339()),
            pool.active_link.clone(),
        )
    };
    let file = PoolStateFile {
        updated_at: updated,
        active_link: active,
        pool: entries,
    };
    if let Ok(text) = serde_json::to_string(&file) {
        if let Err(e) = state.store.save_pool_state_json(&text) {
            crate::wlog!("пул: не удалось сохранить состояние в БД — {e:#}");
        }
    }
}

pub fn load_pool_state(state: &Arc<AppState>) {
    let Ok(Some(text)) = state.store.pool_state_json() else {
        return;
    };
    let Ok(file) = serde_json::from_str::<PoolStateFile>(&text) else {
        return;
    };
    let mut pool = state.pool.lock().unwrap();
    pool.entries = file.pool;
    pool.updated_at = file
        .updated_at
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok())
        .map(|d| d.with_timezone(&chrono::Utc));
    pool.active_link = file.active_link;
}

fn best_index(entries: &[PoolEntry]) -> Option<usize> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.ok)
        .min_by_key(|(_, entry)| entry.ms.unwrap_or(u64::MAX))
        .map(|(index, _)| index)
}

/// Индекс самого быстрого рабочего конфига (по последнему тесту).
pub fn best_entry_index(state: &Arc<AppState>) -> Option<usize> {
    let pool = state.pool.lock().ok()?;
    best_index(&pool.entries)
}

/// Применяет лучший рабочий конфиг из уже проверенного пула.
pub fn auto_select_best(state: &Arc<AppState>) -> Result<link::LinkInfo> {
    let index = best_entry_index(state).context("в пуле нет проверенных рабочих конфигов")?;
    apply_entry(state, index)
}

pub fn apply_entry(state: &Arc<AppState>, index: usize) -> Result<link::LinkInfo> {
    let (entry, _link) = {
        let pool = state.pool.lock().unwrap();
        let Some(entry) = pool.entries.get(index) else {
            bail!("нет такого конфига в пуле");
        };
        (entry.clone(), entry.link.clone())
    };
    let parsed = link::parse_any(&entry.link)?;
    let info = link::link_info(&parsed);
    let _ = crate::vless::configs::clear_active(&state.store);
    crate::vless::configs::sync_pool_active(&state.store, &state.dir, &parsed)?;
    {
        let mut pool = state.pool.lock().unwrap();
        pool.active_link = Some(entry.link.clone());
        pool.last_rotate_at = Some(chrono::Utc::now());
    }
    if state.settings_snapshot().xray_enabled {
        state.xr.restart();
    }
    save_pool_state(state);
    wlog!(
        "применён конфиг из пула: {} ({} {}:{})",
        entry.name,
        info.protocol,
        info.address,
        info.port
    );
    Ok(info)
}

/// Применяет конфиг только после live-проверки трафика через него.
pub async fn apply_entry_checked(state: &Arc<AppState>, index: usize) -> Result<link::LinkInfo> {
    let (link_url, name) = {
        let pool = state.pool.lock().unwrap();
        let entry = pool
            .entries
            .get(index)
            .context("нет такого конфига в пуле")?;
        (entry.link.clone(), entry.name.clone())
    };
    let dir = xray_dir()?;
    let guard = claim_test_slot_wait(Duration::from_secs(60)).await?;
    let fresh = test_links(&dir, vec![link_url.clone()]).await;
    drop(guard);
    if fresh.is_empty() {
        bail!("не удалось проверить конфиг — тестовый xray не запустился");
    }
    let probe = &fresh[0];
    if !probe.ok {
        if let Ok(mut pool) = state.pool.lock() {
            if let Some(entry) = pool.entries.get_mut(index) {
                entry.ok = false;
                entry.ms = None;
                entry.ip = None;
            }
        }
        save_pool_state(state);
        wlog!("пул: конфиг «{name}» не проходит трафик — убран из доступных");
        bail!("конфиг не проходит трафик — убран из доступных");
    }
    if let Ok(mut pool) = state.pool.lock() {
        if let Some(entry) = pool.entries.get_mut(index) {
            entry.ok = true;
            entry.ms = probe.ms;
            entry.ip = probe.ip.clone();
        }
    }
    apply_entry(state, index)
}

/// Автовосстановление: при мёртвом VLESS применить рабочий конфиг из пула.
/// Не чаще раза в минуту; после исчерпания кандидатов — перекачать подписки.
pub async fn maybe_auto_recover(state: &Arc<AppState>, reason: &str) -> bool {
    let settings = state.settings_snapshot();
    if !settings.auto_rotate {
        return false;
    }
    // Автовыбор конфигов уже проверяет сохранённые конфиги и пул. Не
    // конкурируем с ним за тестовый xray — иначе оба цикла тратят проверку
    // впустую и канал остаётся мёртвым до следующего таймера.
    if state.config_auto_running.load(Ordering::SeqCst) {
        return false;
    }
    // Пользователь явно выбрал сохранённый Xray-конфиг — пул не должен
    // незаметно заменять его своим кандидатом.
    if crate::vless::configs::user_selected_active(&state.store).is_some() {
        return false;
    }
    let now = chrono::Utc::now();
    {
        let pool = state.pool.lock().unwrap();
        if pool.testing {
            return false;
        }
        if let Some(last) = pool.last_rotate_at {
            if (now - last).num_seconds() < 60 {
                return false;
            }
        }
    }
    // пул устарел или пуст — обновляем
    let stale = {
        let pool = state.pool.lock().unwrap();
        let no_ok = !pool.entries.iter().any(|e| e.ok);
        let stale = match pool.updated_at {
            Some(t) => (now - t).num_seconds() > (settings.auto_pool_refresh_hours * 3600.0) as i64,
            None => true,
        };
        let attempt_ok = match pool.last_attempt_at {
            Some(t) => (now - t).num_seconds() > 90,
            None => true,
        };
        (no_ok || stale) && attempt_ok
    };
    if stale {
        wlog!("автовосстановление ({reason}): пул устарел/пуст — обновляю подписки");
        let _ = refresh(state).await;
    }
    let candidate = {
        let mut pool = state.pool.lock().unwrap();
        if let Some(cycle) = pool.rotate_cycle_at {
            if (now - cycle).num_seconds() > 900 {
                pool.tried.clear();
                pool.rotate_cycle_at = Some(now);
            }
        } else {
            pool.rotate_cycle_at = Some(now);
        }
        let active = pool.active_link.clone();
        let idx = pool.entries.iter().position(|e| {
            e.ok && Some(&e.link) != active.as_ref() && !pool.tried.contains(&e.link)
        });
        idx.map(|i| {
            let entry = pool.entries[i].clone();
            pool.tried.insert(entry.link.clone());
            (i, entry)
        })
    };
    let Some((index, entry)) = candidate else {
        let mut pool = state.pool.lock().unwrap();
        if !pool.tried.is_empty() {
            pool.tried.clear();
            wlog!("автовосстановление: все рабочие кандидаты испробованы");
        }
        return false;
    };
    // Сохранённый статус мог устареть — перед применением проверяем
    // кандидата живым трафиком через временный Xray.
    match apply_entry_checked(state, index).await {
        Ok(info) => {
            wlog!(
                "автовосстановление ({reason}): VLESS → {} ({} {}:{}, {} мс)",
                entry.name,
                info.protocol,
                info.address,
                info.port,
                entry.ms.unwrap_or(0)
            );
            true
        }
        Err(e) => {
            wlog!(
                "автовосстановление: кандидат «{}» не подошёл — {e}",
                entry.name
            );
            false
        }
    }
}

/// Плановое автообновление подписок (при старте и по расписанию).
pub fn spawn_scheduler(state: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(40)).await;
        loop {
            let settings = state.settings_snapshot();
            let mut refreshed = false;
            if settings.auto_pool_refresh_hours > 0.0 {
                let now = chrono::Utc::now();
                let due = {
                    let pool = state.pool.lock().unwrap();
                    match pool.last_attempt_at {
                        Some(t) => {
                            (now - t).num_seconds()
                                > (settings.auto_pool_refresh_hours * 3600.0) as i64
                        }
                        None => true,
                    }
                };
                if due {
                    if let Err(e) = refresh(&state).await {
                        wlog!("плановое обновление пула: {e}");
                    }
                    refreshed = true;
                }
            }
            // Даже без полного обновления подписок проверяем, что уже
            // найденные рабочие конфиги всё ещё пропускают трафик.
            if !refreshed {
                revalidate_ok(&state).await;
            }
            tokio::time::sleep(Duration::from_secs(5 * 60)).await;
        }
    });
}

#[allow(dead_code)]
async fn drain(_s: &mut TcpStream) -> std::io::Result<usize> {
    let mut buf = [0u8; 1024];
    _s.read(&mut buf).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_base64_subs() {
        let plain =
            "# c\nvless://a@b:1?x=1#n\nss://YWVzOnA@1.2.3.4:1#x\nvmess://skip\ntrojan://skip\nhysteria2://no\n";
        let links = parse_subscription_links(plain);
        assert_eq!(links.len(), 4);
        assert!(links[0].starts_with("vless://"));

        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode("vless://a@b:1#n\n".as_bytes());
        let links = parse_subscription_links(&format!("{b64}\n"));
        assert_eq!(links.len(), 1);
    }

    #[test]
    fn round_robin_dedupes() {
        let out = round_robin(vec![
            vec!["a".into(), "b".into()],
            vec!["b".into(), "c".into()],
        ]);
        assert_eq!(out, vec!["a", "b", "c"]);
    }

    #[test]
    fn chooses_fastest_working_entry() {
        let entry = |ok, ms| PoolEntry {
            link: "vless://x".into(),
            name: "x".into(),
            protocol: "vless".into(),
            address: "example.com".into(),
            port: 443,
            ok,
            ms,
            ip: None,
        };
        let entries = vec![
            entry(true, Some(300)),
            entry(false, Some(10)),
            entry(true, Some(80)),
            entry(true, None),
        ];
        assert_eq!(best_index(&entries), Some(2));
        assert_eq!(best_index(&[]), None);
    }

    #[test]
    fn hwid_headers_are_present() {
        let headers = hwid_headers("0123456789abcdef0123456789abcdef");
        assert_eq!(
            headers.get("x-hwid").and_then(|v| v.to_str().ok()),
            Some("0123456789abcdef0123456789abcdef")
        );
        assert!(headers.get("x-device-os").is_some());
        assert!(headers.get("x-ver-os").is_some());
        assert!(headers.get("x-device-model").is_some());
    }

    #[tokio::test]
    async fn subscription_client_keeps_cookie_across_same_url_redirect() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for attempt in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let response = if attempt == 0 {
                    format!(
                        "HTTP/1.1 307 Temporary Redirect\r\n\
                         Location: http://{addr}/\r\n\
                         Set-Cookie: session=ok; Path=/; Max-Age=60\r\n\
                         Content-Length: 0\r\n\
                         Connection: close\r\n\r\n"
                    )
                } else {
                    assert!(request.contains("cookie: session=ok"));
                    let body = "vless://x";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });

        let client = no_redirect_client(None, "test-hwid", Arc::new(reqwest::cookie::Jar::default())).unwrap();
        let url = format!("http://{addr}/sub");
        let first = client.get(&url).send().await.unwrap();
        assert!(first.status().is_redirection());
        let second = client.get(&url).send().await.unwrap();
        assert_eq!(second.status(), reqwest::StatusCode::OK);
        assert_eq!(second.text().await.unwrap(), "vless://x");
        server.await.unwrap();
    }
}
