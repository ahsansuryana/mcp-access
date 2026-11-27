//! mcp-access binary: system tray on the main thread, services on a tokio runtime.
//!
//! `--headless` skips the tray and runs until Ctrl+C (useful for development and CI).
//!
//! `--autostart=on|off` and `--start-tunnel=on|off` change the start-up options and exit; the
//! installer uses them for the choices made in its wizard.

// No console window in release builds; errors go to log files and a message box instead.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod autostart;
mod backend;
mod icons;
mod logging;
mod platform;
mod startup;
mod tray;
mod tray_model;

use std::sync::Arc;

use mcp_access_core::{AppPaths, Config, SharedState};
use single_instance::SingleInstance;

use crate::backend::Backend;

/// Name of the process-wide lock that keeps a second copy from starting.
const INSTANCE_NAME: &str = "mcp-access.single-instance.v1";

fn main() {
    let code = match run() {
        Ok(()) => 0,
        Err(message) => {
            tracing::error!("fatal: {message}");
            // Run by the installer: no dialog, it could block a silent install.
            let args: Vec<String> = std::env::args().collect();
            if !startup::is_requested(&args) {
                platform::fatal_dialog("mcp-access", &message);
            }
            1
        }
    };
    // Guards and the runtime were dropped when `run` returned, so logs are flushed.
    std::process::exit(code);
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let headless = args.iter().any(|a| a == "--headless");
    let paths = AppPaths::from_env().map_err(|e| format!("Folder data tidak ditemukan: {e}"))?;

    let _log_guard = logging::init(&paths.logs_dir());
    logging::install_panic_hook(paths.logs_dir());

    // Keep the lock alive until the function ends.
    let instance = SingleInstance::new(INSTANCE_NAME)
        .map_err(|e| format!("Pemeriksaan instance gagal: {e}"))?;
    if startup::is_requested(&args) {
        // Configure and leave. A running copy keeps its settings in memory and would overwrite
        // the change, so refuse instead of racing it.
        if !instance.is_single() {
            return Err("mcp-access sedang berjalan; tutup dulu sebelum mengubah opsi.".into());
        }
        return startup::run(&startup::parse(&args)?, &paths);
    }
    if !instance.is_single() {
        // The first copy is already running: show its dashboard and leave.
        let port = Config::load(&paths.config_file())
            .map(|c| c.server.ui_port)
            .unwrap_or(7777);
        tracing::info!("already running; opening the dashboard");
        platform::open_url(&format!("http://127.0.0.1:{port}/"));
        return Ok(());
    }

    let state = Arc::new(
        SharedState::load(paths).map_err(|e| format!("Konfigurasi tidak bisa dimuat: {e}"))?,
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("Runtime gagal dimulai: {e}"))?;
    let backend = runtime.block_on(Backend::start(Arc::clone(&state)))?;
    if startup::should_start_tunnel(&state.config()) {
        tracing::info!("starting the tunnel (option: start with the app)");
        backend.tunnel.start();
    }

    if headless {
        let port = state.config().server.ui_port;
        eprintln!("mcp-access berjalan (tanpa tray).");
        eprintln!("  Dashboard : http://127.0.0.1:{port}/");
        eprintln!("  Tekan Ctrl+C untuk berhenti.");
        runtime.block_on(async {
            let _ = tokio::signal::ctrl_c().await;
        });
        runtime.block_on(backend.shutdown());
        return Ok(());
    }

    let handles = tray::Handles {
        state,
        tunnel: Arc::clone(&backend.tunnel),
        approvals: Arc::clone(&backend.approvals),
    };
    let tray_result = tray::run(runtime.handle(), handles);
    // The tray icon is gone by now; stop the tunnel and listeners before exiting, even if the
    // tray failed to start.
    runtime.block_on(backend.shutdown());
    tray_result
}
