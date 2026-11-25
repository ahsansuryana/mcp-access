//! The long-running services: tunnel supervisor, `/mcp` listener and the local UI listener.
//! The tray (or headless mode) owns a [`Backend`] and calls [`Backend::shutdown`] on exit.

use std::sync::Arc;

use mcp_access_core::{AppPaths, SharedState};
use mcp_access_mcp::AuditLog;
use mcp_access_server::{Approvals, McpApp, UiApp, secret_values, serve, serve_ui};
use mcp_access_tunnel::TunnelManager;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Handles to everything the app started.
pub struct Backend {
    /// Tunnel supervisor.
    pub tunnel: Arc<TunnelManager>,
    /// Approval queue.
    pub approvals: Arc<Approvals>,
    stop: watch::Sender<bool>,
    ui_task: JoinHandle<std::io::Result<()>>,
    mcp_task: JoinHandle<std::io::Result<()>>,
}

/// Bind a loopback listener, with a message a non-technical person can act on.
async fn bind(port: u16, what: &str) -> Result<TcpListener, String> {
    TcpListener::bind(("127.0.0.1", port)).await.map_err(|e| {
        format!(
            "Port {port} untuk {what} tidak bisa dipakai ({e}).\n\
             Tutup program lain yang memakainya, atau ganti port di config.toml."
        )
    })
}

impl Backend {
    /// Start everything. Must run inside a tokio runtime. Both listeners are loopback-only; the
    /// tunnel is what exposes `/mcp` to the internet (D-006).
    pub async fn start(state: Arc<SharedState>) -> Result<Self, String> {
        let cfg = state.config();
        let paths: &AppPaths = &state.paths;

        let secrets_state = Arc::clone(&state);
        let audit = Arc::new(
            AuditLog::new(&paths.audit_dir(), 10_000_000, 5, move || {
                secret_values(&secrets_state)
            })
            .map_err(|e| format!("Log audit tidak bisa dibuka: {e}"))?,
        );
        let approvals = Arc::new(Approvals::new());

        let ui_listener = bind(cfg.server.ui_port, "dashboard").await?;
        let mcp_listener = bind(cfg.server.mcp_port, "server MCP").await?;

        let tunnel = Arc::new(TunnelManager::spawn(Arc::clone(&state)));
        let ui = UiApp::new(
            Arc::clone(&state),
            Arc::clone(&tunnel),
            Arc::clone(&approvals),
            Arc::clone(&audit),
            cfg.server.ui_port,
        )
        .map_err(|e| format!("Gagal menyiapkan dashboard: {e}"))?;
        let mcp = McpApp::new(Arc::clone(&state), Arc::clone(&approvals), audit);

        let (stop, stop_rx) = watch::channel(false);
        let wait = |mut rx: watch::Receiver<bool>| async move {
            let _ = rx.wait_for(|stopped| *stopped).await;
        };
        let ui_task = tokio::spawn(serve_ui(ui_listener, ui, wait(stop_rx.clone())));
        let mcp_task = tokio::spawn(serve(mcp_listener, mcp, wait(stop_rx)));
        tracing::info!(
            ui_port = cfg.server.ui_port,
            mcp_port = cfg.server.mcp_port,
            "services started"
        );
        Ok(Self {
            tunnel,
            approvals,
            stop,
            ui_task,
            mcp_task,
        })
    }

    /// Stop the tunnel (and its process tree), then both listeners.
    pub async fn shutdown(self) {
        tracing::info!("shutting down");
        let _ = self.stop.send(true);
        self.tunnel.shutdown().await;
        let _ = self.ui_task.await;
        let _ = self.mcp_task.await;
        tracing::info!("shutdown complete");
    }
}
