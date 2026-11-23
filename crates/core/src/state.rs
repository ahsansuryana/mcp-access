//! Application directories, shared status types, and the shared runtime state.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::Serialize;
use thiserror::Error;

use crate::config::{Config, ConfigError};
use crate::secrets::{Secrets, SecretsError};

/// Errors raised by shared state operations.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Configuration problem.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// Secrets problem.
    #[error(transparent)]
    Secrets(#[from] SecretsError),
    /// The platform data directories could not be determined.
    #[error("cannot determine application directories: {0}")]
    NoDirs(String),
}

/// Directories used by the app. Config and secrets are roaming; logs and binaries are local.
#[derive(Debug, Clone)]
pub struct AppPaths {
    /// `%APPDATA%\mcp-access`
    pub config_dir: PathBuf,
    /// `%LOCALAPPDATA%\mcp-access`
    pub data_dir: PathBuf,
}

impl AppPaths {
    /// Resolve from environment variables (Windows first, XDG/HOME for porting).
    pub fn from_env() -> Result<Self, CoreError> {
        #[cfg(windows)]
        let (cfg, data) = (
            std::env::var_os("APPDATA"),
            std::env::var_os("LOCALAPPDATA"),
        );
        #[cfg(not(windows))]
        let (cfg, data) = {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            (
                std::env::var_os("XDG_CONFIG_HOME")
                    .map(PathBuf::from)
                    .or_else(|| home.as_ref().map(|h| h.join(".config"))),
                std::env::var_os("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .or_else(|| home.as_ref().map(|h| h.join(".local/share"))),
            )
        };
        match (cfg, data) {
            (Some(c), Some(d)) => Ok(Self {
                config_dir: PathBuf::from(c).join("mcp-access"),
                data_dir: PathBuf::from(d).join("mcp-access"),
            }),
            _ => Err(CoreError::NoDirs("missing APPDATA/LOCALAPPDATA".into())),
        }
    }

    /// Everything under one base directory (tests and portable mode).
    pub fn with_base(base: &Path) -> Self {
        Self {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
        }
    }

    /// `config.toml`
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
    /// `secrets.toml` (values are protected, see `secrets.rs`).
    pub fn secrets_file(&self) -> PathBuf {
        self.config_dir.join("secrets.toml")
    }
    /// Rotating application logs.
    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }
    /// Downloaded helper binaries (ngrok, cloudflared).
    pub fn bin_dir(&self) -> PathBuf {
        self.data_dir.join("bin")
    }
    /// Audit log directory.
    pub fn audit_dir(&self) -> PathBuf {
        self.data_dir.join("audit")
    }
}

/// Tunnel status shared with the tray and the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TunnelStatus {
    /// Not running.
    Stopped,
    /// Starting or reconnecting.
    Starting,
    /// Up, with the public base URL.
    Connected {
        /// Public https URL of the tunnel.
        url: String,
    },
    /// Failed, with a human readable reason.
    Error {
        /// Reason (never contains secrets).
        message: String,
    },
}

/// Config and secrets shared between the server, tunnel manager, and tray.
#[derive(Debug)]
pub struct SharedState {
    /// Directories in use.
    pub paths: AppPaths,
    config: RwLock<Config>,
    secrets: RwLock<Secrets>,
}

impl SharedState {
    /// Load config and secrets, creating the MCP secret on first run.
    pub fn load(paths: AppPaths) -> Result<Self, CoreError> {
        let config = Config::load(&paths.config_file())?;
        let secrets = Secrets::load_or_create(&paths.secrets_file())?;
        Ok(Self {
            paths,
            config: RwLock::new(config),
            secrets: RwLock::new(secrets),
        })
    }

    /// Snapshot of the configuration.
    pub fn config(&self) -> Config {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Validate, persist, and publish a new configuration.
    pub fn set_config(&self, new: Config) -> Result<(), CoreError> {
        new.save(&self.paths.config_file())?;
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = new;
        Ok(())
    }

    /// Snapshot of the secrets. Never log the result.
    pub fn secrets(&self) -> Secrets {
        self.secrets
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Apply a change to the secrets and persist it.
    pub fn update_secrets(&self, f: impl FnOnce(&mut Secrets)) -> Result<(), CoreError> {
        let mut guard = self.secrets.write().unwrap_or_else(|e| e.into_inner());
        let mut next = guard.clone();
        f(&mut next);
        next.save(&self.paths.secrets_file())?;
        *guard = next;
        Ok(())
    }

    /// Final connector URL for Claude.ai, when a domain is configured.
    pub fn public_mcp_url(&self) -> Option<String> {
        let domain = self.config().tunnel.domain;
        let domain = domain.trim();
        if domain.is_empty() {
            return None;
        }
        Some(format!(
            "https://{domain}/mcp/{}",
            self.secrets().mcp_secret
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_creates_secret_and_persists_config() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_base(dir.path());
        let st = SharedState::load(paths.clone()).unwrap();
        let secret = st.secrets().mcp_secret;
        assert_eq!(secret.len(), 64);

        let mut cfg = st.config();
        cfg.tunnel.domain = "demo.ngrok-free.app".into();
        st.set_config(cfg).unwrap();

        let again = SharedState::load(paths).unwrap();
        assert_eq!(again.secrets().mcp_secret, secret);
        assert_eq!(again.config().tunnel.domain, "demo.ngrok-free.app");
        assert_eq!(
            again.public_mcp_url().unwrap(),
            format!("https://demo.ngrok-free.app/mcp/{secret}")
        );
    }

    #[test]
    fn invalid_config_is_not_published() {
        let dir = tempfile::tempdir().unwrap();
        let st = SharedState::load(AppPaths::with_base(dir.path())).unwrap();
        let mut bad = st.config();
        bad.server.mcp_port = bad.server.ui_port;
        assert!(st.set_config(bad).is_err());
        assert_ne!(st.config().server.mcp_port, st.config().server.ui_port);
    }

    #[test]
    fn public_url_requires_domain() {
        let dir = tempfile::tempdir().unwrap();
        let st = SharedState::load(AppPaths::with_base(dir.path())).unwrap();
        assert!(st.public_mcp_url().is_none());
    }
}
