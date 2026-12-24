//! Загрузка движков при первом запуске: пин версий, sha256, распаковка
//! (zip/tar.gz). Прогресс виден в /api/status.engineDownloads и в панели.
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::engines::{find_engine, EngineKind};
use crate::state::AppState;
use crate::wlog;

const WIREPROXY_VERSION: &str = "v1.1.3";
const XRAY_VERSION: &str = "v26.11.9";
const OPENVPN_VERSION: &str = "2.7.10-I001";
const WIREPROXY_BASE: &str = "https://github.com/pufferffish/wireproxy/releases/download";
const XRAY_BASE: &str = "https://github.com/XTLS/Xray-core/releases/download";
const OPENVPN_BASE: &str = "https://build.openvpn.net/downloads/releases";

#[derive(Clone, Copy)]
enum Archive {
    TarGz,
    Zip,
    Msi,
}

#[derive(Clone)]
struct Asset {
    url: String,
    sha256: &'static str,
    archive: Archive,
    exe: &'static str,
    extras: &'static [&'static str],
}

fn asset(kind: EngineKind) -> Result<Asset> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let build = |url: String, sha256: &'static str, archive, exe, extras| Asset {
        url,
        sha256,
        archive,
        exe,
        extras,
    };
    match (kind, os, arch) {
        (EngineKind::Wireproxy, "windows", "x86_64") => Ok(build(
            format!("{WIREPROXY_BASE}/{WIREPROXY_VERSION}/wireproxy_windows_amd64.tar.gz"),
            "bce041ea9fe0f8a3351301dcbe29cdf6a523bb25cf9c62f17ebb5699a8051d0f",
            Archive::TarGz,
            "wireproxy.exe",
            &[],
        )),
        (EngineKind::Wireproxy, "macos", "x86_64") => Ok(build(
            format!("{WIREPROXY_BASE}/{WIREPROXY_VERSION}/wireproxy_darwin_amd64.tar.gz"),
            "5d89742a0f381d9508d3ad828a0d300dceee24fa49015427eaff42a23f7a50bd",
            Archive::TarGz,
            "wireproxy",
            &[],
        )),
        (EngineKind::Wireproxy, "macos", "aarch64") => Ok(build(
            format!("{WIREPROXY_BASE}/{WIREPROXY_VERSION}/wireproxy_darwin_arm64.tar.gz"),
            "28d34342c48c309b628d9c06ab4efc05b82fba49821f360605c02139c02547a5",
            Archive::TarGz,
            "wireproxy",
            &[],
        )),
        (EngineKind::Xray, "windows", "x86_64") => Ok(build(
            format!("{XRAY_BASE}/{XRAY_VERSION}/Xray-windows-64.zip"),
            "1262522266337b824f07beb8e1375786b437683b3890105469088f8e17e0a69d",
            Archive::Zip,
            "xray.exe",
            &["geoip.dat", "geosite.dat", "LICENSE"],
        )),
        (EngineKind::Xray, "macos", "x86_64") => Ok(build(
            format!("{XRAY_BASE}/{XRAY_VERSION}/Xray-macos-64.zip"),
            "488963e676e06f5e48547f9dd38116aaca8de4234959b4272ae8f284e658dfd0",
            Archive::Zip,
            "xray",
            &["geoip.dat", "geosite.dat", "LICENSE"],
        )),
        (EngineKind::Wireproxy, "linux", "aarch64") => Ok(build(
            format!("{WIREPROXY_BASE}/{WIREPROXY_VERSION}/wireproxy_linux_arm64.tar.gz"),
            "370e00bd2167960d1ecd1c3c1439715bbaa94a0a110a2040468670c9af6021b6",
            Archive::TarGz,
            "wireproxy",
            &[],
        )),
        (EngineKind::Xray, "linux", "aarch64") => Ok(build(
            format!("{XRAY_BASE}/{XRAY_VERSION}/Xray-linux-arm64-v8a.zip"),
            "64ed6858982a7f5eb85d88b811089063bd4f17561f4c8f44e0f1dc8e6f6430be",
            Archive::Zip,
            "xray",
            &["geoip.dat", "geosite.dat", "LICENSE"],
        )),
        (EngineKind::Xray, "macos", "aarch64") => Ok(build(
            format!("{XRAY_BASE}/{XRAY_VERSION}/Xray-macos-arm64-v8a.zip"),
            "233f0c66681cd0726f81a6b2b6ed6a5710869e312047b522e46ed53035bebd26",
            Archive::Zip,
            "xray",
            &["geoip.dat", "geosite.dat", "LICENSE"],
        )),
        (EngineKind::Openvpn, "windows", "x86_64") => Ok(build(
            format!("{OPENVPN_BASE}/OpenVPN-{OPENVPN_VERSION}-amd64.msi"),
            "77b20c83628280422ca04d8979ff61e5871592283231b258eec63afd1e8f3bc3",
            Archive::Msi,
            "openvpn.exe",
            &[
                "libcrypto-3-x64.dll",
                "libssl-3-x64.dll",
                "libpkcs11-helper-1.dll",
                "vcruntime140.dll",
            ],
        )),
        (EngineKind::Openvpn, "windows", "aarch64") => Ok(build(
            format!("{OPENVPN_BASE}/OpenVPN-{OPENVPN_VERSION}-arm64.msi"),
            "07c8aa83d9c0d682b23ec4e5b3e3aa1ca71759b17eef54ea786b21ba95131926",
            Archive::Msi,
            "openvpn.exe",
            &[
                "libcrypto-3-arm64.dll",
                "libssl-3-arm64.dll",
                "libpkcs11-helper-1.dll",
                "vcruntime140.dll",
            ],
        )),
        _ => bail!("нет сборки {} для {os}/{arch}", kind.label()),
    }
}

