//! Turning configuration and secrets into a concrete launch plan.
//!
//! Everything here is synchronous and free of network access apart from the readiness
//! probes, which only ever talk to the tunnel's own loopback status endpoints.

use mcp_access_core::{SharedState, TunnelProvider};
use reqwest::Client;

use crate::install::Binary;
use crate::{cloudflared, ngrok};

/// A problem worth showing to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Issue {
    pub(crate) message: String,
    /// Retrying cannot help (wrong token, missing setting); wait for the user instead.
    pub(crate) fatal: bool,
}

impl Issue {
    pub(crate) fn fatal(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            fatal: true,
        }
    }

    pub(crate) fn transient(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            fatal: false,
        }
    }
}

/// Which provider's log format to understand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Ngrok,
    Cloudflared,
}

impl Kind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ngrok => "ngrok",
            Self::Cloudflared => "cloudflared",
        }
    }

    pub(crate) fn classify(self, line: &str) -> Option<Issue> {
        match self {
            Self::Ngrok => ngrok::classify(line),
            Self::Cloudflared => cloudflared::classify(line),
        }
    }
}

/// Where the executable comes from.
#[derive(Debug, Clone)]
pub(crate) enum Program {
    /// Find in the app folder or `PATH`, otherwise download and verify.
    Download(Binary),
    /// Use exactly this program (tests only).
    #[cfg(test)]
    Fixed(std::path::PathBuf),
}

/// How to tell that the tunnel is up.
#[derive(Debug, Clone)]
pub(crate) enum Probe {
    /// ngrok's local API lists a tunnel.
    NgrokApi { port: u16, domain: String },
    /// cloudflared's `/ready` answers 200.
    CloudflaredReady { port: u16, public_url: String },
    /// Always connected with this URL (tests only).
    #[cfg(test)]
    Url(String),
    /// Never connected (tests only).
    #[cfg(test)]
    Never,
}

impl Probe {
    /// The public URL when the tunnel is up right now.
    pub(crate) async fn check(&self, client: &Client) -> Option<String> {
        match self {
            Self::NgrokApi { port, domain } => {
                let body = client
                    .get(format!("http://127.0.0.1:{port}/api/tunnels"))
                    .send()
                    .await
                    .ok()?
                    .error_for_status()
                    .ok()?
                    .text()
                    .await
                    .ok()?;
                ngrok::parse_tunnels(&body, domain)
            }
            Self::CloudflaredReady { port, public_url } => {
                let reply = client
                    .get(format!("http://127.0.0.1:{port}/ready"))
                    .send()
                    .await
                    .ok()?;
                (reply.status().as_u16() == 200).then(|| public_url.clone())
            }
            #[cfg(test)]
            Self::Url(url) => Some(url.clone()),
            #[cfg(test)]
            Self::Never => None,
        }
    }
}

/// Everything needed to start and watch one tunnel process.
#[derive(Debug, Clone)]
pub(crate) struct Plan {
    pub(crate) kind: Kind,
    pub(crate) program: Program,
    pub(crate) args: Vec<String>,
    /// Extra environment variables (carry the tunnel secret).
    pub(crate) env: Vec<(String, String)>,
    pub(crate) probe: Probe,
    /// Values to scrub from any message shown to the user.
    pub(crate) secrets: Vec<String>,
}

/// A free loopback port. There is a small window before the child binds it; that is fine
/// because a collision only makes this attempt fail and the next one picks another port.
fn free_port() -> std::io::Result<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(listener.local_addr()?.port())
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

