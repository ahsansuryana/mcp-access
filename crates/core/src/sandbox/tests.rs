use super::*;
use std::fs;

fn sandbox() -> (tempfile::TempDir, Sandbox) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("sub").join("a.txt"), "x").unwrap();
    let sb = Sandbox::new([dir.path()]).unwrap();
    (dir, sb)
}

#[test]
fn no_roots_is_an_error() {
    let sb = Sandbox::new(Vec::<PathBuf>::new()).unwrap();
    assert_eq!(sb.resolve("a.txt"), Err(SandboxError::NoRoots));
}

#[test]
fn bad_root_is_rejected() {
    assert!(matches!(
        Sandbox::new(["Z:/definitely/not/here/9f3a"]),
        Err(SandboxError::BadRoot(_))
    ));
}

#[test]
fn relative_and_absolute_inside_are_allowed() {
    let (dir, sb) = sandbox();
    let rel = sb.resolve("sub/a.txt").unwrap();
    assert!(sb.contains(&rel));
    let abs = sb
        .resolve(dir.path().join("sub").join("a.txt").to_str().unwrap())
        .unwrap();
    assert_eq!(rel, abs);
    assert!(sb.resolve("sub/new/deeper/file.txt").is_ok());
    assert!(sb.resolve(".").is_ok());
}

#[test]
fn traversal_is_rejected() {
    let (_d, sb) = sandbox();
    for p in [
        "..",
        "../x",
        "sub/../../x",
        "sub/..\\x",
        "..\\..\\Windows",
        "sub/../a.txt",
    ] {
        assert!(
            matches!(sb.resolve(p), Err(SandboxError::Invalid(_))),
            "{p} must be rejected"
        );
    }
}

#[test]
fn absolute_outside_is_rejected() {
    let (_d, sb) = sandbox();
    let other = tempfile::tempdir().unwrap();
    let p = other.path().join("f.txt");
    assert_eq!(sb.resolve(p.to_str().unwrap()), Err(SandboxError::Outside));
}

#[test]
fn windows_device_names_are_rejected() {
    let (_d, sb) = sandbox();
    for p in [
        "CON",
        "con",
        "NUL",
        "nul.txt",
        "COM1",
        "lpt9.log",
        "sub/AUX",
        "PRN.",
        "COM0",
        "CONIN$",
        "CONOUT$",
        "sub/Nul.tar.gz",
    ] {
        assert!(sb.resolve(p).is_err(), "{p} must be rejected");
    }
}

#[test]
fn verbatim_unc_and_special_prefixes_are_rejected() {
    let (_d, sb) = sandbox();
    for p in [
        r"\\?\C:\Windows",
        r"\\.\PhysicalDrive0",
        "//?/C:/x",
        "//./pipe/x",
        r"\\server\share\x",
        r"\\?\UNC\server\share",
    ] {
        assert!(
            matches!(sb.resolve(p), Err(SandboxError::Invalid(_))),
            "{p} must be rejected"
        );
    }
}

#[test]
fn odd_names_are_rejected() {
    let (_d, sb) = sandbox();
    for p in [
        "",
        "   ",
        "a.txt:stream",
        "C:foo",
        "a*.txt",
        "a?.txt",
        "dir/na<me",
        "trailing.",
        "trailing /x",
        "bad\0name",
        "bad\nname",
    ] {
        assert!(sb.resolve(p).is_err(), "{p:?} must be rejected");
    }
}

#[cfg(windows)]
#[test]
fn rooted_without_drive_is_rejected_on_windows() {
    let (_d, sb) = sandbox();
    assert!(sb.resolve(r"\Windows").is_err());
    assert!(sb.resolve("/Windows").is_err());
}

#[test]
fn strip_verbatim_cases() {
    assert_eq!(strip_verbatim(r"\\?\C:\a\b"), r"C:\a\b");
    assert_eq!(strip_verbatim(r"\\?\UNC\srv\share\x"), r"\\srv\share\x");
    assert_eq!(strip_verbatim(r"C:\plain"), r"C:\plain");
    assert_eq!(strip_verbatim(r"\\?\Volume{1}\x"), r"\\?\Volume{1}\x");
}

/// Try to create a directory symlink; return false if the OS refuses (no privilege).
fn try_dir_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        // Symlinks need a privilege on Windows; a junction does not and is resolved by
        // canonicalize in the same way, so it exercises the same escape path.
        std::os::windows::fs::symlink_dir(target, link).is_ok() || make_junction(target, link)
    }
}

#[test]
fn symlink_escape_is_rejected() {
    let (dir, sb) = sandbox();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), "s").unwrap();
    let link = dir.path().join("escape");
    if !try_dir_symlink(outside.path(), &link) {
        eprintln!("skipped: cannot create symlinks on this system");
        return;
    }
    assert_eq!(sb.resolve("escape/secret.txt"), Err(SandboxError::Outside));
    // Creating a new file through the link must be refused as well.
    assert_eq!(sb.resolve("escape/new.txt"), Err(SandboxError::Outside));
}

#[test]
fn symlink_inside_is_allowed() {
    let (dir, sb) = sandbox();
    let link = dir.path().join("alias");
    if !try_dir_symlink(&dir.path().join("sub"), &link) {
        eprintln!("skipped: cannot create symlinks on this system");
        return;
    }
    let p = sb.resolve("alias/a.txt").unwrap();
    assert!(sb.contains(&p));
}

#[test]
fn dangling_symlink_is_rejected() {
    let (dir, sb) = sandbox();
    let gone = tempfile::tempdir().unwrap();
    let target = gone.path().join("vanished");
    fs::create_dir(&target).unwrap();
    let link = dir.path().join("dangling");
    if !try_dir_symlink(&target, &link) {
        eprintln!("skipped: cannot create symlinks on this system");
        return;
    }
    fs::remove_dir(&target).unwrap();
    assert!(sb.resolve("dangling/x.txt").is_err());
}

#[cfg(windows)]
fn make_junction(target: &Path, link: &Path) -> bool {
    std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}
