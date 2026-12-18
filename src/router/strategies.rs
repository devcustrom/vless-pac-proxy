use std::fs::File;
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::router::engines::ensure_ciadpi;
use crate::router::state::{random_hex, RouterFileState, Strategy};

const INDEX_URL: &str =
    "https://raw.githubusercontent.com/CherretGit/zaprett-repo/refs/heads/main/index.json";
const STRATEGY_BASE: &str =
    "https://raw.githubusercontent.com/CherretGit/zaprett-repo/refs/heads/main/files/strategies/byedpi/";

/// Базовая generic-стратегия (без привязки к сервису).
pub const DEFAULT_STRATEGY_ARGS: &str = "-o 2 --auto=t,r,a,s -d 2";

pub fn standalone_strategies() -> Vec<Strategy> {
    let now = crate::router::state::unix_now();
    vec![
        Strategy {
            id: "strategy-default".into(),
            name: "strategy-default".into(),
            args: DEFAULT_STRATEGY_ARGS.into(),
            source: "builtin".into(),
            latency_ms: None,
            available: None,
            last_error: None,
            checked_at: now,
        },
        Strategy {
            id: "light".into(),
            name: "Лёгкая (disorder 1)".into(),
            args: "--disorder 1".into(),
            source: "builtin".into(),
            latency_ms: None,
            available: None,
            last_error: None,
            checked_at: now,
        },
        Strategy {
            id: "aggressive".into(),
            name: "Агрессивная".into(),
            args: "--split 1+s --disorder 3+s --auto=torst".into(),
            source: "builtin".into(),
            latency_ms: None,
            available: None,
            last_error: None,
            checked_at: now,
        },
    ]
}

pub fn standalone_args(id: &str) -> Vec<String> {
    for item in standalone_strategies() {
        if item.id == id {
            return parse_args(&item.args);
        }
    }
    parse_args(DEFAULT_STRATEGY_ARGS)
}

pub fn builtin_strategies() -> Vec<Strategy> {
    vec![
        Strategy {
            id: "strategy-default".into(),
            name: "strategy-default".into(),
            args: DEFAULT_STRATEGY_ARGS.into(),
            source: "builtin".into(),
            latency_ms: None,
            available: None,
            last_error: None,
            checked_at: 0,
        },
        Strategy {
            id: "light".into(),
            name: "Лёгкая (disorder 1)".into(),
            args: "--disorder 1".into(),
            source: "builtin".into(),
            latency_ms: None,
            available: None,
            last_error: None,
            checked_at: 0,
        },
        Strategy {
            id: "aggressive".into(),
            name: "Агрессивная".into(),
            args: "--split 1+s --disorder 3+s --auto=torst".into(),
            source: "builtin".into(),
            latency_ms: None,
            available: None,
            last_error: None,
            checked_at: 0,
        },
    ]
}

pub fn ensure_builtins(state: &mut RouterFileState) {
    for builtin in builtin_strategies() {
        if !state.strategies.iter().any(|s| s.id == builtin.id) {
            state.strategies.push(builtin);
        }
    }
}

pub fn parse_args(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut has_token = false;
    for ch in raw.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
                has_token = true;
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    has_token = true;
                } else if ch.is_whitespace() {
                    if has_token {
                        tokens.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                } else {
                    current.push(ch);
                    has_token = true;
                }
            }
        }
    }
    if has_token {
        tokens.push(current);
    }
    tokens
        .into_iter()
        .filter(|t| {
            !t.trim().is_empty()
                && t != "$hostlist"
                && t != "$ipset"
                && !t.starts_with('#')
        })
        .collect()
}

