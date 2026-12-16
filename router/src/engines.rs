use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

const XRAY_URL: &str = "https://github.com/XTLS/Xray-core/releases/download/v26.11.9/Xray-linux-arm64-v8a.zip";
const XRAY_SHA256: &str = "64ed6858982a7f5eb85d88b811089063bd4f17561f4c8f44e0f1dc8e6f6430be";

const BYEDPI_URL: &str = "https://github.com/hufrea/byedpi/releases/download/v0.17.3/byedpi-17.3-aarch64.tar.gz";
const BYEDPI_SHA256: &str = "d5806504e159e8119ede5af1164a609251b0520cd4483a7db611b6d238b9404b";
const TGWS_URL: &str =
    "https://github.com/devcustrom/vless-pac-proxy/releases/latest/download/tgws-proxy-linux-arm64";

#[derive(Debug, Clone, Copy)]
pub enum EngineKind {
    Xray,
    ByeDpi,
    Tgws,
}

impl EngineKind {
    pub fn name(self) -> &'static str {
        match self {
            EngineKind::Xray => "xray",
            EngineKind::ByeDpi => "ciadpi",
            EngineKind::Tgws => "tgws-proxy",
        }
    }

}

pub fn bin_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("bin")
}

pub fn engine_path(data_dir: &Path, kind: EngineKind) -> Result<PathBuf> {
    let path = bin_dir(data_dir).join(kind.name());
    if path.is_file() {
        return Ok(path);
    }
    bail!(
        "движок {} ещё не установлен (ожидается {})",
        kind.name(),
        path.display()
    )
}

pub async fn ensure_engine(data_dir: &Path, kind: EngineKind) -> Result<PathBuf> {
    if let Ok(path) = engine_path(data_dir, kind) {
        ensure_executable(&path)?;
        return Ok(path);
    }
    if std::env::consts::OS != "linux" || std::env::consts::ARCH != "aarch64" {
        bail!(
            "автозагрузка {} поддерживается только для linux/aarch64 (сейчас {}/{})",
            kind.name(),
            std::env::consts::OS,
            std::env::consts::ARCH
        );
    }
    fs::create_dir_all(bin_dir(data_dir))?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(240))
        .user_agent(format!("wireproxy-router/{}", crate::state::APP_VERSION))
        .build()?;
    let (url, sha) = match kind {
        EngineKind::Xray => (XRAY_URL, Some(XRAY_SHA256)),
        EngineKind::ByeDpi => (BYEDPI_URL, Some(BYEDPI_SHA256)),
        EngineKind::Tgws => (TGWS_URL, None),
    };
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("не удалось скачать {}", kind.name()))?
        .error_for_status()
        .with_context(|| format!("сервер вернул ошибку для {}", kind.name()))?;
    let bytes = response.bytes().await?.to_vec();
    if let Some(expected) = sha {
        let got = hex::encode(Sha256::digest(&bytes));
        if !got.eq_ignore_ascii_case(expected) {
            bail!("sha256 {} не совпал: {got}", kind.name());
        }
    }
    let dest = bin_dir(data_dir).join(kind.name());
    match kind {
        EngineKind::Xray => extract_xray(&bytes, &dest)?,
        EngineKind::ByeDpi => extract_ciadpi(&bytes, &dest)?,
        EngineKind::Tgws => {
            if bytes.len() < 4 || &bytes[..4] != b"\x7fELF" {
                bail!("tgws-proxy: скачанный файл не является ELF");
            }
            fs::write(&dest, &bytes)?;
        }
    }
    ensure_executable(&dest)?;
    Ok(dest)
}

fn extract_xray(bytes: &[u8], dest: &Path) -> Result<()> {
    let reader = Cursor::new(bytes);
    let mut zip = zip::ZipArchive::new(reader).context("xray zip повреждён")?;
    let wanted = ["xray", "geoip.dat", "geosite.dat"];
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    for name in wanted {
        let mut found = None;
        for i in 0..zip.len() {
            let entry = zip.by_index(i)?;
            let file_name = Path::new(entry.name())
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            if file_name.eq_ignore_ascii_case(name) {
                found = Some(i);
                break;
            }
        }
        let Some(index) = found else {
            if name == "xray" {
                bail!("в архиве xray не найден бинарник");
            }
            continue;
        };
        let mut entry = zip.by_index(index)?;
        let target = if name == "xray" {
            dest.to_path_buf()
        } else {
            parent.join(name)
        };
        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;
        let tmp = target.with_extension("tmp");
        fs::write(&tmp, &data)?;
        if target.exists() {
            let _ = fs::remove_file(&target);
        }
        fs::rename(&tmp, &target)?;
    }
    Ok(())
}

fn extract_ciadpi(bytes: &[u8], dest: &Path) -> Result<()> {
    let decoder = flate2::read::GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_path_buf();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "ciadpi" || name.starts_with("ciadpi") {
            let mut data = Vec::new();
            entry.read_to_end(&mut data)?;
            fs::write(dest, &data)?;
            return Ok(());
        }
    }
    bail!("в архиве ByeDPI не найден ciadpi");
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
