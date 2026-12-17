//! Автоподбор DPI-стратегии под конкретный домен: сначала проверяем уже
//! запущенный ciadpi, затем при неудаче прогоняем каталог и сохраняем
//! лучшую стратегию как per-domain и глобальный fallback.
use crate::router::state::{unix_now, Strategy};
use crate::router::strategies;

#[derive(Debug, Clone)]
pub struct DpiDomainProbe {
    pub ok: bool,
    pub strategy: Option<String>,
    pub error: Option<String>,
}

pub async fn probe_domain(
    data_dir: &std::path::Path,
    url: &url::Url,
    expect: Option<&str>,
    preferred: Option<&str>,
) -> DpiDomainProbe {
    let Some(ctx) = crate::router::context() else {
        return DpiDomainProbe {
            ok: false,
            strategy: None,
            error: Some("router mode disabled".into()),
        };
    };
    if ctx.data_dir != data_dir {
        return DpiDomainProbe {
            ok: false,
            strategy: None,
            error: Some("router data dir mismatch".into()),
        };
    }
    let file = ctx.file_snapshot();
    if !file.settings.dpi_enabled {
        return DpiDomainProbe {
            ok: false,
            strategy: None,
            error: Some("DPI выключен".into()),
        };
    }

    // 1) Уже запущенный ciadpi нужной стратегии (per-domain пул портов).
    let preferred_id = preferred
        .map(str::to_string)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| file.settings.dpi_strategy.clone());
    let ports = ctx.byedpi_ports();
    let active_strategy = if ports.contains_key(&preferred_id) {
        preferred_id.clone()
    } else if ports.contains_key(&file.settings.dpi_strategy) {
        file.settings.dpi_strategy.clone()
    } else {
        ports
            .keys()
            .min()
            .cloned()
            .unwrap_or_else(|| preferred_id.clone())
    };
    if let Some(port) = ports.get(&active_strategy).copied() {
        let proxy = format!("socks5h://127.0.0.1:{port}");
        let outcome = crate::probe_util::fetch_probe(url, expect, Some(&proxy)).await;
        if outcome.ok {
            return DpiDomainProbe {
                ok: true,
                strategy: Some(active_strategy),
                error: None,
            };
        }
    }

    // 2) Перебираем каталог Zaprett byedpi, начиная с предпочтительной
    //    стратегии домена/глобальной.
    let preferred = preferred
        .map(str::to_string)
        .unwrap_or_else(|| file.settings.dpi_strategy.clone());
    let mut list: Vec<Strategy> = file.strategies.clone();
    list.sort_by_key(|strategy| {
        let pref = if strategy.id == preferred { 0 } else { 1 };
        let available = match strategy.available {
            Some(true) => 0,
            None => 1,
            Some(false) => 2,
        };
        (
            pref,
            available,
            strategy.latency_ms.unwrap_or(u64::MAX / 4),
        )
    });
    if list.is_empty() {
        return DpiDomainProbe {
            ok: false,
            strategy: None,
            error: Some("каталог DPI-стратегий пуст".into()),
        };
    }
    let results = strategies::test_strategies(
        &ctx.data_dir,
        list,
        3,
        url.as_str(),
        expect,
    )
    .await;

    // 3) Свежий снапшот, чтобы не перетереть параллельные изменения
    //    пользователя; обновляем только результаты стратегий и при
    //    необходимости глобальный fallback.
    let mut fresh = ctx.file_snapshot();
    let now = unix_now();
    let mut best: Option<(String, u64)> = None;
    for result in &results {
        if let Some(strategy) = fresh.strategies.iter_mut().find(|s| s.id == result.id) {
            strategy.latency_ms = result.latency_ms;
            strategy.available = Some(result.latency_ms.is_some());
            strategy.last_error = result.error.clone();
            strategy.checked_at = now;
        }
        if let Some(ms) = result.latency_ms {
            if best
                .as_ref()
                .map(|(_, best_ms)| ms < *best_ms)
                .unwrap_or(true)
            {
                best = Some((result.id.clone(), ms));
            }
        }
    }
    if let Some((id, _)) = &best {
        if fresh.settings.dpi_strategy != *id {
            fresh.settings.dpi_strategy = id.clone();
        }
    }
    fresh.normalize();
    let _ = ctx.save_file(&fresh);
    crate::router::notify_apply();
    match best {
        Some((id, _)) => DpiDomainProbe {
            ok: true,
            strategy: Some(id),
            error: None,
        },
        None => DpiDomainProbe {
            ok: false,
            strategy: None,
            error: Some("ни одна DPI-стратегия не прошла контентную пробу".into()),
        },
    }
}

pub fn router_dpi_available(data_dir: &std::path::Path) -> bool {
    let Some(ctx) = crate::router::context() else {
        return false;
    };
    ctx.data_dir == data_dir
        && ctx.file_snapshot().settings.dpi_enabled
        && !ctx.byedpi_ports().is_empty()
}
