//! Locating and installing the tunnel binaries.
//!
//! Lookup order: the app's own `bin` folder, then `PATH`. When nothing is found the binary
//! is downloaded from the vendor and **verified before it is ever executed**:
//!
//! * **ngrok**: the vendor's own updater API (`update.equinox.io/check`, the endpoint that
//!   `ngrok update` uses) returns a versioned download URL and the SHA-256 of the executable.
//! * **cloudflared**: the GitHub release API returns the asset size and its SHA-256 digest.
//!
//! A download is rejected (and deleted) on any size or checksum mismatch, when it is larger
//! than the hard cap, or when the metadata points outside the expected vendor hosts.

use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

/// Hard cap for a download, far above the real size (about 35 to 55 MB).
const MAX_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024;
const EQUINOX_CHECK_URL: &str = "https://update.equinox.io/check";
/// Application id of the ngrok agent v3 in the Equinox update service (read from the agent).
const NGROK_APP_ID: &str = "app_c3U4eZcDbjV";
const NGROK_HOSTS: [&str; 2] = ["bin.equinox.io", "bin.ngrok.com"];
const CLOUDFLARED_LATEST_URL: &str =
    "https://api.github.com/repos/cloudflare/cloudflared/releases/latest";
const CLOUDFLARED_DOWNLOAD_PREFIX: &str =
    "https://github.com/cloudflare/cloudflared/releases/download/";

/// The external programs this crate can manage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binary {
    /// ngrok agent v3.
    Ngrok,
    /// cloudflared.
    Cloudflared,
}

impl Binary {
    /// Short lowercase name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ngrok => "ngrok",
            Self::Cloudflared => "cloudflared",
        }
    }

    pub(crate) fn file_name(self) -> String {
        if cfg!(windows) {
            format!("{}.exe", self.label())
        } else {
            self.label().to_string()
        }
    }
}

/// Download progress shared with the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum InstallProgress {
    /// Nothing is being installed.
    Idle,
    /// Bytes are arriving.
    Downloading {
        /// `ngrok` or `cloudflared`.
        binary: String,
        /// Bytes received so far.
        received: u64,
        /// Total size when the server announced it.
        total: Option<u64>,
    },
    /// Download finished; checking size and checksum.
    Verifying {
        /// `ngrok` or `cloudflared`.
        binary: String,
    },
    /// Installed and verified.
    Done {
        /// `ngrok` or `cloudflared`.
        binary: String,
    },
    /// Rejected or failed.
    Failed {
        /// Human readable reason.
        message: String,
    },
}

/// Why a binary could not be installed.
#[derive(Debug, Error)]
pub enum InstallError {
    /// Only Windows is supported by the downloader.
    #[error("this platform is not supported by the downloader")]
    Unsupported,
    /// Network or HTTP failure.
    #[error("network error: {0}")]
    Http(String),
    /// The vendor metadata was missing, malformed, or pointed somewhere unexpected.
    #[error("unexpected vendor metadata: {0}")]
    BadMetadata(String),
    /// The file size differs from what the vendor announced.
    #[error("size mismatch: expected {expected} bytes, got {actual}")]
    SizeMismatch {
        /// Announced size.
        expected: u64,
        /// Received size.
        actual: u64,
    },
    /// The file is larger than the hard cap.
    #[error("download is larger than the allowed maximum")]
    TooLarge,
    /// The SHA-256 differs from the vendor's value; the file was deleted.
    #[error("checksum mismatch; the downloaded file was discarded")]
    ChecksumMismatch,
    /// Local filesystem failure.
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
}

fn http(e: reqwest::Error) -> InstallError {
    InstallError::Http(e.without_url().to_string())
}

/// What to download and how to verify it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spec {
    pub(crate) url: String,
    /// Lowercase hex SHA-256 of the executable.
    pub(crate) sha256: String,
    /// Expected size when the vendor announces one.
    pub(crate) size: Option<u64>,
}

fn valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

#[derive(Deserialize)]
struct EquinoxReply {
    #[serde(default)]
    available: bool,
    download_url: Option<String>,
    checksum: Option<String>,
}

