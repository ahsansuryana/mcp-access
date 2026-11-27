use super::*;

#[test]
fn defaults_are_valid_and_safe() {
    let c = Config::default();
    c.validate().unwrap();
    assert_eq!(c.security.mode, ApprovalMode::Ask);
    assert!(c.security.roots.is_empty());
    assert_eq!(c.tunnel.provider, TunnelProvider::Ngrok);
    assert_ne!(c.server.ui_port, c.server.mcp_port);
    assert!(!c.security.blocklist.is_empty());
}

#[test]
fn toml_roundtrip() {
    let mut c = Config::default();
    c.tunnel.domain = "my-app.ngrok-free.app".into();
    c.security.mode = ApprovalMode::Auto;
    let text = c.to_toml_string().unwrap();
    assert_eq!(Config::from_toml_str(&text).unwrap(), c);
}

#[test]
fn partial_file_uses_defaults() {
    let c = Config::from_toml_str("[server]\nui_port = 8000\n").unwrap();
    assert_eq!(c.server.ui_port, 8000);
    assert_eq!(c.server.mcp_port, ServerConfig::default().mcp_port);
    assert_eq!(c.security.mode, ApprovalMode::Ask);
}

#[test]
fn old_file_without_version_is_migrated() {
    let c = Config::from_toml_str("[app]\nautostart = true\n").unwrap();
    assert_eq!(c.schema_version, SCHEMA_VERSION);
    assert!(c.app.autostart);
}

#[test]
fn startup_options_default_to_off_and_round_trip() {
    let d = Config::default();
    assert!(!d.app.autostart && !d.app.start_tunnel_on_launch);
    let c = Config::from_toml_str(
        "[app]
start_tunnel_on_launch = true
",
    )
    .unwrap();
    assert!(c.app.start_tunnel_on_launch && !c.app.autostart);
    let again = Config::from_toml_str(&c.to_toml_string().unwrap()).unwrap();
    assert_eq!(again, c);
}

#[test]
fn newer_schema_is_refused() {
    let r = Config::from_toml_str("schema_version = 999\n");
    assert!(matches!(r, Err(ConfigError::TooNew(999))));
}

#[test]
fn invalid_values_are_rejected() {
    let bad = [
        "[server]\nui_port = 80\n",
        "[server]\nui_port = 9000\nmcp_port = 9000\n",
        "[tunnel]\ndomain = \"https://x.ngrok.app/path\"\n",
        "[security]\nroots = [\"relative/dir\"]\n",
        "[security]\nrate_limit_per_minute = 0\n",
        "[security]\nblocklist = [\"(unclosed\"]\n",
        "[tools]\nenabled = [\"rm_everything\"]\n",
        "[shell]\ntimeout_seconds = 0\n",
        "[limits]\noutput_chars = 5\n",
        "mode = ",
    ];
    for text in bad {
        assert!(Config::from_toml_str(text).is_err(), "should fail: {text}");
    }
}

#[test]
fn read_only_disables_write_tools() {
    let mut c = Config::default();
    assert!(c.tool_enabled("bash"));
    c.security.mode = ApprovalMode::ReadOnly;
    for t in WRITE_TOOLS {
        assert!(!c.tool_enabled(t), "{t} must be off in read_only");
    }
    assert!(c.tool_enabled("view"));
}

#[test]
fn per_tool_toggle_works() {
    let mut c = Config::default();
    c.tools.enabled.retain(|t| t != "search_files");
    assert!(!c.tool_enabled("search_files"));
}

#[test]
fn save_and_load_roundtrip_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("config.toml");
    assert_eq!(Config::load(&path).unwrap(), Config::default());
    let mut c = Config::default();
    c.app.autostart = true;
    c.save(&path).unwrap();
    assert_eq!(Config::load(&path).unwrap(), c);
    assert!(!path.with_extension("toml.tmp").exists());
}

#[test]
fn save_refuses_invalid_config() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Config::default();
    c.server.mcp_port = c.server.ui_port;
    assert!(c.save(&dir.path().join("config.toml")).is_err());
}
