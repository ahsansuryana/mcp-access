//! mcp-access binary. Until the tray arrives (M7) this runs headless: it serves the local UI
//! and the `/mcp` endpoint, and stops on Ctrl+C.

use std::error::Error;
use std::sync::Arc;

use mcp_access_core::{AppPaths, SharedState};
use mcp_access_mcp::AuditLog;
use mcp_access_server::{Approvals, McpApp, UiApp, secret_values, serve, serve_ui};
use mcp_access_tunnel::TunnelManager;
use tokio::net::TcpListener;
use tokio::sync::watch;

fn main() -> Result<(), Box<dyn Error>> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run())
}

async fn run() -> Result<(), Box<dyn Error>> {
    let paths = AppPaths::from_env()?;
    let audit_dir = paths.audit_dir();
    let state = Arc::new(SharedState::load(paths)?);
    let cfg = state.config();

    let secrets_state = Arc::clone(&state);
    let audit = Arc::new(AuditLog::new(&audit_dir, 10_000_000, 5, move || {
        secret_values(&secrets_state)
    })?);
    let approvals = Arc::new(Approvals::new());
    let tunnel = Arc::new(TunnelManager::spawn(Arc::clone(&state)));

    // Both listeners are loopback-only; the tunnel is what exposes `/mcp` to the internet.
    let ui_listener = TcpListener::bind(("127.0.0.1", cfg.server.ui_port)).await?;
    let mcp_listener = TcpListener::bind(("127.0.0.1", cfg.server.mcp_port)).await?;

    let ui = UiApp::new(
        Arc::clone(&state),
        tunnel,
        Arc::clone(&approvals),
        Arc::clone(&audit),
        cfg.server.ui_port,
    )?;
    let mcp = McpApp::new(state, approvals, audit);

    let (stop_tx, stop_rx) = watch::channel(false);
    let wait = |mut rx: watch::Receiver<bool>| async move {
        let _ = rx.wait_for(|stopped| *stopped).await;
    };
    let ui_task = tokio::spawn(serve_ui(ui_listener, ui, wait(stop_rx.clone())));
    let mcp_task = tokio::spawn(serve(mcp_listener, mcp, wait(stop_rx)));

    eprintln!("mcp-access berjalan.");
    eprintln!("  Dashboard : http://localhost:{}/", cfg.server.ui_port);
    eprintln!("  Tekan Ctrl+C untuk berhenti.");

    tokio::signal::ctrl_c().await?;
    let _ = stop_tx.send(true);
    let _ = ui_task.await;
    let _ = mcp_task.await;
    Ok(())
}