/// Parse the Equinox update reply into a download spec.
pub(crate) fn parse_equinox(body: &str) -> Result<Spec, InstallError> {
    let bad = |m: &str| Err(InstallError::BadMetadata(m.to_string()));
    let reply: EquinoxReply =
        serde_json::from_str(body).map_err(|e| InstallError::BadMetadata(e.to_string()))?;
    if !reply.available {
        return bad("no release is available");
    }
    let (Some(url), Some(sum)) = (reply.download_url, reply.checksum) else {
        return bad("reply has no download_url or checksum");
    };
    let parsed = Url::parse(&url).map_err(|e| InstallError::BadMetadata(e.to_string()))?;
    let host_ok = parsed.host_str().is_some_and(|h| NGROK_HOSTS.contains(&h));
    if parsed.scheme() != "https" || !host_ok {
        return bad("download URL is not an https URL on an ngrok host");
    }
    if !valid_sha256(&sum) {
        return bad("checksum is not a SHA-256 value");
    }
    Ok(Spec {
        url,
        sha256: sum.to_ascii_lowercase(),
        size: None,
    })
}

#[derive(Deserialize)]
struct Release {
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
    digest: Option<String>,
}

/// Parse a GitHub release into a download spec for `asset_name`.
pub(crate) fn parse_github(body: &str, asset_name: &str) -> Result<Spec, InstallError> {
    let bad = |m: &str| Err(InstallError::BadMetadata(m.to_string()));
    let release: Release =
        serde_json::from_str(body).map_err(|e| InstallError::BadMetadata(e.to_string()))?;
    let Some(asset) = release.assets.into_iter().find(|a| a.name == asset_name) else {
        return bad("release has no asset for this platform");
    };
    if !asset
        .browser_download_url
        .starts_with(CLOUDFLARED_DOWNLOAD_PREFIX)
    {
        return bad("asset URL is not a cloudflared release download");
    }
    let Some(sum) = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
    else {
        return bad("asset has no SHA-256 digest");
    };
    if !valid_sha256(sum) {
        return bad("digest is not a SHA-256 value");
    }
    Ok(Spec {
        url: asset.browser_download_url,
        sha256: sum.to_ascii_lowercase(),
        size: Some(asset.size),
    })
}

/// OS and CPU names as the vendors spell them.
fn target() -> Result<(&'static str, &'static str), InstallError> {
    if !cfg!(windows) {
        return Err(InstallError::Unsupported);
    }
    if cfg!(target_arch = "x86_64") {
        Ok(("windows", "amd64"))
    } else if cfg!(target_arch = "x86") {
        Ok(("windows", "386"))
    } else if cfg!(target_arch = "aarch64") {
        Ok(("windows", "arm64"))
    } else {
        Err(InstallError::Unsupported)
    }
}

async fn resolve_spec(client: &Client, bin: Binary) -> Result<Spec, InstallError> {
    let (os, arch) = target()?;
    match bin {
        Binary::Ngrok => {
            let request = serde_json::json!({
                "app_id": NGROK_APP_ID,
                "channel": "stable",
                "os": os,
                "arch": arch,
                "goarm": "",
                "target_version": "",
                "current_version": "0.0.1",
                "current_sha256": "",
            });
            let text = client
                .post(EQUINOX_CHECK_URL)
                .header("Accept", "application/json; q=1; charset=utf-8")
                .json(&request)
                .send()
                .await
                .map_err(http)?
                .error_for_status()
                .map_err(http)?
                .text()
                .await
                .map_err(http)?;
            parse_equinox(&text)
        }
        Binary::Cloudflared => {
            let text = client
                .get(CLOUDFLARED_LATEST_URL)
                .header("Accept", "application/vnd.github+json")
                .send()
                .await
                .map_err(http)?
                .error_for_status()
                .map_err(http)?
                .text()
                .await
                .map_err(http)?;
            parse_github(&text, &format!("cloudflared-{os}-{arch}.exe"))
        }
    }
}

/// `ngrok version` must report a 3.x agent; older agents lack the flags this crate uses.
async fn ngrok_is_v3(path: &Path) -> bool {
    let mut cmd = tokio::process::Command::new(path);
    cmd.arg("version")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(10), cmd.output()).await else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .starts_with("ngrok version 3.")
}

