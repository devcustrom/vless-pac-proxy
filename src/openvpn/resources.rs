//! Парсинг ресурсов OpenVPN-профиля и безопасная нормализация маршрутов.
//!
//! Ресурс профиля — это то, что wireproxy разрешает направлять в данный
//! туннель (CIDR/FQDN). Это источник истины для маршрутов: мы не применяем
//! default-route/push-route из конфига автоматически.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum OpenVpnResource {
    Cidr { value: String },
    Host { value: String },
}

impl OpenVpnResource {
    pub fn cidr(value: &str) -> Result<Self> {
        let value = normalize_cidr(value)?;
        Ok(Self::Cidr { value })
    }

    pub fn host(value: &str) -> Result<Self> {
        let value = normalize_host(value)?;
        Ok(Self::Host { value })
    }

    pub fn value(&self) -> &str {
        match self {
            Self::Cidr { value } | Self::Host { value } => value,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Cidr { .. } => "cidr",
            Self::Host { .. } => "host",
        }
    }

    pub fn normalized(self) -> Result<Self> {
        match self {
            Self::Cidr { value } => Self::cidr(&value),
            Self::Host { value } => Self::host(&value),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedOpenVpnHints {
    #[serde(default)]
    pub routes: Vec<String>,
    #[serde(default)]
    pub dns: Vec<String>,
    #[serde(default)]
    pub remote_hosts: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

pub fn parse_resources(raw: &[String]) -> Result<Vec<OpenVpnResource>> {
    let mut out = Vec::new();
    for item in raw {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let res = if item.contains('/') || item.parse::<IpAddr>().is_ok() {
            OpenVpnResource::cidr(item)?
        } else {
            OpenVpnResource::host(item)?
        };
        if !out
            .iter()
            .any(|existing: &OpenVpnResource| existing == &res)
        {
            out.push(res);
        }
    }
    Ok(out)
}

pub fn normalize_host(raw: &str) -> Result<String> {
    let host = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        bail!("пустой хост");
    }
    if host.parse::<IpAddr>().is_ok() {
        bail!("IP-адрес указывается как CIDR/маршрут");
    }
    if !host.contains('.') {
        bail!("хост должен быть доменным именем");
    }
    let ok = host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_');
    if !ok {
        bail!("некорректный хост: {raw}");
    }
    Ok(host)
}

pub fn normalize_cidr(raw: &str) -> Result<String> {
    let value = raw.trim();
    if value.is_empty() {
        bail!("пустой CIDR");
    }
    if let Some((ip, prefix)) = value.split_once('/') {
        let ip: IpAddr = ip
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("некорректный IP в CIDR: {raw}"))?;
        let prefix: u8 = prefix
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("некорректная маска CIDR: {raw}"))?;
        let max = match ip {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        if prefix > max {
            bail!("некорректная маска CIDR: {raw}");
        }
        let net = network_of(ip, prefix);
        return Ok(format!("{net}/{prefix}"));
    }
    let ip: IpAddr = value
        .parse()
        .map_err(|_| anyhow::anyhow!("некорректный IP/CIDR: {raw}"))?;
    let prefix = match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    Ok(format!("{ip}/{prefix}"))
}

pub fn cidr_contains(outer: &str, inner: &str) -> bool {
    let Some((o_ip, o_p)) = parse_cidr_parts(outer) else {
        return false;
    };
    let Some((i_ip, i_p)) = parse_cidr_parts(inner) else {
        return false;
    };
    match (o_ip, i_ip) {
        (IpAddr::V4(o), IpAddr::V4(i)) => {
            if o_p > i_p {
                return false;
            }
            let mask = ipv4_mask(o_p);
            (u32::from(o) & mask) == (u32::from(i) & mask)
        }
        (IpAddr::V6(o), IpAddr::V6(i)) => {
            if o_p > i_p {
                return false;
            }
            let mask = ipv6_mask(o_p);
            (u128::from(o) & mask) == (u128::from(i) & mask)
        }
        _ => false,
    }
}

pub fn cidrs_overlap(a: &str, b: &str) -> bool {
    cidr_contains(a, b) || cidr_contains(b, a)
}

fn parse_cidr_parts(value: &str) -> Option<(IpAddr, u8)> {
    let (ip, prefix) = value.split_once('/')?;
    Some((ip.parse().ok()?, prefix.parse().ok()?))
}

fn network_of(ip: IpAddr, prefix: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => IpAddr::V4(Ipv4Addr::from(u32::from(v4) & ipv4_mask(prefix))),
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & ipv6_mask(prefix))),
    }
}

