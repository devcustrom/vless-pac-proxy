//! Общее ядро wireproxy-control: панель, хранилище, движки, маршрутизация,
//! Telegram и router-адаптер для OpenWrt.
#![recursion_limit = "256"]
#![allow(dead_code)]

pub mod api;
pub mod autostart;
pub mod backup;
pub mod config_auto;
pub mod dpi_engine;
pub mod engines;
pub mod install;
pub mod lists;
pub mod local_hosts;
pub mod local_tls;
pub mod logging;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod mcp;
pub mod net;
pub mod openvpn;
pub mod paths;
pub mod probe_util;
pub mod route_auto;
pub mod route_plan;
pub mod router;
pub mod routing;
pub mod settings;
pub mod shell;
pub mod simple;
pub mod single_instance;
pub mod site_check;
pub mod state;
pub mod storage;
pub mod store;
pub mod systemproxy;
pub mod telegram;
#[cfg(any(windows, target_os = "macos"))]
pub mod tray;
pub mod trust_status;
pub mod update;
pub mod vless;