/// The binary in the app folder, or the first usable one on `PATH`.
pub(crate) async fn find_existing(bin: Binary, bin_dir: &Path) -> Option<PathBuf> {
    let name = bin.file_name();
    let own = bin_dir.join(&name);
    if own.is_file() {
        return Some(own);
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(&name);
        if !candidate.is_file() {
            continue;
        }
        if bin == Binary::Ngrok && !ngrok_is_v3(&candidate).await {
            continue;
        }
        return Some(candidate);
    }
    None
}

/// Find the binary or download and verify it into `bin_dir`.
pub(crate) async fn ensure_binary(
    bin: Binary,
    bin_dir: &Path,
    client: &Client,
    progress: &watch::Sender<InstallProgress>,
) -> Result<PathBuf, InstallError> {
    if let Some(found) = find_existing(bin, bin_dir).await {
        return Ok(found);
    }
    let result = install(bin, bin_dir, client, progress).await;
    match &result {
        Ok(_) => progress.send_replace(InstallProgress::Done {
            binary: bin.label().into(),
        }),
        Err(e) => progress.send_replace(InstallProgress::Failed {
            message: e.to_string(),
        }),
    };
    result
}

async fn install(
    bin: Binary,
    bin_dir: &Path,
    client: &Client,
    progress: &watch::Sender<InstallProgress>,
) -> Result<PathBuf, InstallError> {
    progress.send_replace(InstallProgress::Downloading {
        binary: bin.label().into(),
        received: 0,
        total: None,
    });
    let spec = resolve_spec(client, bin).await?;
    tokio::fs::create_dir_all(bin_dir).await?;
    let dest = bin_dir.join(bin.file_name());
    download_verified(client, &spec, &dest, bin, progress).await?;
    Ok(dest)
}

/// Download `spec` to `dest`, verifying size and SHA-256 before the file is put in place.
pub(crate) async fn download_verified(
    client: &Client,
    spec: &Spec,
    dest: &Path,
    bin: Binary,
    progress: &watch::Sender<InstallProgress>,
) -> Result<(), InstallError> {
    let part = dest.with_extension("part");
    match download_to(client, spec, &part, bin, progress).await {
        Ok(()) => {
            let _ = tokio::fs::remove_file(dest).await;
            tokio::fs::rename(&part, dest).await?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755)).await?;
            }
            Ok(())
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            Err(e)
        }
    }
}

async fn download_to(
    client: &Client,
    spec: &Spec,
    part: &Path,
    bin: Binary,
    progress: &watch::Sender<InstallProgress>,
) -> Result<(), InstallError> {
    if spec.size.is_some_and(|s| s > MAX_DOWNLOAD_BYTES) {
        return Err(InstallError::TooLarge);
    }
    let mut response = client
        .get(&spec.url)
        .send()
        .await
        .map_err(http)?
        .error_for_status()
        .map_err(http)?;
    let announced = response.content_length();
    if let (Some(expected), Some(total)) = (spec.size, announced)
        && expected != total
    {
        return Err(InstallError::SizeMismatch {
            expected,
            actual: total,
        });
    }
    let expected_size = spec.size.or(announced);

    let mut file = tokio::fs::File::create(part).await?;
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    let mut reported: u64 = 0;
    while let Some(chunk) = response.chunk().await.map_err(http)? {
        received += chunk.len() as u64;
        if received > MAX_DOWNLOAD_BYTES {
            return Err(InstallError::TooLarge);
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        if received - reported >= 128 * 1024 {
            reported = received;
            progress.send_replace(InstallProgress::Downloading {
                binary: bin.label().into(),
                received,
                total: expected_size,
            });
        }
    }
    file.flush().await?;
    file.sync_all().await?;
    drop(file);

    progress.send_replace(InstallProgress::Verifying {
        binary: bin.label().into(),
    });
    if let Some(expected) = expected_size
        && expected != received
    {
        return Err(InstallError::SizeMismatch {
            expected,
            actual: received,
        });
    }
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !actual.eq_ignore_ascii_case(&spec.sha256) {
        return Err(InstallError::ChecksumMismatch);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