fn ipv4_mask(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    }
}

fn ipv6_mask(prefix: u8) -> u128 {
    if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - prefix)
    }
}

pub fn parse_config_hints(config: &str) -> ParsedOpenVpnHints {
    let mut hints = ParsedOpenVpnHints::default();
    for raw in config.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let parts = shell_like_split(line);
        if parts.is_empty() {
            continue;
        }
        match parts[0].as_str() {
            "route" if parts.len() >= 3 => {
                if let Some(cidr) = route_to_cidr(&parts[1], &parts[2]) {
                    push_unique(&mut hints.routes, cidr);
                }
            }
            "route-ipv6" if parts.len() >= 2 => {
                if let Ok(cidr) = normalize_cidr(&parts[1]) {
                    push_unique(&mut hints.routes, cidr);
                }
            }
            "dhcp-option" if parts.len() >= 3 => {
                let kind = parts[1].to_ascii_uppercase();
                if (kind == "DNS" || kind == "DNS6") && parts[2].parse::<IpAddr>().is_ok() {
                    push_unique(&mut hints.dns, parts[2].clone());
                }
            }
            "remote" if parts.len() >= 2 => {
                let host = parts[1].trim().to_string();
                if !host.is_empty() {
                    push_unique(&mut hints.remote_hosts, host);
                }
            }
            "redirect-gateway" => {
                push_unique(
                    &mut hints.warnings,
                    "Конфиг содержит redirect-gateway; wireproxy его не применит автоматически."
                        .into(),
                );
            }
            "auth-user-pass" if parts.len() >= 2 => {
                push_unique(
                    &mut hints.warnings,
                    "auth-user-pass с внешним файлом: убедитесь, что файл доступен на машине."
                        .into(),
                );
            }
            _ => {}
        }
    }
    hints
}

pub fn route_to_cidr(ip: &str, mask: &str) -> Option<String> {
    if ip.eq_ignore_ascii_case("vpn_gateway") || ip.eq_ignore_ascii_case("net_gateway") {
        return None;
    }
    let ip: Ipv4Addr = ip.parse().ok()?;
    let mask: Ipv4Addr = mask.parse().ok()?;
    let prefix = mask_to_prefix(mask)?;
    normalize_cidr(&format!("{ip}/{prefix}")).ok()
}

fn mask_to_prefix(mask: Ipv4Addr) -> Option<u8> {
    let bits = u32::from(mask);
    let prefix = bits.leading_ones() as u8;
    let rebuilt = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    (rebuilt == bits).then_some(prefix)
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.iter().any(|v| v == &value) {
        list.push(value);
    }
}

fn shell_like_split(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in line.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_routes_and_dns() {
        let cfg = "client\ndev tun\nremote vpn.example 443\nroute 10.10.0.0 255.255.255.0\nroute 83.166.236.92 255.255.255.255\ndhcp-option DNS 10.10.0.5\n";
        let hints = parse_config_hints(cfg);
        assert_eq!(hints.routes, vec!["10.10.0.0/24", "83.166.236.92/32"]);
        assert_eq!(hints.dns, vec!["10.10.0.5"]);
        assert_eq!(hints.remote_hosts, vec!["vpn.example"]);
    }

    #[test]
    fn detects_cidr_overlap() {
        assert!(cidrs_overlap("10.0.0.0/24", "10.0.0.0/25"));
        assert!(!cidrs_overlap("10.0.0.0/24", "10.0.1.0/24"));
    }

    #[test]
    fn normalizes_ip_to_host_cidr() {
        assert_eq!(normalize_cidr("83.166.236.92").unwrap(), "83.166.236.92/32");
    }
}
