//! Path sandbox: every file path and working directory a tool touches must resolve
//! inside one of the configured workspace roots.
//!
//! Defenses, in order:
//! 1. Lexical rejection of dangerous input (`..`, device names, verbatim/UNC prefixes,
//!    alternate data streams, wildcard characters, trailing dots/spaces).
//! 2. Canonicalization of the longest existing ancestor, which resolves symlinks and
//!    junctions, followed by a component-wise `starts_with` check against canonical roots.
//!
//! The lexical checks are platform independent on purpose, so behaviour is identical when
//! the code is ported. Known limitation: a check-then-use race (TOCTOU) remains possible if
//! another process swaps a directory for a symlink between resolution and use.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

/// Reasons a path is refused or a sandbox cannot be built.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SandboxError {
    /// No workspace root is configured yet.
    #[error("no workspace folder configured")]
    NoRoots,
    /// The path text itself is not acceptable.
    #[error("invalid path: {0}")]
    Invalid(String),
    /// The resolved path is outside every workspace root.
    #[error("path is outside the allowed workspace folders")]
    Outside,
    /// A configured root cannot be used.
    #[error("workspace folder is not usable: {0}")]
    BadRoot(String),
    /// A filesystem error while resolving.
    #[error("filesystem error: {0}")]
    Io(String),
}

/// A set of canonical workspace roots.
#[derive(Debug, Clone)]
pub struct Sandbox {
    roots: Vec<PathBuf>,
}

impl Sandbox {
    /// Build a sandbox from root folders. Each must exist and be a directory.
    pub fn new<I, S>(roots: I) -> Result<Self, SandboxError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<Path>,
    {
        let mut out = Vec::new();
        for root in roots {
            let root = root.as_ref();
            let canon = std::fs::canonicalize(root)
                .map_err(|e| SandboxError::BadRoot(format!("{}: {e}", root.display())))?;
            if !canon.is_dir() {
                return Err(SandboxError::BadRoot(format!(
                    "{} is not a folder",
                    root.display()
                )));
            }
            let canon = simplify(canon);
            if !out.contains(&canon) {
                out.push(canon);
            }
        }
        Ok(Self { roots: out })
    }

    /// The canonical roots.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// True when no root is configured.
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// The root used to resolve relative paths.
    pub fn primary_root(&self) -> Result<&Path, SandboxError> {
        self.roots
            .first()
            .map(PathBuf::as_path)
            .ok_or(SandboxError::NoRoots)
    }

    /// True when an already canonical path lies inside a root.
    pub fn contains(&self, canonical: &Path) -> bool {
        self.roots.iter().any(|r| canonical.starts_with(r))
    }

    /// Resolve user input to a canonical path inside a root. The target may not exist yet
    /// (for creating files); its nearest existing ancestor must be inside a root.
    pub fn resolve(&self, input: &str) -> Result<PathBuf, SandboxError> {
        let primary = self.primary_root()?;
        check_lexical(input)?;

        let raw = Path::new(input);
        let joined = match classify(raw)? {
            Kind::Absolute => raw.to_path_buf(),
            Kind::Relative => primary.join(raw),
        };

        let canonical = canonicalize_lenient(&joined)?;
        if self.contains(&canonical) {
            Ok(canonical)
        } else {
            Err(SandboxError::Outside)
        }
    }
}

enum Kind {
    Absolute,
    Relative,
}

fn classify(path: &Path) -> Result<Kind, SandboxError> {
    let mut comps = path.components();
    match comps.next() {
        Some(Component::Prefix(_)) => match comps.next() {
            Some(Component::RootDir) => Ok(Kind::Absolute),
            // "C:foo" is relative to the current directory of drive C: and is ambiguous.
            _ => Err(SandboxError::Invalid("drive-relative path".into())),
        },
        Some(Component::RootDir) => {
            if cfg!(windows) {
                // "\foo" depends on the current drive; refuse it.
                Err(SandboxError::Invalid("root-relative path".into()))
            } else {
                Ok(Kind::Absolute)
            }
        }
        _ => Ok(Kind::Relative),
    }
}

fn is_sep(c: char) -> bool {
    c == '/' || c == '\\'
}

/// Reject dangerous path text before touching the filesystem.
fn check_lexical(input: &str) -> Result<(), SandboxError> {
    let bad = |m: &str| Err(SandboxError::Invalid(m.to_string()));

    if input.trim().is_empty() {
        return bad("empty path");
    }
    if input.chars().any(|c| c.is_control()) {
        return bad("control character in path");
    }

    let chars: Vec<char> = input.chars().take(3).collect();
    if chars.len() >= 2 && is_sep(chars[0]) && is_sep(chars[1]) {
        // \\?\..., \\.\..., //?/..., and \\server\share style UNC paths.
        return bad("device, verbatim or network (UNC) paths are not allowed");
    }

    for (idx, comp) in input.split(is_sep).enumerate() {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            return bad("'..' is not allowed");
        }
        // A drive prefix such as "C:" is only valid as the very first component.
        let is_drive = idx == 0
            && comp.len() == 2
            && comp.as_bytes()[1] == b':'
            && comp.as_bytes()[0].is_ascii_alphabetic();
        if is_drive {
            continue;
        }
        if comp.contains(':') {
            return bad("':' in a name (drive-relative path or alternate data stream)");
        }
        if comp.contains(['<', '>', '"', '|', '?', '*']) {
            return bad("wildcard or reserved character in a name");
        }
        if comp.ends_with('.') || comp.ends_with(' ') {
            return bad("name ends with a dot or space");
        }
        if is_reserved_device_name(comp) {
            return bad("reserved Windows device name");
        }
    }
    Ok(())
}

/// Windows device names, with or without an extension (`NUL`, `nul.txt`, `COM1`).
fn is_reserved_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || ["COM", "LPT"].iter().any(|p| {
        stem.strip_prefix(p).is_some_and(|rest| {
            matches!(
                rest,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"
            )
        })
    })
}

/// Canonicalize the longest existing ancestor and append the missing tail.
/// A dangling symlink anywhere on the way is refused (writing through it would escape).
fn canonicalize_lenient(path: &Path) -> Result<PathBuf, SandboxError> {
    let mut tail: Vec<OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        match std::fs::symlink_metadata(&cur) {
            Ok(_) => {
                let canon = std::fs::canonicalize(&cur).map_err(|e| {
                    SandboxError::Invalid(format!("unresolvable path or dangling link: {e}"))
                })?;
                let mut out = simplify(canon);
                for part in tail.iter().rev() {
                    out.push(part);
                }
                return Ok(out);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let name = cur
                    .file_name()
                    .ok_or_else(|| SandboxError::Invalid("no existing parent folder".into()))?
                    .to_owned();
                tail.push(name);
                if !cur.pop() {
                    return Err(SandboxError::Invalid("no existing parent folder".into()));
                }
            }
            Err(e) => return Err(SandboxError::Io(e.to_string())),
        }
    }
}

/// Convert a verbatim path (`\\?\C:\x`) to its plain form (`C:\x`).
/// Plain paths work as a process working directory; verbatim ones do not for `cmd.exe`.
pub fn strip_verbatim(s: &str) -> String {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        let b = rest.as_bytes();
        if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
            return rest.to_string();
        }
    }
    s.to_string()
}

fn simplify(path: PathBuf) -> PathBuf {
    match path.to_str() {
        Some(s) => PathBuf::from(strip_verbatim(s)),
        None => path,
    }
}

#[cfg(test)]
mod tests;
