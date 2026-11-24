//! cloudflared specifics (named tunnels with a fixed hostname).
//!
//! Facts verified against cloudflared 2026.8.2:
//! * `TUNNEL_TOKEN` is honoured, so the token stays off the command line.
//! * A malformed token prints `Provided Tunnel token is not valid.` and exits.
//! * `--metrics 127.0.0.1:<port>` serves `/ready`: HTTP 503 until at least one connection to
//!   Cloudflare is registered, then 200 with `readyConnections` > 0.
//! * The hostname to local-service mapping lives in the Cloudflare dashboard (remote managed
//!   tunnel); the service must point at `http://127.0.0.1:<mcp_port>`.

use crate::plan::Issue;

/// Arguments for `cloudflared`; the token is passed as `TUNNEL_TOKEN`.
pub(crate) fn args(metrics_port: u16) -> Vec<String> {
    vec![
        "tunnel".into(),
        "--no-autoupdate".into(),
        "--metrics".into(),
        format!("127.0.0.1:{metrics_port}"),
        "--loglevel".into(),
        "info".into(),
        "run".into(),
    ]
}

/// Turn a log line into a user facing issue when it shows the token is rejected.
///
/// Other `ERR` lines are common during normal operation (reconnects, datagram handlers),
/// so only credential problems are reported; they cannot be fixed by retrying.
pub(crate) fn classify(line: &str) -> Option<Issue> {
    let lower = line.to_ascii_lowercase();
    let rejected = lower.contains("provided tunnel token is not valid")
        || lower.contains("invalid tunnel secret")
        || lower.contains("unauthorized");
    rejected.then(|| {
        Issue::fatal(
            "Token cloudflared ditolak. Salin ulang token tunnel dari dashboard Cloudflare Zero Trust.",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_run_a_token_tunnel_without_the_token() {
        let a = args(20241);
        assert_eq!(a.last().map(String::as_str), Some("run"));
        assert!(a.contains(&"127.0.0.1:20241".to_string()));
        assert!(a.contains(&"--no-autoupdate".to_string()));
        assert!(a.iter().all(|x| !x.to_ascii_lowercase().contains("token")));
    }

    #[test]
    fn rejected_credentials_are_fatal() {
        for line in [
            "Provided Tunnel token is not valid.",
            "2026-11-24T04:12:23Z ERR Unauthorized: tunnel not found",
            "Invalid tunnel secret",
        ] {
            let issue = classify(line).unwrap();
            assert!(issue.fatal, "{line}");
            assert!(issue.message.contains("Token cloudflared"));
        }
    }

    #[test]
    fn ordinary_noise_is_not_an_issue() {
        assert!(
            classify("2026-11-24T04:12:23Z INF Starting metrics server on 127.0.0.1:41998/metrics")
                .is_none()
        );
        assert!(
            classify(
                r#"ERR failed to run the datagram handler error="context canceled" connIndex=0"#
            )
            .is_none()
        );
    }
}