/// Build the plan from the current configuration and secrets.
pub(crate) fn build(state: &SharedState) -> Result<Plan, Issue> {
    let cfg = state.config();
    let secrets = state.secrets();
    let domain = cfg.tunnel.domain.trim().to_string();
    let port_err =
        |e: std::io::Error| Issue::transient(format!("Tidak ada port lokal yang bebas: {e}"));

    match cfg.tunnel.provider {
        TunnelProvider::Ngrok => {
            if domain.is_empty() {
                return Err(Issue::fatal(
                    "Isi domain statis ngrok dulu (contoh: nama-anda.ngrok-free.app).",
                ));
            }
            let Some(token) = non_empty(secrets.ngrok_authtoken.clone()) else {
                return Err(Issue::fatal("Isi authtoken ngrok dulu."));
            };
            let web_port = free_port().map_err(port_err)?;
            let config_path = state.paths.data_dir.join("ngrok.yml");
            std::fs::create_dir_all(&state.paths.data_dir)
                .and_then(|()| std::fs::write(&config_path, ngrok::config_text(web_port)))
                .map_err(|e| {
                    Issue::transient(format!("Tidak bisa menulis konfigurasi ngrok: {e}"))
                })?;
            Ok(Plan {
                kind: Kind::Ngrok,
                program: Program::Download(Binary::Ngrok),
                args: ngrok::args(cfg.server.mcp_port, &domain, &config_path),
                env: vec![("NGROK_AUTHTOKEN".into(), token.clone())],
                probe: Probe::NgrokApi {
                    port: web_port,
                    domain,
                },
                secrets: vec![token],
            })
        }
        TunnelProvider::Cloudflared => {
            if domain.is_empty() {
                return Err(Issue::fatal(
                    "Isi hostname tunnel Cloudflare dulu (contoh: mcp.domain-anda.com).",
                ));
            }
            let Some(token) = non_empty(secrets.cloudflared_token.clone()) else {
                return Err(Issue::fatal("Isi token tunnel Cloudflare dulu."));
            };
            let metrics_port = free_port().map_err(port_err)?;
            Ok(Plan {
                kind: Kind::Cloudflared,
                program: Program::Download(Binary::Cloudflared),
                args: cloudflared::args(metrics_port),
                env: vec![("TUNNEL_TOKEN".into(), token.clone())],
                probe: Probe::CloudflaredReady {
                    port: metrics_port,
                    public_url: format!("https://{domain}"),
                },
                secrets: vec![token],
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcp_access_core::AppPaths;

    fn state() -> (SharedState, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let st = SharedState::load(AppPaths::with_base(dir.path())).unwrap();
        (st, dir)
    }

    fn configure(st: &SharedState, provider: TunnelProvider, domain: &str) {
        let mut cfg = st.config();
        cfg.tunnel.provider = provider;
        cfg.tunnel.domain = domain.into();
        st.set_config(cfg).unwrap();
    }

    #[test]
    fn ngrok_needs_domain_then_token() {
        let (st, _d) = state();
        let err = build(&st).unwrap_err();
        assert!(err.fatal && err.message.contains("domain"));

        configure(&st, TunnelProvider::Ngrok, "demo.ngrok-free.app");
        let err = build(&st).unwrap_err();
        assert!(err.fatal && err.message.contains("authtoken"));

        st.update_secrets(|s| s.ngrok_authtoken = Some("   ".into()))
            .unwrap();
        assert!(build(&st).is_err(), "blank token must not count");
    }

    #[test]
    fn ngrok_plan_targets_the_mcp_port_and_hides_the_token() {
        let (st, _d) = state();
        configure(&st, TunnelProvider::Ngrok, "demo.ngrok-free.app");
        st.update_secrets(|s| s.ngrok_authtoken = Some("tok_secret_123".into()))
            .unwrap();
        let plan = build(&st).unwrap();

        let mcp_port = st.config().server.mcp_port;
        let ui_port = st.config().server.ui_port;
        assert_eq!(plan.kind, Kind::Ngrok);
        assert!(plan.args.contains(&format!("127.0.0.1:{mcp_port}")));
        assert!(!plan.args.iter().any(|a| a.contains(&ui_port.to_string())));
        assert!(plan.args.iter().all(|a| !a.contains("tok_secret_123")));
        assert_eq!(
            plan.env,
            vec![("NGROK_AUTHTOKEN".to_string(), "tok_secret_123".to_string())]
        );
        assert_eq!(plan.secrets, vec!["tok_secret_123".to_string()]);

        let yml = std::fs::read_to_string(st.paths.data_dir.join("ngrok.yml")).unwrap();
        let Probe::NgrokApi { port, .. } = plan.probe else {
            panic!("expected the ngrok API probe");
        };
        assert!(yml.contains(&format!("127.0.0.1:{port}")));
        assert!(
            !yml.contains("tok_secret_123"),
            "token must not be written to disk here"
        );
    }

    #[test]
    fn cloudflared_plan_uses_env_token_and_public_hostname() {
        let (st, _d) = state();
        configure(&st, TunnelProvider::Cloudflared, "mcp.example.com");
        assert!(build(&st).unwrap_err().message.contains("token"));

        st.update_secrets(|s| s.cloudflared_token = Some("cf_secret_456".into()))
            .unwrap();
        let plan = build(&st).unwrap();
        assert_eq!(plan.kind, Kind::Cloudflared);
        assert!(plan.args.iter().all(|a| !a.contains("cf_secret_456")));
        assert_eq!(plan.env[0].0, "TUNNEL_TOKEN");
        let Probe::CloudflaredReady { public_url, .. } = plan.probe else {
            panic!("expected the cloudflared readiness probe");
        };
        assert_eq!(public_url, "https://mcp.example.com");
    }
}
