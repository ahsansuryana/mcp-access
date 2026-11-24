//! Authentication layer.
//!
//! MVP mechanism: a 256-bit secret that may arrive in the URL path (`/mcp/<secret>`), because
//! Claude.ai custom connectors accept only a URL, and/or as `Authorization: Bearer <secret>`.
//! The layer is a trait so OAuth 2.1 can replace it later without touching the transport.

use sha2::{Digest, Sha256};

/// Credentials extracted from one HTTP request.
#[derive(Debug, Clone, Copy, Default)]
pub struct Credentials<'a> {
    /// Secret from the URL path, if any.
    pub path_secret: Option<&'a str>,
    /// Token from an `Authorization: Bearer` header, if any.
    pub bearer: Option<&'a str>,
}

/// Decides whether a request is allowed to use the MCP endpoint.
pub trait Authenticator: Send + Sync {
    /// True when the credentials are valid.
    fn authenticate(&self, creds: &Credentials<'_>) -> bool;
}

/// Compare two byte strings without leaking where they differ or how long they are: both sides
/// are hashed to a fixed length and the digests are compared with no early exit.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let da = Sha256::digest(a);
    let db = Sha256::digest(b);
    let mut diff = 0u8;
    for (x, y) in da.as_slice().iter().zip(db.as_slice()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Shared-secret authenticator. The secret is fetched on every call so rotating it in the UI
/// takes effect immediately, without restarting the server.
pub struct SecretAuth {
    provider: Box<dyn Fn() -> String + Send + Sync>,
}

impl SecretAuth {
    /// Authenticate against the secret returned by `provider`.
    pub fn new(provider: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self {
            provider: Box::new(provider),
        }
    }
}

impl Authenticator for SecretAuth {
    fn authenticate(&self, creds: &Credentials<'_>) -> bool {
        let expected = (self.provider)();
        // An empty secret must never authenticate anyone.
        if expected.is_empty() {
            return false;
        }
        // Evaluate both candidates so the time does not depend on which one was supplied.
        let by_path = creds
            .path_secret
            .is_some_and(|s| constant_time_eq(s.as_bytes(), expected.as_bytes()));
        let by_bearer = creds
            .bearer
            .is_some_and(|s| constant_time_eq(s.as_bytes(), expected.as_bytes()));
        by_path | by_bearer
    }
}

/// Extract the token from an `Authorization` header value (`Bearer <token>`, case-insensitive
/// scheme).
pub fn bearer_token(header: &str) -> Option<&str> {
    let (scheme, rest) = header.trim().split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") {
        let token = rest.trim();
        (!token.is_empty()).then_some(token)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth(secret: &'static str) -> SecretAuth {
        SecretAuth::new(move || secret.to_string())
    }

    #[test]
    fn correct_path_secret_is_accepted() {
        let c = Credentials {
            path_secret: Some("s3cret"),
            bearer: None,
        };
        assert!(auth("s3cret").authenticate(&c));
    }

    #[test]
    fn correct_bearer_is_accepted() {
        let c = Credentials {
            path_secret: None,
            bearer: Some("s3cret"),
        };
        assert!(auth("s3cret").authenticate(&c));
    }

    #[test]
    fn wrong_or_missing_credentials_are_rejected() {
        let a = auth("s3cret");
        assert!(!a.authenticate(&Credentials::default()));
        for wrong in ["s3cret ", "S3CRET", "s3cre", "s3crets", "", "x"] {
            let c = Credentials {
                path_secret: Some(wrong),
                bearer: Some(wrong),
            };
            assert!(!a.authenticate(&c), "accepted {wrong:?}");
        }
    }

    #[test]
    fn wrong_token_differing_at_first_or_last_byte_is_rejected() {
        let secret = "a".repeat(64);
        let a = SecretAuth::new(move || secret.clone());
        let first = format!("b{}", "a".repeat(63));
        let last = format!("{}b", "a".repeat(63));
        for t in [first, last] {
            let c = Credentials {
                path_secret: Some(&t),
                bearer: None,
            };
            assert!(!a.authenticate(&c));
        }
    }

    #[test]
    fn empty_secret_never_authenticates() {
        let a = auth("");
        let c = Credentials {
            path_secret: Some(""),
            bearer: Some(""),
        };
        assert!(!a.authenticate(&c));
    }

    #[test]
    fn rotation_takes_effect_immediately() {
        use std::sync::{Arc, Mutex};
        let cur = Arc::new(Mutex::new("old".to_string()));
        let c2 = Arc::clone(&cur);
        let a = SecretAuth::new(move || c2.lock().map(|g| g.clone()).unwrap_or_default());
        let old = Credentials {
            path_secret: Some("old"),
            bearer: None,
        };
        assert!(a.authenticate(&old));
        if let Ok(mut g) = cur.lock() {
            *g = "new".into();
        }
        assert!(!a.authenticate(&old));
    }

    #[test]
    fn constant_time_eq_basics() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn parses_bearer_headers() {
        assert_eq!(bearer_token("Bearer abc"), Some("abc"));
        assert_eq!(bearer_token("bearer   abc "), Some("abc"));
        assert_eq!(bearer_token("Basic abc"), None);
        assert_eq!(bearer_token("Bearer "), None);
        assert_eq!(bearer_token("abc"), None);
    }
}
