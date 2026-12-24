use anyhow::{bail, Context, Result};
use serde::Serialize;

use crate::openvpn::resources::{self, OpenVpnResource, ParsedOpenVpnHints};
use crate::store::{OpenVpnProfileRow, Store};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenVpnProfileInfo {
    pub slug: String,
    pub name: String,
    pub enabled: bool,
    pub running: bool,
    pub tun_name: Option<String>,
    pub resources: Vec<OpenVpnResource>,
    pub dns: Vec<String>,
    pub remote_hosts: Vec<String>,
    pub warnings: Vec<String>,
    pub last_error: Option<String>,
    pub has_config: bool,
}

#[derive(Debug, Clone)]
pub struct OpenVpnProfile {
    pub slug: String,
    pub name: String,
    pub config: String,
    pub enabled: bool,
    pub resources: Vec<OpenVpnResource>,
    pub dns: Vec<String>,
    pub tun_name: Option<String>,
    pub last_error: Option<String>,
}

pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch.is_whitespace() || ch == '-' || ch == '_') && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        format!("ovpn-{}", chrono::Utc::now().timestamp())
    } else {
        out
    }
}

pub fn unique_slug(store: &Store, name: &str) -> String {
    let base = slugify(name);
    let existing: std::collections::HashSet<String> = store
        .openvpn_profiles()
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.slug)
        .collect();
    if !existing.contains(&base) {
        return base;
    }
    let mut i = 2;
    loop {
        let candidate = format!("{base}-{i}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        i += 1;
    }
}

pub fn validate_slug(slug: &str) -> Result<()> {
    if slug.is_empty()
        || slug.len() > 120
        || !slug
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        || slug == "."
        || slug == ".."
    {
        bail!("некорректное имя профиля");
    }
    Ok(())
}

pub fn validate_config(config: &str) -> Result<()> {
    let trimmed = config.trim();
    if trimmed.is_empty() {
        bail!("конфиг OpenVPN пустой");
    }
    if trimmed.len() > 512 * 1024 {
        bail!("конфиг OpenVPN слишком большой");
    }
    let lower = trimmed.to_ascii_lowercase();
    let has_remote = lower.lines().any(|l| {
        let l = l.trim();
        l.starts_with("remote ") || l.starts_with("remote\t")
    });
    if !has_remote {
        bail!("в конфиге нет директивы remote");
    }
    for line in trimmed.lines() {
        let l = line.trim().to_ascii_lowercase();
        if l.starts_with("up ")
            || l.starts_with("down ")
            || l.starts_with("ipchange ")
            || l.starts_with("route-up ")
            || l.starts_with("route-pre-down ")
            || l.starts_with("tls-verify ")
            || l.starts_with("auth-user-pass-verify ")
            || l.starts_with("learn-address ")
            || l.starts_with("plugin ")
        {
            bail!(
                "директива `{}` не поддерживается в управляемом профиле (wireproxy управляет маршрутами сам)",
                l.split_whitespace().next().unwrap_or("script")
            );
        }
    }
    Ok(())
}

pub fn parse_dns(raw_json: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw_json).unwrap_or_default()
}

pub fn parse_resources_json(raw_json: &str) -> Vec<OpenVpnResource> {
    let raw = serde_json::from_str::<Vec<String>>(raw_json).unwrap_or_default();
    resources::parse_resources(&raw).unwrap_or_default()
}

pub fn hints_for(config: &str) -> ParsedOpenVpnHints {
    resources::parse_config_hints(config)
}

pub fn row_to_profile(row: OpenVpnProfileRow) -> OpenVpnProfile {
    let dns = parse_dns(&row.dns_json);
    let mut resources = parse_resources_json(&row.resources_json);
    resources = resources
        .into_iter()
        .filter_map(|r| r.normalized().ok())
        .collect();
    OpenVpnProfile {
        slug: row.slug,
        name: row.name,
        config: row.config,
        enabled: row.enabled,
        resources,
        dns,
        tun_name: row.tun_name,
        last_error: row.last_error,
    }
}

pub fn profile_to_info(profile: &OpenVpnProfile, running: bool) -> OpenVpnProfileInfo {
    let hints = hints_for(&profile.config);
    OpenVpnProfileInfo {
        slug: profile.slug.clone(),
        name: profile.name.clone(),
        enabled: profile.enabled,
        running,
        tun_name: profile.tun_name.clone(),
        resources: profile.resources.clone(),
        dns: if profile.dns.is_empty() {
            hints.dns.clone()
        } else {
            profile.dns.clone()
        },
        remote_hosts: hints.remote_hosts,
        warnings: hints.warnings,
        last_error: profile.last_error.clone(),
        has_config: !profile.config.trim().is_empty(),
    }
}

