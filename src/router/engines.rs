//! Движок ByeDPI (ciadpi) для router- и desktop-платформ. Xray/Telegram
//! sidecar устанавливаются и запускаются общим desktop-ядром.
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

const BYEDPI_AARCH64_URL: &str =
    "https://github.com/hufrea/byedpi/releases/download/v0.17.3/byedpi-17.3-aarch64.tar.gz";
const BYEDPI_AARCH64_SHA256: &str =
    "d5806504e159e8119ede5af1164a609251b0520cd4483a7db611b6d238b9404b";
const BYEDPI_X86_64_LINUX_URL: &str =
    "https://github.com/hufrea/byedpi/releases/download/v0.17.3/byedpi-17.3-x86_64.tar.gz";
const BYEDPI_X86_64_LINUX_SHA256: &str =
    "98f73c32eacb571ebd88d790f6376ed9e70f02d44c1fe862472ecea75cd7117d";
const BYEDPI_X86_64_WIN_URL: &str =
    "https://github.com/hufrea/byedpi/releases/download/v0.17.3/byedpi-17.3-x86_64-w64.zip";
const BYEDPI_X86_64_WIN_SHA256: &str =
    "70d2c94147193cb915f9c6eb5144b8d404dacbcfa90bda2383b6b211afafa456";

pub fn bin_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("bin")
}

pub fn ciadpi_path(data_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        bin_dir(data_dir).join("ciadpi.exe")
    } else {
        bin_dir(data_dir).join("ciadpi")
    }
}

pub async fn ensure_ciadpi(data_dir: &Path) -> Result<PathBuf> {
    let dest = ciadpi_path(data_dir);
    if dest.is_file() {
        ensure_executable(&dest)?;
        return Ok(dest);
    }
    let (url, sha, archive_kind) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "aarch64") => (BYEDPI_AARCH64_URL, BYEDPI_AARCH64_SHA256, "tar.gz"),
        ("linux", "x86_64") => (BYEDPI_X86_64_LINUX_URL, BYEDPI_X86_64_LINUX_SHA256, "tar.gz"),
        ("windows", "x86_64") => (BYEDPI_X86_64_WIN_URL, BYEDPI_X86_64_WIN_SHA256, "zip"),
        (os, arch) => bail!("ciadpi недоступен для {os}/{arch}"),
    };
    if !url.starts_with("https://github.com/hufrea/byedpi/releases/download/") {
        bail!("недоверенный URL загрузки ciadpi");
    }
    fs::create_dir_all(bin_dir(data_dir))?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(240))
        .user_agent(format!("wireproxy-control/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let response = client
        .get(url)
        .send()
        .await
        .context("не удалось скачать ciadpi")?
        .error_for_status()
        .context("сервер вернул ошибку для ciadpi")?;
    let bytes = response.bytes().await?.to_vec();
    let got = hex::encode(Sha256::digest(&bytes));
    if !got.eq_ignore_ascii_case(sha) {
        bail!("sha256 ciadpi не совпал: {got}");
    }
    let data = match archive_kind {
        "zip" => extract_ciadpi_zip(&bytes)?,
        _ => extract_ciadpi_tar_gz(&bytes)?,
    };
    fs::write(&dest, &data)?;
    ensure_executable(&dest)?;
    Ok(dest)
}

fn extract_ciadpi_tar_gz(bytes: &[u8]) -> Result<Vec<u8>> {
    let decoder = flate2::read::GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_path_buf();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "ciadpi" || name.starts_with("ciadpi") {
            let mut data = Vec::new();
            entry.read_to_end(&mut data)?;
            return Ok(data);
        }
    }
    bail!("в архиве ByeDPI не найден ciadpi")
}

fn extract_ciadpi_zip(bytes: &[u8]) -> Result<Vec<u8>> {
    let reader = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(reader).context("некорректный zip ByeDPI")?;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index)?;
        let name = file.name().rsplit('/').next().unwrap_or(file.name()).to_string();
        if name == "ciadpi.exe" || name.starts_with("ciadpi") {
            let mut data = Vec::new();
            file.read_to_end(&mut data)?;
            return Ok(data);
        }
    }
    bail!("в архиве ByeDPI не найден ciadpi.exe")
}

fn ensure_executable(path: &Path) -> Result<()> {
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}
