//! Secrets: the MCP URL secret and tunnel credentials.
//!
//! Stored in `secrets.toml`, separate from the shareable `config.toml`. On Windows each
//! value is encrypted with DPAPI (bound to the current Windows user), so copying the file
//! to another account or machine does not reveal it. Other platforms fall back to a plain
//! file with owner-only permissions. Secrets must never be logged; use [`redact`].

use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors from reading or writing secrets.
#[derive(Debug, Error)]
pub enum SecretsError {
    /// Filesystem failure.
    #[error("secrets io error: {0}")]
    Io(#[from] std::io::Error),
    /// Malformed secrets file.
    #[error("secrets file is malformed: {0}")]
    Format(String),
    /// Random number generator failure.
    #[error("cannot generate random secret: {0}")]
    Rng(String),
    /// Encryption or decryption failure.
    #[error("cannot protect or unprotect secret: {0}")]
    Protect(String),
}

/// All secrets held by the app.
#[derive(Clone, PartialEq, Eq)]
pub struct Secrets {
    /// 256-bit secret (64 hex chars) embedded in the MCP URL and accepted as a Bearer token.
    pub mcp_secret: String,
    /// ngrok authtoken.
    pub ngrok_authtoken: Option<String>,
    /// cloudflared named-tunnel token.
    pub cloudflared_token: Option<String>,
}

// Manual Debug so secrets can never leak through `{:?}` formatting.
impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secrets")
            .field("mcp_secret", &"***")
            .field(
                "ngrok_authtoken",
                &self.ngrok_authtoken.as_ref().map(|_| "***"),
            )
            .field(
                "cloudflared_token",
                &self.cloudflared_token.as_ref().map(|_| "***"),
            )
            .finish()
    }
}

#[derive(Serialize, Deserialize, Default)]
struct OnDisk {
    mcp_secret: String,
    #[serde(default)]
    ngrok_authtoken: Option<String>,
    #[serde(default)]
    cloudflared_token: Option<String>,
}

impl Secrets {
    /// Generate a fresh secret with no tunnel credentials.
    pub fn generate() -> Result<Self, SecretsError> {
        Ok(Self {
            mcp_secret: random_secret()?,
            ngrok_authtoken: None,
            cloudflared_token: None,
        })
    }

    /// Load from `path`, creating and saving a new secret on first run.
    pub fn load_or_create(path: &Path) -> Result<Self, SecretsError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_file_text(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let s = Self::generate()?;
                s.save(path)?;
                Ok(s)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Replace the MCP secret (revokes the old URL).
    pub fn rotate(&mut self) -> Result<(), SecretsError> {
        self.mcp_secret = random_secret()?;
        Ok(())
    }

    /// Write protected values atomically with owner-only permissions where supported.
    pub fn save(&self, path: &Path) -> Result<(), SecretsError> {
        let disk = OnDisk {
            mcp_secret: seal(&self.mcp_secret)?,
            ngrok_authtoken: self.ngrok_authtoken.as_deref().map(seal).transpose()?,
            cloudflared_token: self.cloudflared_token.as_deref().map(seal).transpose()?,
        };
        let text =
            toml::to_string_pretty(&disk).map_err(|e| SecretsError::Format(e.to_string()))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        restrict_permissions(&tmp)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    fn from_file_text(text: &str) -> Result<Self, SecretsError> {
        let disk: OnDisk = toml::from_str(text).map_err(|e| SecretsError::Format(e.to_string()))?;
        let mcp_secret = open(&disk.mcp_secret)?;
        if mcp_secret.len() < 32 {
            return Err(SecretsError::Format("mcp_secret is too short".into()));
        }
        Ok(Self {
            mcp_secret,
            ngrok_authtoken: disk.ngrok_authtoken.as_deref().map(open).transpose()?,
            cloudflared_token: disk.cloudflared_token.as_deref().map(open).transpose()?,
        })
    }
}

/// 32 random bytes from the OS CSPRNG, as 64 lowercase hex characters. Also used for the
/// per-run session token of the local UI.
pub fn random_secret() -> Result<String, SecretsError> {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).map_err(|e| SecretsError::Rng(e.to_string()))?;
    Ok(hex_encode(&buf))
}

/// Replace every occurrence of any secret in `text` with `***`.
pub fn redact(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for s in secrets {
        if s.len() >= 8 {
            out = out.replace(s, "***");
        }
    }
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut acc, b| {
        let _ = write!(acc, "{b:02x}");
        acc
    })
}

fn hex_decode(s: &str) -> Result<Vec<u8>, SecretsError> {
    if s.len() % 2 != 0 {
        return Err(SecretsError::Format("odd hex length".into()));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            s.get(i..i + 2)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| SecretsError::Format("invalid hex".into()))
        })
        .collect()
}

const TAG_DPAPI: &str = "dpapi1:";
const TAG_PLAIN: &str = "plain1:";

fn seal(value: &str) -> Result<String, SecretsError> {
    #[cfg(windows)]
    {
        let blob = dpapi::protect(value.as_bytes())?;
        Ok(format!("{TAG_DPAPI}{}", hex_encode(&blob)))
    }
    #[cfg(not(windows))]
    {
        Ok(format!("{TAG_PLAIN}{}", hex_encode(value.as_bytes())))
    }
}