pub fn list(store: &Store, running: impl Fn(&str) -> bool) -> Result<Vec<OpenVpnProfileInfo>> {
    let profiles = store.openvpn_profiles()?;
    Ok(profiles
        .into_iter()
        .map(row_to_profile)
        .map(|p| {
            let is_running = running(&p.slug);
            profile_to_info(&p, is_running)
        })
        .collect())
}

pub fn ensure_no_overlap(
    store: &Store,
    candidate_slug: &str,
    candidate_enabled: bool,
    candidate_resources: &[OpenVpnResource],
) -> Result<()> {
    if !candidate_enabled {
        return Ok(());
    }
    let mut cidrs: Vec<(String, String)> = Vec::new();
    for p in store.openvpn_profiles()? {
        if p.slug == candidate_slug || !p.enabled {
            continue;
        }
        let profile = row_to_profile(p);
        for r in profile.resources {
            if let OpenVpnResource::Cidr { value } = r {
                cidrs.push((profile.slug.clone(), value));
            }
        }
    }
    for r in candidate_resources {
        let OpenVpnResource::Cidr { value } = r else {
            continue;
        };
        for (other_slug, other) in &cidrs {
            if resources::cidrs_overlap(value, other) {
                bail!(
                    "конфликт маршрутов: {} пересекается с {} (профиль {})",
                    value,
                    other,
                    other_slug
                );
            }
        }
        cidrs.push((candidate_slug.to_string(), value.clone()));
    }
    Ok(())
}

pub fn add(
    store: &Store,
    name: &str,
    config: &str,
    resources_raw: Option<Vec<String>>,
    dns: Option<Vec<String>>,
    enabled: bool,
) -> Result<String> {
    validate_config(config)?;
    let name = name.trim();
    if name.is_empty() {
        bail!("нужно имя профиля");
    }
    let slug = unique_slug(store, name);
    let hints = hints_for(config);
    let resources = match resources_raw {
        Some(items) => resources::parse_resources(&items)?,
        None => resources::parse_resources(&hints.routes)?,
    };
    let dns = dns.unwrap_or(hints.dns);
    let dns: Vec<String> = dns
        .into_iter()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .collect();
    ensure_no_overlap(store, &slug, enabled, &resources)?;
    let row = OpenVpnProfileRow {
        slug: slug.clone(),
        name: name.to_string(),
        config: config.to_string(),
        enabled,
        resources_json: serde_json::to_string(
            &resources
                .iter()
                .map(|r| r.value().to_string())
                .collect::<Vec<_>>(),
        )?,
        dns_json: serde_json::to_string(&dns)?,
        tun_name: None,
        last_error: None,
    };
    store.upsert_openvpn_profile(&row)?;
    Ok(slug)
}

pub fn update(
    store: &Store,
    slug: &str,
    name: Option<&str>,
    config: Option<&str>,
    resources_raw: Option<Vec<String>>,
    dns: Option<Vec<String>>,
    enabled: Option<bool>,
) -> Result<OpenVpnProfile> {
    validate_slug(slug)?;
    let mut row = store
        .openvpn_profile(slug)?
        .with_context(|| format!("профиль {slug} не найден"))?;
    if let Some(name) = name {
        let name = name.trim();
        if name.is_empty() {
            bail!("имя профиля пустое");
        }
        row.name = name.to_string();
    }
    if let Some(config) = config {
        validate_config(config)?;
        row.config = config.to_string();
    }
    if let Some(resources_raw) = resources_raw {
        let resources = resources::parse_resources(&resources_raw)?;
        row.resources_json = serde_json::to_string(
            &resources
                .iter()
                .map(|r| r.value().to_string())
                .collect::<Vec<_>>(),
        )?;
    }
    if let Some(dns) = dns {
        let dns: Vec<String> = dns
            .into_iter()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect();
        row.dns_json = serde_json::to_string(&dns)?;
    }
    if let Some(enabled) = enabled {
        row.enabled = enabled;
    }
    let candidate = row_to_profile(row.clone());
    ensure_no_overlap(store, slug, candidate.enabled, &candidate.resources)?;
    store.upsert_openvpn_profile(&row)?;
    Ok(candidate)
}

pub fn remove(store: &Store, slug: &str) -> Result<bool> {
    validate_slug(slug)?;
    store.delete_openvpn_profile(slug)
}