fn set_progress(
    state: &Option<Arc<AppState>>,
    key: &str,
    stage: &str,
    done: u64,
    total: u64,
    error: Option<String>,
) {
    if let Some(st) = state {
        if let Ok(mut map) = st.downloads.lock() {
            map.insert(
                key.to_string(),
                crate::state::DownloadInfo {
                    stage: stage.to_string(),
                    done,
                    total,
                    error,
                },
            );
        }
    }
}

async fn download_once(
    dir: &Path,
    kind: EngineKind,
    asset: &Asset,
    state: &Option<Arc<AppState>>,
) -> Result<()> {
    let key = kind.label();
    set_progress(state, key, "download", 0, 0, None);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .user_agent(format!("wireproxy-control/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let response = client
        .get(&asset.url)
        .send()
        .await
        .with_context(|| format!("не удалось скачать {}", asset.url))?
        .error_for_status()
        .with_context(|| format!("сервер вернул ошибку для {}", asset.url))?;
    let total = response.content_length().unwrap_or(0);
    let archive_path = dir.join(format!(".{key}.download"));
    let mut file = tokio::fs::File::create(&archive_path).await?;
    let mut hasher = Sha256::new();
    let mut done: u64 = 0;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("обрыв загрузки")?;
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        done += chunk.len() as u64;
        set_progress(state, key, "download", done, total, None);
    }
    file.flush().await?;
    drop(file);

    let got = hex::encode(hasher.finalize());
    if !got.eq_ignore_ascii_case(asset.sha256) {
        let _ = tokio::fs::remove_file(&archive_path).await;
        bail!("sha256 не совпал: получено {got}");
    }

    set_progress(state, key, "unpack", done, total, None);
    let archive = archive_path.clone();
    let target_dir = dir.to_path_buf();
    let asset = asset.clone();
    tokio::task::spawn_blocking(move || unpack(&archive, &target_dir, &asset)).await??;
    let _ = tokio::fs::remove_file(&archive_path).await;
    set_progress(state, key, "done", done, total, None);
    Ok(())
}

fn unpack(archive: &Path, dir: &Path, asset: &Asset) -> Result<()> {
    let wanted: Vec<&str> = std::iter::once(asset.exe)
        .chain(asset.extras.iter().copied())
        .collect();
    match asset.archive {
        Archive::Zip => {
            let file = std::fs::File::open(archive)?;
            let mut zip = zip::ZipArchive::new(file)?;
            for name in &wanted {
                if let Ok(mut entry) = zip.by_name(name) {
                    write_member(&dir.join(name), &mut entry)?;
                }
            }
        }
        Archive::TarGz => {
            let file = std::fs::File::open(archive)?;
            let decoder = flate2::read::GzDecoder::new(file);
            let mut tar = tar::Archive::new(decoder);
            for entry in tar.entries()? {
                let mut entry = entry?;
                let path = entry.path()?.to_path_buf();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if wanted.iter().any(|w| w.eq_ignore_ascii_case(name)) {
                    write_member(&dir.join(name), &mut entry)?;
                }
            }
        }
        Archive::Msi => {
            extract_msi(archive, dir, &wanted)?;
        }
    }
    let exe = dir.join(asset.exe);
    if !exe.is_file() {
        bail!("в архиве не найден {}", asset.exe);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755));
    }
    wlog!("движок {}: распакован", asset.exe);
    Ok(())
}

