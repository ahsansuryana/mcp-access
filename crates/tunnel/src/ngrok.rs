//! ngrok specifics: command line, config file, error classification, status API.
//!
//! Facts verified against ngrok agent 3.39.13:
//! * `--domain` is deprecated; `--url=https://<domain>` is the current flag.
//! * `NGROK_AUTHTOKEN` is honoured, so the token never appears on the command line.
//! * `--config <file>` replaces the user's default config entirely, and `agent.web_addr`
//!   fixes the local status API address, so it cannot collide with another ngrok on 4040.
//! * Errors carry a stable `ERR_NGROK_<n>` code in the JSON log.

use std::path::Path;

use serde::Deserialize;

use crate::plan::Issue;

/// Contents of the app-owned ngrok config file.
pub(crate) fn config_text(web_port: u16) -> String {
    format!("version: \"3\"\nagent:\n  web_addr: 127.0.0.1:{web_port}\n  update_check: false\n")
}

/// Arguments for `ngrok`; the authtoken is passed through the environment instead.
pub(crate) fn args(mcp_port: u16, domain: &str, config: &Path) -> Vec<String> {
    vec![
        "http".into(),
        format!("127.0.0.1:{mcp_port}"),
        format!("--url=https://{domain}"),
        "--config".into(),
        config.display().to_string(),
        "--log=stdout".into(),
        "--log-format=json".into(),
    ]
}

/// First `ERR_NGROK_<digits>` code in a log line.
fn error_code(line: &str) -> Option<u32> {
    let start = line.find("ERR_NGROK_")? + "ERR_NGROK_".len();
    let digits: String = line[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Turn a log line into a user facing issue, if it reports an error code.
///
/// Fatal issues cannot be fixed by retrying (wrong token, account limit, domain in use);
/// everything else is treated as transient and retried with backoff.
pub(crate) fn classify(line: &str) -> Option<Issue> {
    let code = error_code(line)?;
    let issue = match code {
        105..=107 => Issue::fatal(format!(
            "Authtoken ngrok tidak valid. Salin ulang dari dashboard.ngrok.com/get-started/your-authtoken (ERR_NGROK_{code})."
        )),
        108 => Issue::fatal(
            "Akun ngrok hanya mengizinkan satu sesi agent sekaligus. Hentikan ngrok lain yang masih berjalan (ERR_NGROK_108).",
        ),
        121 => Issue::fatal(
            "Versi ngrok terlalu lama untuk akun ini. Hapus ngrok.exe lama agar versi terbaru diunduh (ERR_NGROK_121).",
        ),
        334 => Issue::fatal(
            "Domain ini sedang dipakai endpoint ngrok lain yang online. Hentikan yang lain atau pakai domain berbeda (ERR_NGROK_334).",
        ),
        _ => Issue::transient(format!(
            "ngrok melaporkan ERR_NGROK_{code}. Lihat ngrok.com/docs/errors/err_ngrok_{code}."
        )),
    };
    Some(issue)
}

#[derive(Deserialize)]
struct Tunnels {
    #[serde(default)]
    tunnels: Vec<TunnelInfo>,
}

#[derive(Deserialize)]
struct TunnelInfo {
    public_url: String,
}

/// Public https URL from ngrok's `/api/tunnels`, preferring the configured domain.
pub(crate) fn parse_tunnels(body: &str, domain: &str) -> Option<String> {
    let parsed: Tunnels = serde_json::from_str(body).ok()?;
    let https: Vec<&str> = parsed
        .tunnels
        .iter()
        .map(|t| t.public_url.as_str())
        .filter(|u| u.starts_with("https://"))
        .collect();
    let wanted = format!("https://{domain}");
    https
        .iter()
        .find(|u| u.trim_end_matches('/').eq_ignore_ascii_case(&wanted))
        .or_else(|| https.first())
        .map(|u| (*u).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_use_url_flag_and_never_carry_the_token() {
        let a = args(
            7778,
            "demo.ngrok-free.app",
            Path::new("C:\\data\\ngrok.yml"),
        );
        assert_eq!(a[0], "http");
        assert_eq!(a[1], "127.0.0.1:7778");
        assert!(a.contains(&"--url=https://demo.ngrok-free.app".to_string()));
        assert!(a.iter().all(|x| !x.contains("authtoken")));
        assert!(!a.iter().any(|x| x.starts_with("--domain")));
    }

    #[test]
    fn config_pins_the_status_api_address() {
        let t = config_text(41999);
        assert!(t.contains("version: \"3\""));
        assert!(t.contains("web_addr: 127.0.0.1:41999"));
    }

    #[test]
    fn real_auth_failure_line_is_fatal() {
        let line = r#"{"t":"2026-11-24T11:06:29+0700","lvl":"eror","msg":"session closing","obj":"tunnels.session","err":"authentication failed: The authtoken you specified does not look like a proper ngrok authtoken.\r\n\r\nERR_NGROK_105\r\n"}"#;
        let issue = classify(line).unwrap();
        assert!(issue.fatal);
        assert!(issue.message.contains("Authtoken"));
        assert!(issue.message.contains("ERR_NGROK_105"));
    }

    #[test]
    fn known_fatal_and_unknown_codes() {
        assert!(classify("... ERR_NGROK_108 ...").unwrap().fatal);
        assert!(classify("... ERR_NGROK_334 ...").unwrap().fatal);
        let other = classify("... ERR_NGROK_9999 ...").unwrap();
        assert!(!other.fatal);
        assert!(other.message.contains("9999"));
    }

    #[test]
    fn lines_without_a_code_are_ignored() {
        assert!(classify(r#"{"lvl":"info","msg":"starting web service"}"#).is_none());
        assert!(classify("ERR_NGROK_ without digits").is_none());
        assert!(classify("").is_none());
    }

    #[test]
    fn tunnels_api_prefers_the_configured_domain() {
        let body = r#"{"tunnels":[
            {"public_url":"http://other.ngrok.app"},
            {"public_url":"https://other.ngrok.app"},
            {"public_url":"https://demo.ngrok-free.app"}]}"#;
        assert_eq!(
            parse_tunnels(body, "demo.ngrok-free.app").unwrap(),
            "https://demo.ngrok-free.app"
        );
        assert_eq!(
            parse_tunnels(body, "missing.example").unwrap(),
            "https://other.ngrok.app"
        );
    }

    #[test]
    fn empty_or_broken_tunnels_reply_means_not_connected() {
        assert!(parse_tunnels(r#"{"tunnels":[]}"#, "d.example").is_none());
        assert!(parse_tunnels(r#"{"tunnels":[{"public_url":"http://x"}]}"#, "d.example").is_none());
        assert!(parse_tunnels("not json", "d.example").is_none());
    }
}
