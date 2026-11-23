//! Editable regex blocklist for clearly destructive commands.
//!
//! This is an extra layer, not a guarantee: regexes are easy to evade (aliases, encoding,
//! indirection). Approval mode and the audit log are the real safeguards.

use regex::Regex;

/// Compiled blocklist.
#[derive(Debug, Clone)]
pub struct Blocklist {
    rules: Vec<(String, Regex)>,
}

/// Default patterns. All are case-insensitive.
pub fn default_patterns() -> Vec<String> {
    [
        // format C:
        r#"(?i)\bformat(\.com)?\s+[a-z]:"#,
        // rm with flags aimed at a filesystem root or home
        r#"(?i)\brm\s+(-\S+\s+)+['"]?(/|/\*|~|~/|[a-z]:[\\/]*\*?)['"]?(\s|$)"#,
        // Remove-Item -Recurse against a drive root (either argument order)
        r#"(?i)\bRemove-Item\b[^\n]*-Recurse[^\n]*\s['"]?[a-z]:[\\/]*\*?['"]?(\s|$)"#,
        r#"(?i)\bRemove-Item\b[^\n]*\s['"]?[a-z]:[\\/]*\*?['"]?\s[^\n]*-Recurse"#,
        // cmd: rd /s /q C:\  and  del /s /q C:\*
        r#"(?i)\b(rd|rmdir)\s+(/[a-z]\s+)+['"]?[a-z]:[\\/]*['"]?(\s|$)"#,
        r#"(?i)\bdel\s+(/[a-z]\s+)*['"]?[a-z]:[\\/]+\*"#,
        // disk and boot tooling
        r#"(?i)\bdiskpart\b"#,
        r#"(?i)\bformat-volume\b"#,
        r#"(?i)\bclear-disk\b"#,
        r#"(?i)\bbcdedit\b"#,
        r#"(?i)\bmkfs(\.\w+)?\b"#,
        r#"(?i)\bdd\b[^\n]*\bof=/dev/"#,
        // shadow copy deletion and secure wipe
        r#"(?i)\bvssadmin\b[^\n]*\bdelete\b"#,
        r#"(?i)\bcipher\b[^\n]*/w"#,
        // power state
        r#"(?i)\b(shutdown|Restart-Computer|Stop-Computer)\b"#,
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect()
}

impl Blocklist {
    /// Compile patterns; any invalid regex is an error.
    pub fn compile(patterns: &[String]) -> Result<Self, regex::Error> {
        let rules = patterns
            .iter()
            .map(|p| Regex::new(p).map(|r| (p.clone(), r)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { rules })
    }

    /// Return the matching pattern, if the command is forbidden.
    pub fn check(&self, command: &str) -> Option<&str> {
        self.rules
            .iter()
            .find(|(_, r)| r.is_match(command))
            .map(|(p, _)| p.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bl() -> Blocklist {
        Blocklist::compile(&default_patterns()).unwrap()
    }

    #[test]
    fn blocks_destructive_commands() {
        let b = bl();
        for c in [
            "format C:",
            "FORMAT d: /q",
            "rm -rf /",
            "rm -rf /*",
            "rm -fr ~",
            "sudo rm -rf --no-preserve-root /",
            r"Remove-Item -Recurse -Force C:\",
            r"Remove-Item C:\ -Recurse -Force",
            r#"Remove-Item -Path "D:\" -Recurse"#,
            r"rd /s /q C:\",
            r"del /f /s /q C:\*",
            "diskpart",
            "echo x | DiskPart /s script.txt",
            "Format-Volume -DriveLetter D",
            "bcdedit /set safeboot minimal",
            "mkfs.ext4 /dev/sda1",
            "dd if=/dev/zero of=/dev/sda",
            "vssadmin delete shadows /all",
            "shutdown /s /t 0",
            "Restart-Computer -Force",
        ] {
            assert!(b.check(c).is_some(), "should block: {c}");
        }
    }

    #[test]
    fn allows_normal_commands() {
        let b = bl();
        for c in [
            "dir",
            "cargo build --release",
            "git status",
            "rm -rf target",
            "rm -r ./build",
            r"Remove-Item -Recurse .\target",
            r"Remove-Item C:\Users\me\proj\tmp -Recurse",
            "python -m pytest",
            "echo formatted output",
            "Get-ChildItem C:\\",
            "rd /s /q build",
        ] {
            assert!(b.check(c).is_none(), "should allow: {c}");
        }
    }

    #[test]
    fn invalid_pattern_is_an_error() {
        assert!(Blocklist::compile(&["(".to_string()]).is_err());
    }

    #[test]
    fn empty_blocklist_allows_everything() {
        assert!(
            Blocklist::compile(&[])
                .unwrap()
                .check("format C:")
                .is_none()
        );
    }
}
