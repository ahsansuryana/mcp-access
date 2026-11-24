use super::*;

#[test]
fn clean_scrubs_secrets_and_bounds_length() {
    let secret = "s3cr3t-token-value".to_string();
    let out = clean(
        &format!("auth failed for {secret}"),
        std::slice::from_ref(&secret),
    );
    assert_eq!(out, "auth failed for ***");

    let long = "x".repeat(MAX_MESSAGE_CHARS * 2);
    assert_eq!(clean(&long, &[]).chars().count(), MAX_MESSAGE_CHARS);
}

#[test]
fn end_for_maps_every_command() {
    assert!(matches!(end_for(Some(Cmd::Stop)), End::Stop));
    assert!(matches!(end_for(Some(Cmd::Start)), End::Restart));
    assert!(matches!(end_for(Some(Cmd::Restart)), End::Restart));
    assert!(matches!(end_for(None), End::Gone));
    let (tx, _rx) = oneshot::channel();
    assert!(matches!(end_for(Some(Cmd::Shutdown(tx))), End::Shutdown(_)));
}

/// Tests that run real child processes. They use small `.cmd` scripts as stand-ins for ngrok
/// and cloudflared, so they only exist on Windows (the only platform the app ships on).
#[cfg(windows)]
mod processes {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use mcp_access_core::AppPaths;

    use super::*;
    use crate::plan::{Kind, Probe};

    /// Keeps a script alive (~30 s) so the supervisor has something to watch.
    const LONG_RUNNING: &str = "ping -n 30 127.0.0.1 >nul";
    const SECRET: &str = "s3cr3t-token-value";

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn timings() -> Timings {
        Timings {
            ready_timeout: Duration::from_secs(5),
            poll_fast: ms(20),
            poll_slow: ms(20),
            backoff_base: ms(20),
            backoff_max: ms(80),
            stable_after: Duration::from_secs(30),
            stop_grace: Duration::from_secs(3),
            max_failures: 3,
        }
    }