#[cfg(windows)]
fn extract_msi(archive: &Path, dir: &Path, wanted: &[&str]) -> Result<()> {
    let extract_dir = dir.join(".openvpn-msi-extract");
    if extract_dir.exists() {
        let _ = std::fs::remove_dir_all(&extract_dir);
    }
    std::fs::create_dir_all(&extract_dir)?;
    let status = std::process::Command::new("msiexec")
        .arg("/a")
        .arg(archive)
        .arg("/qn")
        .arg(format!("TARGETDIR={}", extract_dir.display()))
        .status()
        .context("не удалось запустить msiexec для извлечения OpenVPN")?;
    if !status.success() {
        let _ = std::fs::remove_dir_all(&extract_dir);
        bail!("msiexec не смог извлечь OpenVPN (код {status})");
    }
    let mut copied = 0usize;
    for name in wanted {
        if let Some(found) = find_file_recursive(&extract_dir, name) {
            let target = dir.join(name);
            let _ = std::fs::remove_file(&target);
            std::fs::copy(&found, &target)
                .with_context(|| format!("не удалось скопировать {} из MSI", name))?;
            copied += 1;
        }
    }
    let _ = std::fs::remove_dir_all(&extract_dir);
    if copied == 0 {
        bail!("в MSI OpenVPN не найдены нужные файлы");
    }
    Ok(())
}

#[cfg(not(windows))]
fn extract_msi(_archive: &Path, _dir: &Path, _wanted: &[&str]) -> Result<()> {
    bail!("автоматическая установка OpenVPN из MSI поддерживается только на Windows")
}

fn find_file_recursive(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = match std::fs::read_dir(&current) {
            Ok(v) => v,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(name))
                .unwrap_or(false)
            {
                return Some(path);
            }
        }
    }
    None
}

fn write_member(target: &Path, reader: &mut impl std::io::Read) -> Result<()> {
    let tmp = target.with_extension("tmp");
    let mut out = std::fs::File::create(&tmp)?;
    std::io::copy(reader, &mut out)?;
    out.flush()?;
    if target.exists() {
        std::fs::remove_file(target)?;
    }
    std::fs::rename(&tmp, target)?;
    Ok(())
}

/// Гарантирует наличие движка в каталоге данных (скачивает при отсутствии).
pub async fn ensure(dir: &Path, kind: EngineKind, state: Option<Arc<AppState>>) -> Result<PathBuf> {
    if let Some(found) = find_engine(kind) {
        return Ok(found);
    }
    let dest = dir.join(kind.exe_name());
    if dest.is_file() {
        return Ok(dest);
    }
    // Стартовая автозагрузка и кнопка «Скачать движки» могут прийти
    // одновременно; фиксированный .download-файл нельзя писать параллельно.
    static DOWNLOAD_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    let _guard = DOWNLOAD_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    if dest.is_file() {
        return Ok(dest);
    }
    let asset = asset(kind)?;
    let mut last: Option<anyhow::Error> = None;
    for attempt in 1..=2u8 {
        match download_once(dir, kind, &asset, &state).await {
            Ok(()) => {
                wlog!("движок {}: готов ({})", kind.label(), kind.exe_name());
                return Ok(dest);
            }
            Err(e) => {
                wlog!(
                    "движок {}: попытка {attempt} не удалась — {e:#}",
                    kind.label()
                );
                last = Some(e);
                if attempt < 2 {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    }
    let err = last.unwrap_or_else(|| anyhow::anyhow!("не удалось скачать движок"));
    set_progress(
        &state,
        kind.label(),
        "error",
        0,
        0,
        Some(format!("{err:#}")),
    );
    Err(err)
}
