//! Router-специфичный движок ByeDPI (ciadpi). Xray/Telegram sidecar
//! устанавливаются и запускаются общим desktop-ядром.
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

const BYEDPI_URL: &str =
    "https://github.com/hufrea/byedpi/releases/download/v0.17.3/byedpi-17.3-aarch64.tar.gz";
const BYEDPI_SHA256: &str =
    "d5806504e159e8119ede5af1164a609251b0520cd4483a7db611b6d238b9404b";

pub fn bin_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("bin")
}

pub fn ciadpi_path(data_dir: &Path) -> PathBuf {
    bin_dir(data_dir).join("ciadpi")
}

pub async fn ensure_ciadpi(data_dir: &Path) -> Result<PathBuf> {
    let dest = ciadpi_path(data_dir);
    if dest.is_file() {
        ensure_executable(&dest)?;
        return Ok(dest);
    }
    if std::env::consts::OS != "linux" || std::env::consts::ARCH != "aarch64" {
        bail!("ciadpi поддерживается только для linux/aarch64");
    }
    fs::create_dir_all(bin_dir(data_dir))?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(240))
        .user_agent(format!("wireproxy-control/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let response = client
        .get(BYEDPI_URL)
        .send()
        .await
        .context("не удалось скачать ciadpi")?
        .error_for_status()
        .context("сервер вернул ошибку для ciadpi")?;
    let bytes = response.bytes().await?.to_vec();
    let got = hex::encode(Sha256::digest(&bytes));
    if !got.eq_ignore_ascii_case(BYEDPI_SHA256) {
        bail!("sha256 ciadpi не совпал: {got}");
    }
    let decoder = flate2::read::GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    let mut found = false;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_path_buf();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "ciadpi" || name.starts_with("ciadpi") {
            let mut data = Vec::new();
            entry.read_to_end(&mut data)?;
            fs::write(&dest, &data)?;
            found = true;
            break;
        }
    }
    if !found {
        bail!("в архиве ByeDPI не найден ciadpi");
    }
    ensure_executable(&dest)?;
    Ok(dest)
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
