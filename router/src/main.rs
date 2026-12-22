//! wireproxy-router — OpenWrt-режим общего приложения wireproxy-control:
//! та же панель, store, профили, подписки и маршрутизация плюс LAN-gateway.
use std::path::PathBuf;

fn arg_value(flag: &str) -> Option<PathBuf> {
    let mut args = std::env::args_os();
    while let Some(arg) = args.next() {
        if arg == flag {
            return args.next().map(PathBuf::from);
        }
    }
    None
}

fn arg_u32(flag: &str) -> Option<u32> {
    let mut args = std::env::args_os();
    while let Some(arg) = args.next() {
        if arg == flag {
            return args.next()?.to_string_lossy().parse().ok();
        }
    }
    None
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os();
    let _exe = args.next();
    let command = args.next();
    match command.as_deref().and_then(|v| v.to_str()) {
        Some("apply-package") => {
            let pid = arg_u32("--pid").unwrap_or(0);
            let target = arg_value("--target")
                .ok_or_else(|| anyhow::anyhow!("--target обязателен"))?;
            let package = arg_value("--package")
                .ok_or_else(|| anyhow::anyhow!("--package обязателен"))?;
            let data_dir = arg_value("--data-dir")
                .unwrap_or_else(wireproxy_control::router::state::data_dir_from_env);
            wireproxy_control::update::apply_pending_package(pid, &target, &data_dir, &package)
        }
        _ => wireproxy_control::router::run().await,
    }
}
