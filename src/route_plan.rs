//! Единая продуктовая логика выбора маршрута домена:
//! `auto: direct → DPI → VPN`, override `direct` / `dpi` / `vpn`,
//! пометка «Напрямую не открывается» и fallback при выключенных/недоступных
//! способах. Не содержит сервис-специфичных исключений.
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::store::{DomainSets, DomainState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteMethod {
    Direct,
    Dpi,
    Vpn,
}

impl RouteMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Dpi => "dpi",
            Self::Vpn => "vpn",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteOverride {
    Auto,
    Direct,
    Dpi,
    Vpn,
}

impl RouteOverride {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Direct => "direct",
            Self::Dpi => "dpi",
            Self::Vpn => "vpn",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MethodAvailability {
    pub vpn: bool,
    pub dpi: bool,
}

#[derive(Debug, Clone)]
pub struct ResolvedRoute {
    pub override_mode: RouteOverride,
    pub method: RouteMethod,
    pub direct_broken: bool,
    pub dpi_strategy: Option<String>,
    pub reason: String,
}

fn suffix_candidates(domain: &str) -> Vec<String> {
    let mut current = domain.trim().to_ascii_lowercase();
    current = current.trim_end_matches('.').to_string();
    let mut out = Vec::new();
    while !current.is_empty() {
        out.push(current.clone());
        match current.find('.') {
            Some(index) => current = current[index + 1..].to_string(),
            None => break,
        }
    }
    out
}

/// Override берётся по самому специфичному совпадению суффикса; при
/// конфликте в одном и том же узле приоритет direct > vpn > dpi.
pub fn route_override_for(domain: &str, sets: &DomainSets) -> RouteOverride {
    let direct: std::collections::HashSet<String> =
        sets.direct.iter().map(|d| d.to_ascii_lowercase()).collect();
    let vpn: std::collections::HashSet<String> =
        sets.vpn_only.iter().map(|d| d.to_ascii_lowercase()).collect();
    let dpi: std::collections::HashSet<String> =
        sets.dpi.iter().map(|d| d.to_ascii_lowercase()).collect();
    for candidate in suffix_candidates(domain) {
        if direct.contains(&candidate) {
            return RouteOverride::Direct;
        }
        if vpn.contains(&candidate) {
            return RouteOverride::Vpn;
        }
        if dpi.contains(&candidate) {
            return RouteOverride::Dpi;
        }
    }
    RouteOverride::Auto
}

/// Находит состояние по самому специфичному суффиксу (родительский домен
/// наследует настройки поддоменам).
pub fn state_for<'a>(
    domain: &str,
    states: &'a HashMap<String, DomainState>,
) -> Option<&'a DomainState> {
    for candidate in suffix_candidates(domain) {
        if let Some(state) = states.get(&candidate) {
            return Some(state);
        }
    }
    None
}

