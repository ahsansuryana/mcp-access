//! Management of the external tunnel process (ngrok / cloudflared).
//!
//! [`TunnelManager`] supervises one tunnel child process: it finds or downloads the
//! binary (with checksum and size verification), starts it inside a Windows Job Object,
//! reports `stopped | starting | connected | error` through a watch channel, restarts it
//! with exponential backoff, and stops it cleanly on exit. The tunnel only ever targets
//! the MCP port, never the UI port (see D-006).

mod backoff;
mod cloudflared;
mod install;
mod manager;
mod ngrok;
mod plan;
mod process;

pub use install::{Binary, InstallError, InstallProgress};
pub use manager::TunnelManager;