pub fn args_for(state: &RouterFileState, id: &str) -> Vec<String> {
    if id == "light" {
        return parse_args("--disorder 1");
    }
    if id == "aggressive" {
        return parse_args("--split 1+s --disorder 3+s --auto=torst");
    }
    if id == "medium" {
        return parse_args(DEFAULT_STRATEGY_ARGS);
    }
    if let Some(strategy) = state.strategies.iter().find(|s| s.id == id) {
        let parsed = parse_args(&strategy.args);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if let Some(fallback) = state.strategies.iter().find(|s| s.id == "strategy-default") {
        let parsed = parse_args(&fallback.args);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    parse_args(DEFAULT_STRATEGY_ARGS)
}

pub fn strategy_name(state: &RouterFileState, id: &str) -> String {
    if id == "medium" {
        return "strategy-default".into();
    }
    state
        .strategies
        .iter()
        .find(|s| s.id == id)
        .map(|s| s.name.clone())
        .unwrap_or_else(|| id.to_string())
}

/// Объединяет загруженный каталог Zaprett с текущим состоянием: встроенные
/// light/aggressive остаются первыми, результаты проверок сохраняются для
/// стратегий с теми же аргументами. Возвращает true, если список изменился.
pub fn merge_fetched(
    state: &mut RouterFileState,
    fetched: Vec<Strategy>,
    now: i64,
) -> bool {
    if fetched.is_empty() {
        return false;
    }
    let old = state.strategies.clone();
    let mut merged = Vec::new();
    for builtin in builtin_strategies() {
        if builtin.id == "strategy-default" {
            continue;
        }
        merged.push(
            old.iter()
                .find(|s| s.id == builtin.id)
                .cloned()
                .unwrap_or(builtin),
        );
    }
    for strategy in fetched {
        let updated = if let Some(previous) = old.iter().find(|s| s.id == strategy.id) {
            if previous.args == strategy.args {
                Strategy {
                    latency_ms: previous.latency_ms,
                    available: previous.available,
                    last_error: previous.last_error.clone(),
                    checked_at: previous.checked_at,
                    ..strategy
                }
            } else {
                strategy
            }
        } else {
            strategy
        };
        if !merged.iter().any(|s| s.id == updated.id) {
            merged.push(updated);
        }
    }
    state.strategies = merged;
    state.strategies_updated_at = now;
    state.normalize();
    true
}

/// How long fetched Zaprett strategies stay fresh (same as Android).
pub const CATALOG_TTL_SECS: i64 = 24 * 60 * 60;

pub fn needs_refresh(state: &RouterFileState, now: i64) -> bool {
    let has_remote = state
        .strategies
        .iter()
        .any(|strategy| strategy.source != "builtin");
    !has_remote
        || state.strategies_updated_at <= 0
        || now.saturating_sub(state.strategies_updated_at) >= CATALOG_TTL_SECS
}

pub async fn refresh_strategies() -> Result<Vec<Strategy>> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(format!("wireproxy-router/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let index_text = client
        .get(INDEX_URL)
        .send()
        .await
        .context("не удалось загрузить index.json Zaprett")?
        .error_for_status()?
        .text()
        .await?;
    let index: Value = serde_json::from_str(&index_text)?;
    let mut ids = Vec::new();
    if let Some(items) = index.get("items").and_then(Value::as_array) {
        for item in items {
            if item.get("type").and_then(Value::as_str) != Some("byedpi") {
                continue;
            }
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                let id = id.trim();
                if !id.is_empty() && !ids.iter().any(|x: &String| x == id) {
                    ids.push(id.to_string());
                }
            }
        }
    }
    if ids.is_empty() {
        bail!("в репозитории Zaprett не найдены byedpi-стратегии");
    }
    let mut result = Vec::new();
    for id in ids {
        let url = format!("{STRATEGY_BASE}{id}.txt");
        let text = match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => resp.text().await.unwrap_or_default(),
            _ => continue,
        };
        let args = text.trim().to_string();
        if args.is_empty() || parse_args(&args).is_empty() {
            continue;
        }
        result.push(Strategy {
            id: id.clone(),
            name: id,
            args,
            source: "zaprett".into(),
            latency_ms: None,
            available: None,
            last_error: None,
            checked_at: 0,
        });
    }
    if result.is_empty() {
        bail!("стратегии Zaprett не загрузились");
    }
    Ok(result)
}

fn pick_free_port(preferred: u16) -> u16 {
    for port in preferred..=preferred.saturating_add(16) {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    preferred
}

pub struct StrategyTestResult {
    pub id: String,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
}

pub async fn test_strategies(
    data_dir: &Path,
    strategies: Vec<Strategy>,
    concurrency: usize,
    target_url: &str,
    expect: Option<&str>,
) -> Vec<StrategyTestResult> {
    let parsed_url = match crate::probe_util::parse_probe_url(Some(target_url), "") {
        Ok(url) => url,
        Err(error) => {
            return strategies
                .into_iter()
                .map(|s| StrategyTestResult {
                    id: s.id,
                    latency_ms: None,
                    error: Some(format!("{error:#}")),
                })
                .collect()
        }
    };
    if let Err(error) = crate::probe_util::validate_probe_url(&parsed_url).await {
        return strategies
            .into_iter()
            .map(|s| StrategyTestResult {
                id: s.id,
                latency_ms: None,
                error: Some(format!("{error:#}")),
            })
            .collect();
    }
    let binary = match ensure_ciadpi(data_dir).await {
        Ok(path) => path,
        Err(error) => {
            return strategies
                .into_iter()
                .map(|s| StrategyTestResult {
                    id: s.id,
                    latency_ms: None,
                    error: Some(format!("{error:#}")),
                })
                .collect();
        }
    };
    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency.max(1)));
    let mut join = tokio::task::JoinSet::new();
    for (index, strategy) in strategies.into_iter().enumerate() {
        let binary = binary.clone();
        let semaphore = semaphore.clone();
        let port = pick_free_port(1400 + ((index % 20) as u16) * 20);
        let data_dir = data_dir.to_path_buf();
        let parsed_url = parsed_url.clone();
        let expect = expect.map(str::to_string);
        join.spawn(async move {
            let _permit = semaphore.acquire_owned().await.ok();
            let result = test_one(
                &data_dir,
                &binary,
                &strategy,
                port,
                &parsed_url,
                expect.as_deref(),
            )
            .await;
            StrategyTestResult {
                id: strategy.id,
                latency_ms: result.0,
                error: result.1,
            }
        });
    }
    let mut out = Vec::new();
    while let Some(item) = join.join_next().await {
        if let Ok(result) = item {
            out.push(result);
        }
    }
    out
}