fn open(stored: &str) -> Result<String, SecretsError> {
    let bytes = if let Some(hex) = stored.strip_prefix(TAG_PLAIN) {
        hex_decode(hex)?
    } else if let Some(hex) = stored.strip_prefix(TAG_DPAPI) {
        #[cfg(windows)]
        {
            dpapi::unprotect(&hex_decode(hex)?)?
        }
        #[cfg(not(windows))]
        {
            let _ = hex;
            return Err(SecretsError::Protect(
                "DPAPI values can only be read on Windows".into(),
            ));
        }
    } else {
        return Err(SecretsError::Format("unknown secret encoding".into()));
    };
    String::from_utf8(bytes).map_err(|_| SecretsError::Format("secret is not UTF-8".into()))
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) -> Result<(), SecretsError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> Result<(), SecretsError> {
    // Windows: the file lives in the user's profile and values are DPAPI-bound to the user.
    Ok(())
}

/// Windows DPAPI (CryptProtectData / CryptUnprotectData) bound to the current user.
#[cfg(windows)]
mod dpapi {
    use super::SecretsError;
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
    };

    fn blob_from(data: &[u8]) -> Result<CRYPT_INTEGER_BLOB, SecretsError> {
        let len = u32::try_from(data.len())
            .map_err(|_| SecretsError::Protect("secret too large".into()))?;
        Ok(CRYPT_INTEGER_BLOB {
            cbData: len,
            pbData: data.as_ptr().cast_mut(),
        })
    }

    /// Copy the output blob into a Vec and free the system allocation.
    ///
    /// SAFETY: `out` must have been filled by a successful DPAPI call, which allocates
    /// `pbData` with LocalAlloc and sets `cbData` to its length.
    unsafe fn take_output(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        // SAFETY: guaranteed by the caller contract above.
        let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        // SAFETY: pbData was allocated with LocalAlloc by DPAPI and is freed exactly once.
        unsafe { LocalFree(out.pbData.cast()) };
        bytes
    }

    pub fn protect(data: &[u8]) -> Result<Vec<u8>, SecretsError> {
        let input = blob_from(data)?;
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        // SAFETY: `input` points at `data`, which outlives the call; `out` is a valid
        // out-parameter; optional pointers are null.
        let ok = unsafe {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                0,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(SecretsError::Protect("CryptProtectData failed".into()));
        }
        // SAFETY: the call above succeeded.
        Ok(unsafe { take_output(out) })
    }

    pub fn unprotect(data: &[u8]) -> Result<Vec<u8>, SecretsError> {
        let input = blob_from(data)?;
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        // SAFETY: same contract as `protect`.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                0,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(SecretsError::Protect(
                "CryptUnprotectData failed (wrong Windows user?)".into(),
            ));
        }
        // SAFETY: the call above succeeded.
        Ok(unsafe { take_output(out) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_secret_is_256_bit_hex_and_unique() {
        let a = Secrets::generate().unwrap();
        let b = Secrets::generate().unwrap();
        assert_eq!(a.mcp_secret.len(), 64);
        assert!(a.mcp_secret.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a.mcp_secret, b.mcp_secret);
    }

    #[test]
    fn roundtrip_on_disk_and_not_plaintext_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.toml");
        let mut s = Secrets::load_or_create(&path).unwrap();
        s.ngrok_authtoken = Some("2abcDEFghiJKLmno_authtoken".into());
        s.save(&path).unwrap();

        let loaded = Secrets::load_or_create(&path).unwrap();
        assert_eq!(loaded, s);

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("authtoken_value_never_stored"));
        if cfg!(windows) {
            assert!(raw.contains(TAG_DPAPI));
            assert!(!raw.contains(&s.mcp_secret));
        }
    }

    #[test]
    fn rotate_changes_secret() {
        let mut s = Secrets::generate().unwrap();
        let old = s.mcp_secret.clone();
        s.rotate().unwrap();
        assert_ne!(old, s.mcp_secret);
    }

    #[test]
    fn debug_output_hides_secrets() {
        let mut s = Secrets::generate().unwrap();
        s.ngrok_authtoken = Some("topsecrettokenvalue".into());
        let dbg = format!("{s:?}");
        assert!(!dbg.contains(&s.mcp_secret));
        assert!(!dbg.contains("topsecrettokenvalue"));
    }

    #[test]
    fn redact_replaces_secrets() {
        let out = redact("url /mcp/abcdef0123456789 end", &["abcdef0123456789"]);
        assert_eq!(out, "url /mcp/*** end");
        // Very short strings are ignored to avoid mangling ordinary text.
        assert_eq!(redact("abc", &["abc"]), "abc");
    }

    #[test]
    fn malformed_files_are_rejected() {
        assert!(Secrets::from_file_text("mcp_secret = \"nothex\"").is_err());
        assert!(Secrets::from_file_text("garbage = 1").is_err());
        assert!(Secrets::from_file_text("mcp_secret = \"plain1:6162\"").is_err());
    }

    #[test]
    fn hex_roundtrip() {
        let data = [0u8, 1, 127, 128, 255];
        assert_eq!(hex_decode(&hex_encode(&data)).unwrap(), data);
        assert!(hex_decode("abc").is_err());
        assert!(hex_decode("zz").is_err());
    }
}
