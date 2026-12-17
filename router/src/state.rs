use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: u64,
    pub name: String,
    pub protocol: String,
    pub address: String,
    pub port: u16,
    pub source_id: Option<u64>,
    /// Secret share link or WireGuard config. Never sent back to the browser.
    pub raw: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub id: u64,
    pub name: String,
    pub url: String,
    pub updated_at: i64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Strategy {
    pub id: String,
    pub name: String,
    pub args: String,
    pub source: String,
    pub latency_ms: Option<u64>,
    pub available: Option<bool>,
    pub last_error: Option<String>,
    pub checked_at: i64,
}

fn default_true() -> bool {
    true
}
fn default_panel_port() -> u16 {
    8787
}
fn default_tg_port() -> u16 {
    1443
}
fn default_dpi_strategy() -> String {
    "strategy-yt-new-fix".into()
}
fn default_local_domain() -> String {
    "tg.lan".into()
}
fn default_web_proxy_user() -> String {
    "tg".into()
}
fn default_lan_if() -> String {
    "br-lan".into()
}
fn default_lan_ip() -> String {
    "192.168.2.1".into()
}
fn default_mode() -> String {
    "off".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default = "default_panel_port")]
    pub panel_port: u16,
    #[serde(default)]
    pub panel_token: String,
    #[serde(default = "default_lan_if")]
    pub lan_if: String,
    #[serde(default = "default_lan_ip")]
    pub lan_ip: String,
    #[serde(default)]
    pub direct_domains: Vec<String>,
    #[serde(default = "default_true")]
    pub youtube_dpi: bool,
    #[serde(default = "default_true")]
    pub dpi_enabled: bool,
    #[serde(default = "default_dpi_strategy")]
    pub dpi_strategy: String,
    #[serde(default = "default_true")]
    pub telegram_enabled: bool,
    #[serde(default = "default_tg_port")]
    pub telegram_port: u16,
    #[serde(default)]
    pub telegram_secret: String,
    #[serde(default = "default_local_domain")]
    pub local_domain: String,
    #[serde(default = "default_web_proxy_user")]
    pub web_proxy_user: String,
    #[serde(default)]
    pub web_proxy_password: String,
    #[serde(default)]
    pub local_ip: String,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub active_profile: Option<u64>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            panel_port: default_panel_port(),
            panel_token: String::new(),
            lan_if: default_lan_if(),
            lan_ip: default_lan_ip(),
            direct_domains: Vec::new(),
            youtube_dpi: true,
            dpi_enabled: true,
            dpi_strategy: default_dpi_strategy(),
            telegram_enabled: true,
            telegram_port: default_tg_port(),
            telegram_secret: String::new(),
            local_domain: default_local_domain(),
            web_proxy_user: default_web_proxy_user(),
            web_proxy_password: String::new(),
            local_ip: String::new(),
            mode: default_mode(),
            active_profile: None,
        }
    }
}

impl Settings {
    pub fn effective_local_ip(&self) -> String {
        let value = self.local_ip.trim();
        if !value.is_empty() {
            return value.to_string();
        }
        let raw = self.lan_ip.trim();
        if let Ok(ip) = raw.parse::<Ipv4Addr>() {
            let octets = ip.octets();
            return format!("{}.{}.{}.254", octets[0], octets[1], octets[2]);
        }
        "192.168.2.254".into()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StoredState {
    #[serde(default)]
    pub settings: Settings,
    #[serde(default = "default_next_id")]
    pub next_id: u64,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub subscriptions: Vec<Subscription>,
    #[serde(default)]
    pub strategies: Vec<Strategy>,
    #[serde(default)]
    pub strategies_updated_at: i64,
}

fn default_next_id() -> u64 {
    1
}

impl StoredState {
    pub fn load(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join("state.json");
        let mut state = if path.is_file() {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("не удалось прочитать {}", path.display()))?;
            serde_json::from_str::<StoredState>(&raw).unwrap_or_default()
        } else {
            StoredState::default()
        };
        state.normalize();
        state.save(data_dir)?;
        Ok(state)
    }

    pub fn save(&self, data_dir: &Path) -> Result<()> {
        fs::create_dir_all(data_dir)?;
        let tmp = data_dir.join("state.json.tmp");
        let content = serde_json::to_string_pretty(self)?;
        fs::write(&tmp, content)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        let path = data_dir.join("state.json");
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn normalize(&mut self) {
        if self.next_id == 0 {
            self.next_id = 1;
        }
        if self.settings.panel_token.trim().is_empty() {
            self.settings.panel_token = random_hex(16);
        }
        if self.settings.telegram_secret.trim().is_empty() {
            self.settings.telegram_secret = random_hex(16);
        }
        if self.settings.web_proxy_user.trim().is_empty() {
            self.settings.web_proxy_user = default_web_proxy_user();
        }
        self.settings.web_proxy_user = self.settings.web_proxy_user.trim().to_string();
        if self.settings.web_proxy_password.trim().is_empty() {
            self.settings.web_proxy_password = random_hex(16);
        }
        if self.settings.mode != "off" && self.settings.mode != "vpn" && self.settings.mode != "dpi" {
            self.settings.mode = "off".into();
        }
        if self.settings.panel_port == 0 {
            self.settings.panel_port = default_panel_port();
        }
        if self.settings.telegram_port == 0 {
            self.settings.telegram_port = default_tg_port();
        }
        if self.settings.dpi_strategy.trim().is_empty() {
            self.settings.dpi_strategy = default_dpi_strategy();
        }
        if self.settings.lan_if.trim().is_empty() {
            self.settings.lan_if = default_lan_if();
        }
        if self.settings.lan_ip.trim().is_empty() {
            self.settings.lan_ip = default_lan_ip();
        }
        if self.settings.local_domain.trim().is_empty() {
            self.settings.local_domain = default_local_domain();
        }
        self.settings.local_domain = self.settings.local_domain.trim().to_lowercase();
        self.next_id = self
            .profiles
            .iter()
            .map(|p| p.id)
            .chain(self.subscriptions.iter().map(|s| s.id))
            .max()
            .unwrap_or(0)
            .max(self.next_id.saturating_sub(1))
            + 1;
        if let Some(id) = self.settings.active_profile {
            if !self.profiles.iter().any(|p| p.id == id) {
                self.settings.active_profile = None;
            }
        }
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn profile(&self, id: u64) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }
}

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    let mut rng = rand::thread_rng();
    use rand::RngCore;
    rng.fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn data_dir_from_env() -> PathBuf {
    if let Ok(value) = std::env::var("WIREPROXY_ROUTER_DATA") {
        if !value.trim().is_empty() {
            return PathBuf::from(value);
        }
    }
    PathBuf::from("/opt/wireproxy-router")
}
