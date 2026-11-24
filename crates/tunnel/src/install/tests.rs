use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const SHA_A: &str = "5089402d3a5cb601d75e98231c799c1b770b894a381190a5a1c2f4a57482c8a3";

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Serve `body` once over plain HTTP, optionally lying about the content length.
async fn serve(body: Vec<u8>, advertised: Option<usize>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut s, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            let len = advertised.unwrap_or(body.len());
            let head =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(&body).await;
            let _ = s.shutdown().await;
        }
    });
    format!("http://{addr}/bin")
}

fn client() -> Client {
    Client::builder().no_proxy().build().unwrap()
}

fn progress() -> watch::Sender<InstallProgress> {
    watch::channel(InstallProgress::Idle).0
}

#[test]
fn equinox_reply_is_parsed() {
    let body = format!(
        r#"{{"available":true,"download_url":"https://bin.equinox.io/a/x/ngrok-v3-3.39.13-windows-amd64","checksum":"{}"}}"#,
        SHA_A.to_uppercase()
    );
    let spec = parse_equinox(&body).unwrap();
    assert_eq!(spec.sha256, SHA_A);
    assert!(spec.size.is_none());
    assert!(spec.url.starts_with("https://bin.equinox.io/"));
}

#[test]
fn equinox_rejects_bad_replies() {
    let reply = |url: &str, sum: &str, avail: bool| {
        format!(r#"{{"available":{avail},"download_url":"{url}","checksum":"{sum}"}}"#)
    };
    let good_url = "https://bin.equinox.io/a/x/ngrok";
    assert!(parse_equinox(&reply(good_url, SHA_A, false)).is_err());
    assert!(parse_equinox(&reply("http://bin.equinox.io/a/x", SHA_A, true)).is_err());
    assert!(parse_equinox(&reply("https://evil.example/ngrok", SHA_A, true)).is_err());
    assert!(parse_equinox(&reply("https://bin.equinox.io.evil.example/x", SHA_A, true)).is_err());
    assert!(parse_equinox(&reply(good_url, "abc123", true)).is_err());
    assert!(parse_equinox("{}").is_err());
    assert!(parse_equinox("not json").is_err());
}

fn release(url: &str, digest: Option<&str>) -> String {
    let digest = digest.map_or("null".to_string(), |d| format!("\"{d}\""));
    format!(
        r#"{{"assets":[{{"name":"other.exe","size":1,"browser_download_url":"{url}","digest":null}},
        {{"name":"cloudflared-windows-amd64.exe","size":55470800,"browser_download_url":"{url}","digest":{digest}}}]}}"#
    )
}

#[test]
fn github_release_is_parsed() {
    let url = "https://github.com/cloudflare/cloudflared/releases/download/2026.11.2/cloudflared-windows-amd64.exe";
    let spec = parse_github(
        &release(url, Some(&format!("sha256:{SHA_A}"))),
        "cloudflared-windows-amd64.exe",
    )
    .unwrap();
    assert_eq!(spec.size, Some(55_470_800));
    assert_eq!(spec.sha256, SHA_A);
    assert_eq!(spec.url, url);
}

#[test]
fn github_rejects_bad_assets() {
    let good = "https://github.com/cloudflare/cloudflared/releases/download/1/x.exe";
    let name = "cloudflared-windows-amd64.exe";
    // No digest at all: cannot verify, so refuse.
    assert!(parse_github(&release(good, None), name).is_err());
    // Not a sha256 digest.
    assert!(parse_github(&release(good, Some("md5:abc")), name).is_err());
    assert!(parse_github(&release(good, Some("sha256:zz")), name).is_err());
    // URL outside the official release path.
    let evil = "https://evil.example/cloudflared.exe";
    assert!(parse_github(&release(evil, Some(&format!("sha256:{SHA_A}"))), name).is_err());
    // Missing asset.
    assert!(parse_github(&release(good, Some(&format!("sha256:{SHA_A}"))), "nope.exe").is_err());
}

#[tokio::test]
async fn good_download_is_installed() {
    let body = b"pretend this is an executable".repeat(1000);
    let url = serve(body.clone(), None).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("tool.exe");
    let spec = Spec {
        url,
        sha256: sha256_hex(&body),
        size: Some(body.len() as u64),
    };
    download_verified(&client(), &spec, &dest, Binary::Cloudflared, &progress())
        .await
        .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), body);
    assert!(!dest.with_extension("part").exists());
}

#[tokio::test]
async fn wrong_checksum_is_rejected_and_cleaned_up() {
    let body = b"tampered".to_vec();
    let url = serve(body.clone(), None).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("tool.exe");
    let spec = Spec {
        url,
        sha256: SHA_A.into(),
        size: Some(body.len() as u64),
    };
    let err = download_verified(&client(), &spec, &dest, Binary::Ngrok, &progress())
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::ChecksumMismatch), "{err:?}");
    assert!(!dest.exists());
    assert!(!dest.with_extension("part").exists());
}

#[tokio::test]
async fn wrong_size_is_rejected() {
    let body = b"0123456789".to_vec();
    let url = serve(body.clone(), None).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("tool.exe");
    let spec = Spec {
        url,
        sha256: sha256_hex(&body),
        size: Some(99),
    };
    let err = download_verified(&client(), &spec, &dest, Binary::Cloudflared, &progress())
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::SizeMismatch { .. }), "{err:?}");
    assert!(!dest.exists());
}

#[tokio::test]
async fn truncated_download_is_rejected() {
    // The server promises 100 bytes but closes after 10.
    let url = serve(b"0123456789".to_vec(), Some(100)).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("tool.exe");
    let spec = Spec {
        url,
        sha256: SHA_A.into(),
        size: None,
    };
    assert!(
        download_verified(&client(), &spec, &dest, Binary::Ngrok, &progress())
            .await
            .is_err()
    );
    assert!(!dest.exists());
    assert!(!dest.with_extension("part").exists());
}

#[tokio::test]
async fn oversized_announcement_is_refused_before_download() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("tool.exe");
    let spec = Spec {
        url: "http://127.0.0.1:1/never-contacted".into(),
        sha256: SHA_A.into(),
        size: Some(MAX_DOWNLOAD_BYTES + 1),
    };
    let err = download_verified(&client(), &spec, &dest, Binary::Cloudflared, &progress())
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::TooLarge), "{err:?}");
}

#[tokio::test]
async fn binary_in_app_folder_is_used_without_network() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join(Binary::Cloudflared.file_name());
    std::fs::write(&exe, b"x").unwrap();
    let found = ensure_binary(Binary::Cloudflared, dir.path(), &client(), &progress())
        .await
        .unwrap();
    assert_eq!(found, exe);
}

/// Needs internet. Equinox answers with gzip even when the client did not ask for it, so a
/// client without gzip support sees binary garbage ("expected value at line 1 column 1").
/// Run with `cargo test -p mcp-access-tunnel -- --ignored`.
#[tokio::test]
#[ignore = "talks to update.equinox.io"]
async fn live_equinox_reply_is_decoded() {
    let client = crate::manager::download_client();
    let spec = resolve_spec(&client, Binary::Ngrok).await.unwrap();
    assert!(spec.url.starts_with("https://bin.equinox.io/"));
    assert_eq!(spec.sha256.len(), 64);
}
