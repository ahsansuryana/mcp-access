//! Embeds the application icon and version information into the Windows executable.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../assets/icon.ico");
    embed();
}

#[cfg(not(windows))]
fn embed() {}

#[cfg(windows)]
fn embed() {
    use std::{env, fs, path::PathBuf, process};

    fn fail(message: &str) -> ! {
        eprintln!("build.rs: {message}");
        process::exit(1);
    }

    let (Ok(manifest_dir), Ok(out_dir)) = (env::var("CARGO_MANIFEST_DIR"), env::var("OUT_DIR"))
    else {
        fail("CARGO_MANIFEST_DIR / OUT_DIR not set");
    };
    let part = |name: &str| env::var(name).unwrap_or_else(|_| "0".to_owned());
    let (major, minor, patch) = (
        part("CARGO_PKG_VERSION_MAJOR"),
        part("CARGO_PKG_VERSION_MINOR"),
        part("CARGO_PKG_VERSION_PATCH"),
    );
    let version = format!("{major}.{minor}.{patch}");

    let icon = PathBuf::from(&manifest_dir)
        .join("../assets/icon.ico")
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");

    let rc = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "MCP Access"
      VALUE "ProductName", "MCP Access"
      VALUE "InternalName", "mcp-access"
      VALUE "OriginalFilename", "mcp-access.exe"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    );
    let rc_path = PathBuf::from(out_dir).join("app.rc");
    if let Err(e) = fs::write(&rc_path, rc) {
        fail(&format!("cannot write {}: {e}", rc_path.display()));
    }
    if let Err(e) = embed_resource::compile(&rc_path, embed_resource::NONE).manifest_required() {
        fail(&format!("cannot embed the icon: {e}"));
    }
}