async fn test_one(
    data_dir: &Path,
    binary: &Path,
    strategy: &Strategy,
    port: u16,
    target_url: &url::Url,
    expect: Option<&str>,
) -> (Option<u64>, Option<String>) {
    let tokens = parse_args(&strategy.args);
    if tokens.is_empty() {
        return (None, Some("пустые аргументы".into()));
    }
    let log_path = data_dir.join(format!("strategy-{}.log", random_hex(4)));
    let log = match File::create(&log_path) {
        Ok(file) => file,
        Err(error) => return (None, Some(format!("лог: {error}"))),
    };
    let mut cmd = tokio::process::Command::new(binary);
    cmd.arg("--ip")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        .arg("-I")
        .arg("0.0.0.0")
        .arg("-x")
        .arg("0")
        .args(&tokens);
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    let mut child = match cmd
        .stdout(std::process::Stdio::from(log))
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return (None, Some(format!("запуск ciadpi: {error}"))),
    };
    let ready = wait_ready(&mut child, port, Duration::from_millis(2500)).await;
    if !ready {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return (None, Some("ciadpi не открыл порт".into()));
    }
    let started = Instant::now();
    let proxy = format!("socks5h://127.0.0.1:{port}");
    let outcome = crate::probe_util::fetch_probe(target_url, expect, Some(&proxy)).await;
    let result = if outcome.ok {
        let ms = started.elapsed().as_millis() as u64;
        (Some(ms.max(1)), None)
    } else {
        (
            None,
            outcome
                .error
                .or_else(|| Some(format!("HTTP {}", outcome.code))),
        )
    };
    let _ = child.kill().await;
    let _ = child.wait().await;
    let _ = std::fs::remove_file(log_path);
    result
}

async fn wait_ready(child: &mut tokio::process::Child, port: u16, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return false;
        }
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}