    fn state(dir: &Path) -> Arc<SharedState> {
        Arc::new(SharedState::load(AppPaths::with_base(dir)).expect("state"))
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("@echo off\r\n{body}\r\n")).expect("write script");
        path
    }

    fn planner(program: PathBuf, kind: Kind, probe: Probe, calls: Arc<AtomicU32>) -> Planner {
        Box::new(move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(Plan {
                kind,
                program: Program::Fixed(program.clone()),
                args: Vec::new(),
                env: Vec::new(),
                probe: probe.clone(),
                secrets: vec![SECRET.to_string()],
            })
        })
    }

    fn url_probe() -> Probe {
        Probe::Url("https://demo.example".to_string())
    }

    async fn wait_for(
        rx: &mut watch::Receiver<TunnelStatus>,
        what: &str,
        pred: impl Fn(&TunnelStatus) -> bool,
    ) -> TunnelStatus {
        let waited = tokio::time::timeout(Duration::from_secs(15), async {
            rx.wait_for(|s| pred(s))
                .await
                .map(|status| (*status).clone())
        })
        .await;
        match waited {
            Ok(Ok(status)) => status,
            Ok(Err(_)) => panic!("{what}: supervisor ended"),
            Err(_) => panic!("{what}: timed out, status is {:?}", *rx.borrow()),
        }
    }

    fn is_connected(s: &TunnelStatus) -> bool {
        matches!(s, TunnelStatus::Connected { .. })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connects_then_stop_kills_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("finished.txt");
        // Finishes (and writes the marker) after ~2 s unless it is killed first.
        let body = format!(
            "ping -n 3 127.0.0.1 >nul\r\necho done> \"{}\"",
            marker.display()
        );
        let program = script(dir.path(), "tunnel.cmd", &body);
        let calls = Arc::new(AtomicU32::new(0));
        let manager = TunnelManager::spawn_with(
            state(dir.path()),
            planner(program, Kind::Ngrok, url_probe(), calls.clone()),
            timings(),
        );
        let mut rx = manager.subscribe_status();
        assert_eq!(manager.status(), TunnelStatus::Stopped);

        manager.start();
        let status = wait_for(&mut rx, "connected", is_connected).await;
        assert_eq!(
            status,
            TunnelStatus::Connected {
                url: "https://demo.example".into()
            }
        );

        manager.stop();
        wait_for(&mut rx, "stopped", |s| *s == TunnelStatus::Stopped).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!marker.exists(), "child kept running after stop");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        manager.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn crash_is_retried_then_the_supervisor_gives_up() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "crash.cmd", "exit /b 3");
        let calls = Arc::new(AtomicU32::new(0));
        let manager = TunnelManager::spawn_with(
            state(dir.path()),
            planner(program, Kind::Ngrok, Probe::Never, calls.clone()),
            timings(),
        );
        let mut rx = manager.subscribe_status();

        manager.start();
        let status = wait_for(&mut rx, "give up", |s| {
            matches!(s, TunnelStatus::Error { message } if message.contains("Berhenti mencoba"))
        })
        .await;
        let TunnelStatus::Error { message } = status else {
            unreachable!()
        };
        assert!(message.contains("kode 3"), "message: {message}");
        assert!(message.contains("3 kegagalan"), "message: {message}");
        tokio::time::sleep(ms(300)).await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "must not retry after giving up"
        );

        // A manual start begins a fresh round of attempts.
        manager.start();
        let deadline = Instant::now() + Duration::from_secs(10);
        while calls.load(Ordering::SeqCst) < 6 {
            assert!(Instant::now() < deadline, "manual start did not retry");
            tokio::time::sleep(ms(20)).await;
        }
        manager.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fatal_log_line_stops_without_retry() {
        let dir = tempfile::tempdir().unwrap();
        let body = format!("echo Provided Tunnel token is not valid.\r\n{LONG_RUNNING}");
        let program = script(dir.path(), "fatal.cmd", &body);
        let calls = Arc::new(AtomicU32::new(0));
        let manager = TunnelManager::spawn_with(
            state(dir.path()),
            planner(program, Kind::Cloudflared, Probe::Never, calls.clone()),
            timings(),
        );
        let mut rx = manager.subscribe_status();

        manager.start();
        let status = wait_for(&mut rx, "fatal", |s| {
            matches!(s, TunnelStatus::Error { .. })
        })
        .await;
        let TunnelStatus::Error { message } = status else {
            unreachable!()
        };
        assert!(
            message.contains("Token cloudflared ditolak"),
            "message: {message}"
        );
        tokio::time::sleep(ms(400)).await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "fatal errors must not be retried"
        );
        assert!(matches!(manager.status(), TunnelStatus::Error { .. }));
        manager.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn planner_issue_is_shown_and_not_retried() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicU32::new(0));
        let counter = calls.clone();
        let planner: Planner = Box::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Err(Issue::fatal("Domain belum diisi."))
        });
        let manager = TunnelManager::spawn_with(state(dir.path()), planner, timings());
        let mut rx = manager.subscribe_status();

        manager.start();
        let status = wait_for(&mut rx, "planner issue", |s| {
            matches!(s, TunnelStatus::Error { .. })
        })
        .await;
        assert_eq!(
            status,
            TunnelStatus::Error {
                message: "Domain belum diisi.".into()
            }
        );
        tokio::time::sleep(ms(200)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        manager.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn secrets_never_reach_the_status() {
        let dir = tempfile::tempdir().unwrap();
        let body = format!("echo token={SECRET} was rejected\r\nexit /b 1");
        let program = script(dir.path(), "leaky.cmd", &body);
        let calls = Arc::new(AtomicU32::new(0));
        let manager = TunnelManager::spawn_with(
            state(dir.path()),
            planner(program, Kind::Ngrok, Probe::Never, calls),
            timings(),
        );
        let mut rx = manager.subscribe_status();

        manager.start();
        let mut seen = Vec::new();
        // Collect every distinct status until the supervisor gives up.
        loop {
            let status = wait_for(&mut rx, "collect statuses", |_| true).await;
            let done =
                matches!(&status, TunnelStatus::Error { message } if message.contains("Berhenti"));
            seen.push(status);
            if done {
                break;
            }
            if rx.changed().await.is_err() {
                break;
            }
        }
        for status in &seen {
            if let TunnelStatus::Error { message } = status {
                assert!(!message.contains(SECRET), "secret leaked: {message}");
            }
        }
        manager.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn restart_starts_a_new_session() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "tunnel.cmd", LONG_RUNNING);
        let calls = Arc::new(AtomicU32::new(0));
        let manager = TunnelManager::spawn_with(
            state(dir.path()),
            planner(program, Kind::Ngrok, url_probe(), calls.clone()),
            timings(),
        );
        let mut rx = manager.subscribe_status();

        manager.start();
        wait_for(&mut rx, "first connect", is_connected).await;
        manager.restart();

        let deadline = Instant::now() + Duration::from_secs(10);
        while calls.load(Ordering::SeqCst) < 2 {
            assert!(
                Instant::now() < deadline,
                "restart did not start a new session"
            );
            tokio::time::sleep(ms(20)).await;
        }
        wait_for(&mut rx, "second connect", is_connected).await;
        manager.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn shutdown_ends_the_supervisor_and_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("finished.txt");
        let body = format!(
            "ping -n 3 127.0.0.1 >nul\r\necho done> \"{}\"",
            marker.display()
        );
        let program = script(dir.path(), "tunnel.cmd", &body);
        let calls = Arc::new(AtomicU32::new(0));
        let manager = TunnelManager::spawn_with(
            state(dir.path()),
            planner(program, Kind::Ngrok, url_probe(), calls),
            timings(),
        );
        let mut rx = manager.subscribe_status();

        manager.start();
        wait_for(&mut rx, "connected", is_connected).await;

        let began = Instant::now();
        manager.shutdown().await;
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "shutdown took too long"
        );
        assert_eq!(manager.status(), TunnelStatus::Stopped);

        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!marker.exists(), "child kept running after shutdown");

        // Commands after shutdown are dropped quietly instead of panicking.
        manager.start();
        manager.stop();
    }
}