pub fn resolve_route(
    domain: &str,
    sets: &DomainSets,
    states: &HashMap<String, DomainState>,
    availability: MethodAvailability,
) -> ResolvedRoute {
    let override_mode = route_override_for(domain, sets);
    let state = state_for(domain, states);
    let direct_broken = state.map(|s| s.direct_broken).unwrap_or(false);
    let dpi_strategy = state.and_then(|s| s.dpi_strategy.clone());
    let dpi_failed = state.and_then(|s| s.dpi_ok).map(|ok| !ok).unwrap_or(false);

    let (method, reason) = match override_mode {
        RouteOverride::Direct => (RouteMethod::Direct, "override: напрямую".into()),
        RouteOverride::Vpn => {
            if availability.vpn {
                (RouteMethod::Vpn, "override: только VPN".into())
            } else if availability.dpi && !dpi_failed {
                (RouteMethod::Dpi, "VPN недоступен → DPI".into())
            } else {
                (RouteMethod::Direct, "VPN недоступен → напрямую".into())
            }
        }
        RouteOverride::Dpi => {
            if availability.dpi && !dpi_failed {
                (RouteMethod::Dpi, "override: DPI".into())
            } else if availability.vpn {
                (RouteMethod::Vpn, "DPI не помог/выключен → VPN".into())
            } else if availability.dpi {
                (RouteMethod::Dpi, "нет VPN → DPI".into())
            } else {
                (RouteMethod::Direct, "нет DPI/VPN → напрямую".into())
            }
        }
        RouteOverride::Auto => {
            let dpi_proven = state.and_then(|s| s.dpi_ok) == Some(true);
            if !direct_broken {
                (RouteMethod::Direct, "напрямую доступно".into())
            } else if availability.dpi && dpi_proven {
                (RouteMethod::Dpi, "напрямую не открывается → DPI (проверено)".into())
            } else if availability.vpn {
                (
                    RouteMethod::Vpn,
                    if dpi_failed {
                        "DPI не сработал → VPN".into()
                    } else if availability.dpi {
                        "DPI не подтверждён → VPN".into()
                    } else {
                        "DPI выключен → VPN".into()
                    },
                )
            } else if availability.dpi && !dpi_failed {
                (RouteMethod::Dpi, "нет VPN → DPI".into())
            } else if availability.dpi {
                (RouteMethod::Dpi, "нет VPN → DPI (последняя попытка)".into())
            } else {
                (RouteMethod::Direct, "DPI/VPN выключены → напрямую".into())
            }
        }
    };
    ResolvedRoute {
        override_mode,
        method,
        direct_broken,
        dpi_strategy,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sets() -> DomainSets {
        DomainSets {
            extra: vec!["example.com".into(), "youtube.com".into()],
            direct: vec!["direct.test".into()],
            vpn_only: vec!["onlyvpn.test".into()],
            dpi: vec!["onlydpi.test".into()],
        }
    }

    #[test]
    fn auto_direct_until_broken_then_dpi_then_vpn() {
        let s = sets();
        let both = MethodAvailability {
            vpn: true,
            dpi: true,
        };
        let mut states = HashMap::new();
        let r = resolve_route("youtube.com", &s, &states, both);
        assert_eq!(r.method, RouteMethod::Direct);

        states.insert(
            "youtube.com".into(),
            DomainState {
                domain: "youtube.com".into(),
                direct_broken: true,
                ..DomainState::default()
            },
        );
        // DPI не подтверждён, но VPN есть — выбираем стабильный VPN.
        let r = resolve_route("www.youtube.com", &s, &states, both);
        assert_eq!(r.method, RouteMethod::Vpn);

        // DPI доказан проверкой — можно использовать DPI.
        states.get_mut("youtube.com").unwrap().dpi_ok = Some(true);
        let r = resolve_route("youtube.com", &s, &states, both);
        assert_eq!(r.method, RouteMethod::Dpi);

        states.get_mut("youtube.com").unwrap().dpi_ok = Some(false);
        let r = resolve_route("youtube.com", &s, &states, both);
        assert_eq!(r.method, RouteMethod::Vpn);

        // DPI выключен → сразу VPN.
        let no_dpi = MethodAvailability {
            vpn: true,
            dpi: false,
        };
        let r = resolve_route("youtube.com", &s, &states, no_dpi);
        assert_eq!(r.method, RouteMethod::Vpn);
    }

    #[test]
    fn overrides_and_fallbacks() {
        let s = sets();
        let states = HashMap::new();
        let both = MethodAvailability {
            vpn: true,
            dpi: true,
        };
        assert_eq!(
            resolve_route("sub.direct.test", &s, &states, both).method,
            RouteMethod::Direct
        );
        assert_eq!(
            resolve_route("sub.onlyvpn.test", &s, &states, both).method,
            RouteMethod::Vpn
        );
        let no_vpn = MethodAvailability {
            vpn: false,
            dpi: true,
        };
        assert_eq!(
            resolve_route("onlyvpn.test", &s, &states, no_vpn).method,
            RouteMethod::Dpi
        );
        let none = MethodAvailability {
            vpn: false,
            dpi: false,
        };
        assert_eq!(
            resolve_route("onlyvpn.test", &s, &states, none).method,
            RouteMethod::Direct
        );
        assert_eq!(
            resolve_route("onlydpi.test", &s, &states, both).method,
            RouteMethod::Dpi
        );
    }
}
