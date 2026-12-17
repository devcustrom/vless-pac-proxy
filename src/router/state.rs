//! Router-specific состояние (LAN-шлюз, ByeDPI, домен, web-proxy) и миграция
//! старого standalone `state.json` в общий SQLite-store desktop-ядра.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub fn random_hex(bytes: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Strategy {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub available: Option<bool>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub checked_at: i64,
}

fn default_true() -> bool {
    true
}
fn default_panel_port() -> u16 {
    8787
}
fn default_dpi_strategy() -> String {
    "strategy-default".into()
}
fn default_lan_if() -> String {
    "br-lan".into()
}
fn default_lan_ip() -> String {
    "192.168.2.1".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouterSettings {
    #[serde(default = "default_panel_port")]
    pub panel_port: u16,
    #[serde(default)]
    pub panel_token: String,
    #[serde(default = "default_lan_if")]
    pub lan_if: String,
    #[serde(default = "default_lan_ip")]
    pub lan_ip: String,
    /// Глобальный выключатель способа DPI. Маршрут домена всё равно решает
    /// route_plan (auto/direct/dpi/vpn); выключенный способ пропускается.
    #[serde(default)]
    pub dpi_enabled: bool,
    /// Автоматически выбранная глобальная fallback-стратегия (ручной выбор
    /// из основного UI убран).
    #[serde(default = "default_dpi_strategy")]
    pub dpi_strategy: String,
    #[serde(default)]
    pub local_ip: String,
    /// Глобальный выключатель VPN-способа.
    #[serde(default)]
    pub vpn_enabled: Option<bool>,
    /// Флаг миграции со старой модели mode=off|vpn|dpi.
    #[serde(default)]
    pub model_v2: bool,
    /// Только для чтения старого router-state.json при миграции.
    #[serde(default, rename = "mode", skip_serializing)]
    pub legacy_mode: Option<String>,
}

impl Default for RouterSettings {
    fn default() -> Self {
        Self {
            panel_port: default_panel_port(),
            panel_token: String::new(),
            lan_if: default_lan_if(),
            lan_ip: default_lan_ip(),
            dpi_enabled: false,
            dpi_strategy: default_dpi_strategy(),
            local_ip: String::new(),
            vpn_enabled: None,
            model_v2: false,
            legacy_mode: None,
        }
    }
}

impl RouterSettings {
    pub fn effective_local_ip(&self) -> String {
        let value = self.local_ip.trim();
        if !value.is_empty() {
            return value.to_string();
        }
        if let Ok(ip) = self.lan_ip.trim().parse::<std::net::Ipv4Addr>() {
            let o = ip.octets();
            return format!("{}.{}.{}.254", o[0], o[1], o[2]);
        }
        "192.168.2.254".into()
    }

    pub fn normalize(&mut self) {
        if self.panel_token.trim().is_empty() {
            self.panel_token = random_hex(16);
        }
        if !self.model_v2 {
            // Старая модель имела взаимоисключающие mode=off|vpn|dpi и
            // отдельный чекбокс youtubeDpi. Переводим в независимые
            // выключатели способов; YouTube-исключений больше нет.
            let old = self.legacy_mode.as_deref().unwrap_or("off");
            let old_dpi = self.dpi_enabled;
            self.vpn_enabled = Some(old == "vpn");
            self.dpi_enabled = match old {
                "dpi" => true,
                "vpn" => old_dpi,
                _ => false,
            };
            self.model_v2 = true;
            self.legacy_mode = None;
        }
        if self.vpn_enabled.is_none() {
            self.vpn_enabled = Some(false);
        }
        if self.panel_port == 0 {
            self.panel_port = default_panel_port();
        }
        if self.dpi_strategy.trim().is_empty() {
            self.dpi_strategy = default_dpi_strategy();
        }
        if self.lan_if.trim().is_empty() {
            self.lan_if = default_lan_if();
        }
        if self.lan_ip.trim().is_empty() {
            self.lan_ip = default_lan_ip();
        }
        self.dpi_strategy = self.dpi_strategy.trim().to_string();
        self.lan_if = self.lan_if.trim().to_string();
        self.lan_ip = self.lan_ip.trim().to_string();
        self.local_ip = self.local_ip.trim().to_string();
    }

    pub fn vpn_enabled(&self) -> bool {
        self.vpn_enabled.unwrap_or(false)
    }

    /// Шлюз активен, если включён хотя бы один способ обхода.
    pub fn gateway_requested(&self) -> bool {
        self.vpn_enabled() || self.dpi_enabled
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RouterFileState {
    #[serde(default)]
    pub settings: RouterSettings,
    #[serde(default)]
    pub strategies: Vec<Strategy>,
    #[serde(default)]
    pub strategies_updated_at: i64,
}

impl RouterFileState {
    pub fn normalize(&mut self) {
        self.settings.normalize();
        for builtin in crate::router::strategies::builtin_strategies() {
            if !self.strategies.iter().any(|s| s.id == builtin.id) {
                self.strategies.push(builtin);
            }
        }
    }

    pub fn load_or_default(dir: &Path) -> Result<Self> {
        let path = router_state_path(dir);
        if path.is_file() {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("не удалось прочитать {}", path.display()))?;
            let mut state: Self = serde_json::from_str(&raw)
                .with_context(|| format!("повреждён {}", path.display()))?;
            state.normalize();
            return Ok(state);
        }
        let mut state = Self::default();
        state.normalize();
        Ok(state)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        let path = router_state_path(dir);
        fs::create_dir_all(dir)?;
        let tmp = dir.join("router-state.json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }
}

pub fn router_state_path(dir: &Path) -> PathBuf {
    dir.join("router-state.json")
}

pub fn data_dir_from_env() -> PathBuf {
    if let Ok(value) = std::env::var("WIREPROXY_ROUTER_DATA") {
        if !value.trim().is_empty() {
            return PathBuf::from(value);
        }
    }
    PathBuf::from("/opt/wireproxy-router")
}

// ---------------------------------------------------------------------------
// Импорт старого standalone state.json в SQLite общего ядра.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct LegacySettings {
    #[serde(default)]
    panel_port: u16,
    #[serde(default)]
    panel_token: String,
    #[serde(default)]
    lan_if: String,
    #[serde(default)]
    lan_ip: String,
    #[serde(default)]
    direct_domains: Vec<String>,
    #[serde(default = "default_true")]
    youtube_dpi: bool,
    #[serde(default = "default_true")]
    dpi_enabled: bool,
    #[serde(default)]
    dpi_strategy: String,
    #[serde(default = "default_true")]
    telegram_enabled: bool,
    #[serde(default)]
    telegram_port: u16,
    #[serde(default)]
    telegram_secret: String,
    #[serde(default)]
    local_domain: String,
    #[serde(default)]
    web_proxy_user: String,
    #[serde(default)]
    web_proxy_password: String,
    #[serde(default)]
    local_ip: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    active_profile: Option<u64>,
}

impl From<LegacySettings> for RouterSettings {
    fn from(value: LegacySettings) -> Self {
        Self {
            panel_port: if value.panel_port == 0 { 8787 } else { value.panel_port },
            panel_token: value.panel_token,
            lan_if: if value.lan_if.trim().is_empty() { "br-lan".into() } else { value.lan_if },
            lan_ip: if value.lan_ip.trim().is_empty() { "192.168.2.1".into() } else { value.lan_ip },
            dpi_enabled: value.dpi_enabled,
            dpi_strategy: if value.dpi_strategy.trim().is_empty() {
                "strategy-default".into()
            } else {
                value.dpi_strategy
            },
            local_ip: value.local_ip,
            vpn_enabled: None,
            model_v2: false,
            legacy_mode: Some(if matches!(value.mode.as_str(), "vpn" | "dpi" | "off") {
                value.mode
            } else {
                "off".into()
            }),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct LegacySubscription {
    #[serde(default)]
    url: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct LegacyState {
    #[serde(default)]
    settings: LegacySettings,
    #[serde(default)]
    profiles: Vec<LegacyProfile>,
    #[serde(default)]
    subscriptions: Vec<LegacySubscription>,
    #[serde(default)]
    strategies: Vec<Strategy>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct LegacyProfile {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    raw: String,
}

fn legacy_path(dir: &Path) -> PathBuf {
    dir.join("state.json")
}

/// Импортирует старый router state в desktop Settings/SQLite один раз.
pub fn migrate_legacy(dir: &Path) -> Result<bool> {
    let legacy_file = legacy_path(dir);
    let legacy: Option<LegacyState> = if legacy_file.is_file() {
        let raw = fs::read_to_string(&legacy_file)?;
        match serde_json::from_str::<LegacyState>(&raw) {
            Ok(value) => Some(value),
            Err(error) => {
                crate::wlog!("router: старый state.json не разобран ({error}); продолжаю с текущими данными");
                None
            }
        }
    } else {
        None
    };

    if !router_state_path(dir).exists() {
        let mut file_state = RouterFileState::default();
        if let Some(legacy) = &legacy {
            file_state.settings = legacy.settings.clone().into();
            if !legacy.strategies.is_empty() {
                file_state.strategies = legacy.strategies.clone();
                file_state.strategies_updated_at = unix_now();
            }
        }
        file_state.normalize();
        file_state.save(dir)?;
    }

    let store = crate::store::Store::open(dir)
        .map_err(|error| error.context("открытие wireproxy.db при миграции router"))?;
    let fresh_install = store.settings_json().ok().flatten().is_none();
    let migrated_at = store.meta_get("legacy_router_imported_at")?;

    if migrated_at.is_none() {
        if fresh_install {
            let mut settings = crate::settings::Settings::default();
            settings.simple_ui = false;
            settings.onboarding_done = true;
            settings.local_domains_enabled = false;
            settings.telegram_host = "0.0.0.0".into();
            settings.xray_enabled = true;
            settings.wireguard_enabled = true;
            settings.system_proxy_enabled = false;
            if let Some(legacy) = &legacy {
                let s = &legacy.settings;
                settings.telegram_enabled = s.telegram_enabled;
                if s.telegram_port > 0 {
                    settings.telegram_port = s.telegram_port;
                }
                settings.telegram_secret = if crate::telegram::config::valid_secret(&s.telegram_secret) {
                    s.telegram_secret.clone()
                } else {
                    crate::telegram::config::generate_secret()
                };
            } else {
                settings.telegram_enabled = true;
                settings.telegram_port = 1443;
                settings.telegram_secret = crate::telegram::config::generate_secret();
            }
            if !crate::telegram::config::valid_secret(&settings.telegram_secret) {
                settings.telegram_secret = crate::telegram::config::generate_secret();
            }
            settings.save_to_store(&store).context("сохранение settings в SQLite")?;
        } else if let Some(legacy) = &legacy {
            if let Some(json) = store.settings_json().ok().flatten() {
                if let Ok(mut settings) = serde_json::from_str::<crate::settings::Settings>(&json) {
                    let mut changed = false;
                    if settings.telegram_secret.is_empty()
                        && crate::telegram::config::valid_secret(&legacy.settings.telegram_secret)
                    {
                        settings.telegram_secret = legacy.settings.telegram_secret.clone();
                        changed = true;
                    }
                    if legacy.settings.telegram_enabled && !settings.telegram_enabled {
                        settings.telegram_enabled = true;
                        if legacy.settings.telegram_port > 0 {
                            settings.telegram_port = legacy.settings.telegram_port;
                        }
                        changed = true;
                    }
                    if settings.telegram_host == "127.0.0.1" {
                        settings.telegram_host = "0.0.0.0".into();
                        changed = true;
                    }
                    if !settings.simple_ui || !settings.onboarding_done {
                        settings.simple_ui = false;
                        settings.onboarding_done = true;
                        changed = true;
                    }
                    if changed {
                        settings.save_to_store(&store)?;
                    }
                }
            }
        }

        if let Some(legacy) = &legacy {
            let seed_direct: Vec<String> = legacy
                .settings
                .direct_domains
                .iter()
                .map(|d| d.trim().trim_start_matches("domain:").to_lowercase())
                .filter(|d| !d.is_empty())
                .collect();
            if !seed_direct.is_empty() {
                let sets = store.domain_sets()?;
                if sets.direct.is_empty() {
                    store.replace_domain_sets(&crate::store::DomainSets {
                        extra: sets.extra,
                        direct: seed_direct,
                        vpn_only: sets.vpn_only,
                        dpi: sets.dpi,
                    })?;
                }
            }

            let urls: Vec<String> = legacy
                .subscriptions
                .iter()
                .map(|s| s.url.trim().to_string())
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
                .collect();
            if !urls.is_empty() && store.subscription_urls()?.is_empty() {
                store.replace_subscription_urls(&urls)?;
            }

            let existing_xray = store.xray_profiles()?.len();
            let existing_wg = store.wg_profiles()?.len();
            if existing_xray == 0 && existing_wg == 0 {
                let mut active_xray_slug: Option<String> = None;
                let mut active_wg_slug: Option<String> = None;
                for profile in &legacy.profiles {
                    let raw = profile.raw.trim();
                    if raw.is_empty() {
                        continue;
                    }
                    let name = if profile.name.trim().is_empty() {
                        format!("Профиль {}", profile.id)
                    } else {
                        profile.name.trim().to_string()
                    };
                    if raw.contains("[Interface]") && raw.contains("[Peer]") {
                        if crate::engines::wireproxy::validate(raw).is_err() {
                            continue;
                        }
                        let slug = format!("router-wg-{}", profile.id);
                        match store.insert_wg_profile(&slug, &name, raw) {
                            Ok(_) => {
                                if legacy.settings.active_profile == Some(profile.id) {
                                    active_wg_slug = Some(slug);
                                }
                            }
                            Err(error) => crate::wlog!(
                                "router: WG-профиль {} не импортирован — {error:#}",
                                profile.id
                            ),
                        }
                    } else {
                        let parsed = match crate::vless::link::parse_any(raw) {
                            Ok(parsed) => parsed,
                            Err(error) => {
                                crate::wlog!("router: профиль {} не разобран — {error:#}", profile.id);
                                continue;
                            }
                        };
                        let config = crate::vless::link::config_for_parsed(&parsed);
                        let config_json = serde_json::to_string(&config)?;
                        let slug = format!("router-xray-{}", profile.id);
                        match store.insert_xray_profile(
                            &slug,
                            &name,
                            &config_json,
                            &parsed.protocol,
                            &parsed.address,
                            parsed.port,
                            false,
                        ) {
                            Ok(_) => {
                                if legacy.settings.active_profile == Some(profile.id) {
                                    active_xray_slug = Some(slug);
                                }
                            }
                            Err(error) => crate::wlog!(
                                "router: Xray-профиль {} не импортирован — {error:#}",
                                profile.id
                            ),
                        }
                    }
                }
                if let Some(slug) = active_xray_slug {
                    let _ = store.activate_xray_profile(&slug, true);
                } else if let Some(slug) = active_wg_slug {
                    let _ = store.activate_wg_profile(&slug);
                }
                let _ = crate::storage::materialize::reconcile(
                    &store,
                    dir,
                    &store.local_domains().unwrap_or_default(),
                );
            }
        }
        store.meta_set(
            "legacy_router_imported_at",
            &chrono::Utc::now().to_rfc3339(),
        )?;
    }

    migrate_engines(dir);

    if legacy_file.is_file() {
        let backup = dir.join("state.legacy.json");
        if !backup.exists() {
            let _ = fs::rename(&legacy_file, &backup);
        }
    }
    Ok(legacy.is_some())
}

fn migrate_engines(dir: &Path) {
    let bin = dir.join("bin");
    for name in ["xray", "tgws-proxy", "wireproxy"] {
        let src = bin.join(name);
        let dst = dir.join(name);
        if src.is_file() && !dst.is_file() {
            if let Err(error) = fs::copy(&src, &dst) {
                crate::wlog!("router: не удалось скопировать движок {name} — {error}");
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(0o755));
            }
        }
    }
    for name in ["geoip.dat", "geosite.dat"] {
        let src = bin.join(name);
        let dst = dir.join(name);
        if src.is_file() && !dst.is_file() {
            let _ = fs::copy(&src, &dst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wpr-state-{name}-{}-{}",
            std::process::id(),
            unix_now()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn migrates_legacy_state_once() {
        let dir = temp_dir("legacy");
        let legacy = serde_json::json!({
            "settings": {
                "panelPort": 8787,
                "panelToken": "0123456789abcdef0123456789abcdef",
                "lanIf": "br-lan",
                "lanIp": "192.168.2.1",
                "localIp": "192.168.2.254",
                "localDomain": "tg.lan",
                "directDomains": ["example.com"],
                "youtubeDpi": true,
                "dpiEnabled": true,
                "dpiStrategy": "strategy-default",
                "telegramEnabled": true,
                "telegramPort": 1443,
                "telegramSecret": "11111111111111111111111111111111",
                "webProxyUser": "tg",
                "webProxyPassword": "22222222222222222222222222222222",
                "mode": "dpi",
                "activeProfile": 2
            },
            "profiles": [
                {
                    "id": 2,
                    "name": "Test VLESS",
                    "protocol": "vless",
                    "address": "1.2.3.4",
                    "port": 443,
                    "raw": "vless://11111111-1111-1111-1111-111111111111@1.2.3.4:443?security=tls#Test%20VLESS"
                }
            ],
            "subscriptions": [{ "id": 1, "url": "https://example.com/sub" }],
            "strategies": []
        });
        fs::write(dir.join("state.json"), legacy.to_string()).unwrap();
        assert!(migrate_legacy(&dir).unwrap());
        assert!(!dir.join("state.json").exists());
        assert!(dir.join("state.legacy.json").exists());
        let file = RouterFileState::load_or_default(&dir).unwrap();
        assert!(!file.settings.vpn_enabled());
        assert!(file.settings.dpi_enabled);
        assert_eq!(file.settings.panel_port, 8787);
        assert!(!file.settings.panel_token.is_empty());
        assert_eq!(file.settings.dpi_strategy, "strategy-default");
        assert!(file.strategies.iter().any(|s| s.id == "strategy-default"));

        let store = crate::store::Store::open(&dir).unwrap();
        let profiles = store.xray_profiles().unwrap();
        assert_eq!(profiles.len(), 1);
        assert!(profiles[0].active);
        assert_eq!(profiles[0].name, "Test VLESS");
        let sets = store.domain_sets().unwrap();
        assert_eq!(sets.direct, vec!["example.com".to_string()]);
        assert_eq!(
            store.subscription_urls().unwrap(),
            vec!["https://example.com/sub".to_string()]
        );
        let settings = serde_json::from_str::<crate::settings::Settings>(
            &store.settings_json().unwrap().unwrap(),
        )
        .unwrap();
        assert_eq!(settings.telegram_port, 1443);
        assert_eq!(settings.telegram_host, "0.0.0.0");
        assert!(!settings.simple_ui);
        assert!(settings.onboarding_done);

        // Idempotent second run.
        assert!(!migrate_legacy(&dir).unwrap());
        let store = crate::store::Store::open(&dir).unwrap();
        assert_eq!(store.xray_profiles().unwrap().len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
