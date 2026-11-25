//! "Run when Windows starts" (HKCU `Run` key through the `auto-launch` crate).

use auto_launch::{AutoLaunch, AutoLaunchBuilder};

const APP_NAME: &str = "mcp-access";

fn launcher() -> Result<AutoLaunch, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = exe
        .to_str()
        .ok_or_else(|| "path to the program is not valid text".to_string())?;
    AutoLaunchBuilder::new()
        .set_app_name(APP_NAME)
        .set_app_path(path)
        .build()
        .map_err(|e| e.to_string())
}

/// Whether the entry exists, or `None` when it cannot be read.
pub fn is_enabled() -> Option<bool> {
    launcher().ok()?.is_enabled().ok()
}

/// Create or remove the entry.
pub fn set(enabled: bool) -> Result<(), String> {
    let launcher = launcher()?;
    let result = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    result.map_err(|e| e.to_string())
}
