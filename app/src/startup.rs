//! Start-up behaviour: the installer's command line and the rule for starting the tunnel.
//!
//! The installer runs `mcp-access.exe --autostart=on|off --start-tunnel=on|off` once, after the
//! files are copied and before the app is launched. The change goes through the same config file
//! and the same Windows entry the settings page uses, so the two can never disagree.

use mcp_access_core::{AppPaths, Config};

use crate::autostart;

/// What the command line asked to change; `None` leaves a setting alone.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct StartupChange {
    pub autostart: Option<bool>,
    pub start_tunnel: Option<bool>,
}

/// Whether any start-up flag is present (such a run configures and exits, it never starts the app).
pub fn is_requested(args: &[String]) -> bool {
    args.iter()
        .any(|a| a.starts_with("--autostart=") || a.starts_with("--start-tunnel="))
}

fn on_off(flag: &str, value: &str) -> Result<bool, String> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        other => Err(format!(
            "{flag}: nilai harus on atau off, bukan \"{other}\""
        )),
    }
}

/// Read the start-up flags out of the arguments (unrelated arguments are ignored).
pub fn parse(args: &[String]) -> Result<StartupChange, String> {
    let mut change = StartupChange::default();
    for arg in args {
        if let Some(value) = arg.strip_prefix("--autostart=") {
            change.autostart = Some(on_off("--autostart", value)?);
        } else if let Some(value) = arg.strip_prefix("--start-tunnel=") {
            change.start_tunnel = Some(on_off("--start-tunnel", value)?);
        }
    }
    Ok(change)
}

impl StartupChange {
    pub fn apply(&self, config: &mut Config) {
        if let Some(v) = self.autostart {
            config.app.autostart = v;
        }
        if let Some(v) = self.start_tunnel {
            config.app.start_tunnel_on_launch = v;
        }
    }
}

/// Write the change to the config file and make the Windows entry match.
pub fn run(change: &StartupChange, paths: &AppPaths) -> Result<(), String> {
    let file = paths.config_file();
    let mut config = Config::load(&file).map_err(|e| format!("Konfigurasi tidak terbaca: {e}"))?;
    change.apply(&mut config);
    config
        .save(&file)
        .map_err(|e| format!("Konfigurasi tidak bisa disimpan: {e}"))?;
    if let Some(wanted) = change.autostart {
        autostart::set(wanted)?;
    }
    tracing::info!(
        autostart = ?change.autostart,
        start_tunnel = ?change.start_tunnel,
        "startup options updated"
    );
    Ok(())
}

/// Whether the tunnel should be started as soon as the app is up: the option is on and there is
/// a domain to serve (without one the tunnel could only fail).
pub fn should_start_tunnel(config: &Config) -> bool {
    config.app.start_tunnel_on_launch && !config.tunnel.domain.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_both_flags_and_ignores_others() {
        let change = parse(&args(&[
            "--autostart=on",
            "--headless",
            "--start-tunnel=off",
        ]))
        .unwrap();
        assert_eq!(
            change,
            StartupChange {
                autostart: Some(true),
                start_tunnel: Some(false)
            }
        );
    }

    #[test]
    fn a_single_flag_leaves_the_other_alone() {
        let change = parse(&args(&["--start-tunnel=on"])).unwrap();
        assert_eq!(change.autostart, None);
        assert_eq!(change.start_tunnel, Some(true));
    }

    #[test]
    fn bad_values_are_rejected() {
        assert!(parse(&args(&["--autostart=yes"])).is_err());
        assert!(parse(&args(&["--start-tunnel="])).is_err());
    }

    #[test]
    fn requested_only_with_a_startup_flag() {
        assert!(is_requested(&args(&["--autostart=off"])));
        assert!(is_requested(&args(&["x", "--start-tunnel=on"])));
        assert!(!is_requested(&args(&["--headless"])));
        assert!(!is_requested(&args(&[])));
    }

    #[test]
    fn apply_changes_only_what_was_asked() {
        let mut config = Config::default();
        config.app.start_tunnel_on_launch = true;
        StartupChange {
            autostart: Some(true),
            start_tunnel: None,
        }
        .apply(&mut config);
        assert!(config.app.autostart);
        assert!(config.app.start_tunnel_on_launch);
    }

    #[test]
    fn tunnel_starts_only_when_wanted_and_a_domain_is_set() {
        let mut config = Config::default();
        assert!(!should_start_tunnel(&config));
        config.app.start_tunnel_on_launch = true;
        assert!(!should_start_tunnel(&config), "no domain yet");
        config.tunnel.domain = "  ".into();
        assert!(!should_start_tunnel(&config), "blank domain");
        config.tunnel.domain = "mcp.example.dev".into();
        assert!(should_start_tunnel(&config));
        config.app.start_tunnel_on_launch = false;
        assert!(!should_start_tunnel(&config));
    }
}
