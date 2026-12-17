//! Desktop-адаптер обхода DPI: локальный процесс ByeDPI/`ciadpi`.
//! Запускает один глобальный fallback-процесс, к которому smart proxy
//! направляет домены, решённые route_plan как `dpi`. На router-режиме
//! используется отдельный per-domain пул в `router::runtime`.
use std::fs::{self, OpenOptions};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::router::engines::ensure_ciadpi;
use crate::router::strategies;
use crate::state::AppState;

const PREFERRED_PORT: u16 = 11081;
static ACTIVE_PORT: AtomicU16 = AtomicU16::new(0);

#[derive(Default)]
struct EngineState {
    child: Option<Child>,
    strategy: String,
    data_dir: Option<PathBuf>,
}

fn state() -> &'static Mutex<EngineState> {
    static STATE: OnceLock<Mutex<EngineState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(EngineState::default()))
}

fn apply_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

pub fn active_port() -> Option<u16> {
    let port = ACTIVE_PORT.load(Ordering::SeqCst);
    (port > 0).then_some(port)
}

pub fn current_strategy() -> String {
    state()
        .lock()
        .map(|guard| guard.strategy.clone())
        .unwrap_or_default()
}

fn kill_child(child: &mut Child) {
    let alive = matches!(child.try_wait(), Ok(None));
    #[cfg(unix)]
    if alive {
        let pid = child.id();
        if pid > 0 {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
    }
    if alive {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Останавливает локальный ciadpi (вызывается при выходе/выключении DPI).
pub fn stop() {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut child) = guard.child.take() {
        kill_child(&mut child);
    }
    guard.strategy.clear();
    guard.data_dir = None;
    ACTIVE_PORT.store(0, Ordering::SeqCst);
}

fn pick_free_port(preferred: u16) -> u16 {
    for port in preferred..=preferred.saturating_add(24) {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    preferred
}

async fn wait_port(child: &mut Child, port: u16, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return false;
        }
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
    false
}

/// Применяет настройку `dpi_enabled`: запускает или останавливает ciadpi.
pub async fn apply(st: &Arc<AppState>) -> Result<Option<u16>> {
    let _guard = apply_lock().lock().await;
    let settings = st.settings_snapshot();
    stop();
    if !settings.dpi_enabled {
        return Ok(None);
    }
    let data_dir = st.dir.clone();
    let strategy = settings.dpi_strategy.clone();
    let binary = ensure_ciadpi(&data_dir).await?;
    let port = pick_free_port(PREFERRED_PORT);
    let tokens = strategies::standalone_args(&strategy);
    let logs = data_dir.join("logs");
    fs::create_dir_all(&logs).ok();
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("ciadpi.log"))
        .ok();
    let mut command = Command::new(&binary);
    command
        .arg("--ip")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        .arg("-x")
        .arg("0")
        .args(&tokens)
        .stdin(Stdio::null());
    match log {
        Some(file) => {
            let out = file.try_clone().context("лог ciadpi: stdout")?;
            command.stdout(Stdio::from(out)).stderr(Stdio::from(file));
        }
        None => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("не удалось запустить {}", binary.display()))?;
    if !wait_port(&mut child, port, Duration::from_secs(3)).await {
        kill_child(&mut child);
        bail!("ciadpi не открыл порт {port}");
    }
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard.child = Some(child);
    guard.strategy = strategy;
    guard.data_dir = Some(data_dir);
    ACTIVE_PORT.store(port, Ordering::SeqCst);
    crate::wlog!("dpi: ciadpi запущен :{port}");
    Ok(Some(port))
}

/// Автоподбор: прогоняет стратегии по домену из списка (или с кастомным
/// probeUrl) и сохраняет лучшую как глобальный fallback.
pub async fn auto_select(st: &Arc<AppState>) -> Result<Option<String>> {
    let state_map = st.store.domain_states().unwrap_or_default();
    let tracked = crate::route_auto::tracked_domains(st);
    let mut target: Option<(String, Option<String>)> = None;
    for domain in &tracked {
        let state = state_map.get(domain);
        if let Some(raw) = state.and_then(|item| item.probe_url.clone()) {
            target = Some((raw, state.and_then(|item| item.probe_expect.clone())));
            break;
        }
        if state.map(|item| item.direct_broken).unwrap_or(false) {
            target = Some((
                format!("https://{domain}/"),
                state.and_then(|item| item.probe_expect.clone()),
            ));
            break;
        }
    }
    if target.is_none() {
        if let Some(domain) = tracked.first() {
            target = Some((format!("https://{domain}/"), None));
        }
    }
    let Some((target_url, expect)) = target else {
        bail!("Добавьте домен в «Маршрутизация» для автоподбора DPI-стратегии");
    };
    let results = strategies::test_strategies(
        &st.dir,
        strategies::standalone_strategies(),
        3,
        &target_url,
        expect.as_deref(),
    )
    .await;
    let best = results
        .iter()
        .filter_map(|result| result.latency_ms.map(|ms| (result.id.clone(), ms)))
        .min_by_key(|(_, ms)| *ms)
        .map(|(id, _)| id);
    if let Some(id) = &best {
        st.update_settings(|settings| settings.dpi_strategy = id.clone())?;
        apply(st).await?;
    }
    Ok(best)
}

/// Проверка контентной пробы через активный desktop ciadpi.
pub async fn probe_active(url: &url::Url, expect: Option<&str>) -> Option<bool> {
    let port = active_port()?;
    let proxy = format!("socks5h://127.0.0.1:{port}");
    let outcome = crate::probe_util::fetch_probe(url, expect, Some(&proxy)).await;
    Some(outcome.ok)
}

pub fn strategy_display_name(id: &str) -> String {
    strategies::standalone_strategies()
        .into_iter()
        .find(|item| item.id == id)
        .map(|item| item.name)
        .unwrap_or_else(|| id.to_string())
}
