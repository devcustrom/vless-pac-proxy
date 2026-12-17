//! wireproxy-router — OpenWrt-режим общего приложения wireproxy-control:
//! та же панель, store, профили, подписки и маршрутизация плюс LAN-gateway.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    wireproxy_control::router::run().await
}
