//! The tunnel supervisor.
//!
//! One background task owns the tunnel child process. The rest of the app talks to it through
//! [`TunnelManager`]: commands go in over an `mpsc` channel (callable from the tray's
//! synchronous thread), status comes out over `watch` channels.
//!
//! Life cycle of a session: build a plan from the current config, find or download the binary,
//! spawn it in a Job Object, then watch it. A crash is retried with exponential backoff. Problems
//! that retrying cannot fix (wrong token, missing setting, domain in use) stop the tunnel and
//! wait for the user. After [`Timings::max_failures`] consecutive failures without ever staying
//! connected the supervisor also gives up instead of retrying forever.

use std::sync::Arc;
use std::time::Duration;

use mcp_access_core::{SharedState, TunnelStatus, redact};
use reqwest::Client;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, interval};

use crate::backoff::Backoff;
use crate::install::{self, InstallProgress};
use crate::plan::{self, Issue, Plan, Program};
use crate::process::Running;

/// Longest message put into a status, in characters.
const MAX_MESSAGE_CHARS: usize = 300;

/// Commands accepted by the supervisor.
enum Cmd {
    Start,
    Stop,
    Restart,
    Shutdown(oneshot::Sender<()>),
}

/// How a session ended.
enum End {
    /// The user stopped the tunnel.
    Stop,
    /// The user asked for a restart (also used when a start arrives while waiting to retry).
    Restart,
    /// The app is exiting; acknowledge when the child is gone.
    Shutdown(oneshot::Sender<()>),
    /// Every handle was dropped.
    Gone,
    /// Retrying cannot help; show the message and wait for the user.
    Fatal(String),
    /// The tunnel failed or crashed; retry with backoff.
    Failed {
        message: String,
        connected_for: Duration,
    },
}

/// Tunable delays; tests shrink them.
#[derive(Debug, Clone)]
pub(crate) struct Timings {
    /// How long a new process may take to become reachable.
    pub(crate) ready_timeout: Duration,
    /// Probe interval until connected.
    pub(crate) poll_fast: Duration,
    /// Probe interval once connected.
    pub(crate) poll_slow: Duration,
    pub(crate) backoff_base: Duration,
    pub(crate) backoff_max: Duration,
    /// A session that stayed connected this long counts as healthy and resets the backoff.
    pub(crate) stable_after: Duration,
    /// How long to wait for the process tree to die on stop.
    pub(crate) stop_grace: Duration,
    /// Consecutive failures before giving up.
    pub(crate) max_failures: u32,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            ready_timeout: Duration::from_secs(60),
            poll_fast: Duration::from_millis(500),
            poll_slow: Duration::from_secs(3),
            backoff_base: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            stable_after: Duration::from_secs(60),
            stop_grace: Duration::from_secs(5),
            max_failures: 6,
        }
    }
}

pub(crate) type Planner =
    Box<dyn Fn(&mcp_access_core::SharedState) -> Result<Plan, Issue> + Send + Sync>;

/// Handle to the tunnel supervisor. Cheap to share behind an `Arc`.
#[derive(Debug)]
pub struct TunnelManager {
    tx: mpsc::Sender<Cmd>,
    status: watch::Receiver<TunnelStatus>,
    progress: watch::Receiver<InstallProgress>,
    task: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl TunnelManager {
    /// Start the supervisor on the current tokio runtime. The tunnel stays stopped until
    /// [`TunnelManager::start`] is called.
    pub fn spawn(state: Arc<SharedState>) -> Self {
        Self::spawn_with(state, Box::new(plan::build), Timings::default())
    }

    pub(crate) fn spawn_with(state: Arc<SharedState>, planner: Planner, timings: Timings) -> Self {
        let (tx, rx) = mpsc::channel(16);
        let (status_tx, status) = watch::channel(TunnelStatus::Stopped);
        let (progress_tx, progress) = watch::channel(InstallProgress::Idle);
        let supervisor = Supervisor {
            state,
            cmd_rx: rx,
            status: status_tx,
            progress: progress_tx,
            local: local_client(),
            download: download_client(),
            planner,
            timings,
        };
        let task = tokio::spawn(supervisor.run());
        Self {
            tx,
            status,
            progress,
            task: std::sync::Mutex::new(Some(task)),
        }
    }

    /// Start the tunnel (no effect when it is already running).
    pub fn start(&self) {
        self.send(Cmd::Start);
    }

    /// Stop the tunnel and the process tree behind it.
    pub fn stop(&self) {
        self.send(Cmd::Stop);
    }

    /// Stop and start again with the current configuration.
    pub fn restart(&self) {
        self.send(Cmd::Restart);
    }

    /// Current status.
    pub fn status(&self) -> TunnelStatus {
        self.status.borrow().clone()
    }

    /// A receiver that wakes on every status change (for the tray and the UI).
    pub fn subscribe_status(&self) -> watch::Receiver<TunnelStatus> {
        self.status.clone()
    }

    /// A receiver for download progress of the tunnel binary.
    pub fn install_progress(&self) -> watch::Receiver<InstallProgress> {
        self.progress.clone()
    }

    /// Stop the tunnel, wait until the child process tree is gone, and end the supervisor.
    pub async fn shutdown(&self) {
        let (ack_tx, ack_rx) = oneshot::channel();
        if self.tx.send(Cmd::Shutdown(ack_tx)).await.is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(15), ack_rx).await;
        }
        let task = self.task.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(task) = task {
            let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
        }
    }

    fn send(&self, cmd: Cmd) {
        if self.tx.try_send(cmd).is_err() {
            tracing::warn!("tunnel command dropped: supervisor is busy or gone");
        }
    }
}

/// Client for the tunnel's own loopback status endpoints. It must never go through a proxy.
fn local_client() -> Client {
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap_or_else(|_| Client::new())
}

/// Client for vendor downloads: https-only redirects, bounded stalls.
pub(crate) fn download_client() -> Client {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else if attempt.url().scheme() != "https" {
            attempt.error("redirect to a non-https URL")
        } else {
            attempt.follow()
        }
    });
    Client::builder()
        .user_agent(concat!("mcp-access/", env!("CARGO_PKG_VERSION")))
        .redirect(policy)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| Client::new())
}

fn end_for(cmd: Option<Cmd>) -> End {
    match cmd {
        Some(Cmd::Stop) => End::Stop,
        Some(Cmd::Start | Cmd::Restart) => End::Restart,
        Some(Cmd::Shutdown(ack)) => End::Shutdown(ack),
        None => End::Gone,
    }
}

/// Scrub secrets and bound the length of a message before it reaches the UI or the log.
fn clean(message: &str, secrets: &[String]) -> String {
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    redact(message, &refs)
        .chars()
        .take(MAX_MESSAGE_CHARS)
        .collect()
}

struct Supervisor {
    state: Arc<SharedState>,
    cmd_rx: mpsc::Receiver<Cmd>,
    status: watch::Sender<TunnelStatus>,
    progress: watch::Sender<InstallProgress>,
    local: Client,
    download: Client,
    planner: Planner,
    timings: Timings,
}

impl Supervisor {
    fn set(&self, status: TunnelStatus) {
        self.status.send_replace(status);
    }

    async fn run(mut self) {
        let mut backoff = Backoff::new(self.timings.backoff_base, self.timings.backoff_max);
        let mut failures: u32 = 0;
        let mut wanted = false;

        loop {
            if !wanted {
                match self.cmd_rx.recv().await {
                    Some(Cmd::Start | Cmd::Restart) => {
                        wanted = true;
                        failures = 0;
                        backoff.reset();
                    }
                    Some(Cmd::Stop) => self.set(TunnelStatus::Stopped),
                    Some(Cmd::Shutdown(ack)) => {
                        self.set(TunnelStatus::Stopped);
                        let _ = ack.send(());
                        return;
                    }
                    None => return,
                }
                continue;
            }

            let end = self.session().await;
            let end = match end {
                End::Failed {
                    message,
                    connected_for,
                } => {
                    if connected_for >= self.timings.stable_after {
                        failures = 0;
                        backoff.reset();
                    }
                    failures += 1;
                    if failures >= self.timings.max_failures {
                        wanted = false;
                        self.set(TunnelStatus::Error {
                            message: format!(
                                "{message} Berhenti mencoba setelah {failures} kegagalan."
                            ),
                        });
                        continue;
                    }
                    let delay = backoff.next_delay();
                    self.set(TunnelStatus::Error {
                        message: format!(
                            "{message} Mencoba lagi dalam {} detik.",
                            delay.as_secs().max(1)
                        ),
                    });
                    tokio::select! {
                        () = tokio::time::sleep(delay) => continue,
                        cmd = self.cmd_rx.recv() => end_for(cmd),
                    }
                }
                other => other,
            };

            match end {
                End::Stop => {
                    wanted = false;
                    self.set(TunnelStatus::Stopped);
                }
                End::Restart => {
                    failures = 0;
                    backoff.reset();
                }
                End::Fatal(message) => {
                    wanted = false;
                    self.set(TunnelStatus::Error { message });
                }
                End::Shutdown(ack) => {
                    self.set(TunnelStatus::Stopped);
                    let _ = ack.send(());
                    return;
                }
                End::Gone => {
                    self.set(TunnelStatus::Stopped);
                    return;
                }
                End::Failed { .. } => {}
            }
        }
    }

    /// Run one tunnel process from preparation to exit.
    async fn session(&mut self) -> End {
        let Self {
            state,
            cmd_rx,
            status,
            progress,
            local,
            download,
            planner,
            timings,
        } = self;

        status.send_replace(TunnelStatus::Starting);
        let plan = match planner(state.as_ref()) {
            Ok(plan) => plan,
            Err(issue) => return End::Fatal(issue.message),
        };
        let name = plan.kind.label();
        let scrub = |m: &str| clean(m, &plan.secrets);

        // Find or download the executable; a stop or shutdown can interrupt the download.
        let program = match &plan.program {
            #[cfg(test)]
            Program::Fixed(path) => path.clone(),
            Program::Download(binary) => {
                let bin_dir = state.paths.bin_dir();
                let fetch = install::ensure_binary(*binary, &bin_dir, download, progress);
                tokio::pin!(fetch);
                loop {
                    tokio::select! {
                        result = &mut fetch => match result {
                            Ok(path) => break path,
                            Err(e) => {
                                return End::Failed {
                                    message: scrub(&format!("Gagal menyiapkan {name}: {e}.")),
                                    connected_for: Duration::ZERO,
                                };
                            }
                        },
                        cmd = cmd_rx.recv() => match cmd {
                            // Already starting; nothing to do.
                            Some(Cmd::Start) => {}
                            other => return end_for(other),
                        },
                    }
                }
            }
        };

        let mut running = match Running::spawn(&program, &plan.args, &plan.env) {
            Ok(running) => running,
            Err(e) => {
                return End::Failed {
                    message: scrub(&format!("Tidak bisa menjalankan {name}: {e}.")),
                    connected_for: Duration::ZERO,
                };
            }
        };

        let started = Instant::now();
        let mut connected = false;
        let mut connected_since: Option<Instant> = None;
        let mut misses: u32 = 0;
        let mut last_issue: Option<String> = None;
        let mut ticker = interval(timings.poll_fast);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => match cmd {
                    Some(Cmd::Start) => {}
                    other => {
                        running.terminate(timings.stop_grace).await;
                        return end_for(other);
                    }
                },
                exit = running.child.wait() => {
                    let how = match exit {
                        Ok(code) => code.code().map_or_else(
                            || "dihentikan".to_string(),
                            |c| format!("kode {c}"),
                        ),
                        Err(e) => e.to_string(),
                    };
                    let message = last_issue
                        .clone()
                        .unwrap_or_else(|| format!("{name} berhenti tiba-tiba ({how})."));
                    return End::Failed {
                        message: scrub(&message),
                        connected_for: connected_since.map_or(Duration::ZERO, |t| t.elapsed()),
                    };
                }
                Some(line) = running.lines.recv() => {
                    tracing::debug!(target: "tunnel", "{name}: {}", scrub(&line));
                    if let Some(issue) = plan.kind.classify(&line) {
                        if issue.fatal {
                            running.terminate(timings.stop_grace).await;
                            return End::Fatal(scrub(&issue.message));
                        }
                        last_issue = Some(issue.message);
                    }
                }
                _ = ticker.tick() => {
                    match plan.probe.check(local).await {
                        Some(url) => {
                            misses = 0;
                            if !connected {
                                connected = true;
                                connected_since.get_or_insert_with(Instant::now);
                                status.send_replace(TunnelStatus::Connected { url });
                                ticker = interval(timings.poll_slow);
                                ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
                            }
                        }
                        None if connected => {
                            misses += 1;
                            // ngrok and cloudflared reconnect on their own; show it meanwhile.
                            if misses >= 3 {
                                connected = false;
                                status.send_replace(TunnelStatus::Starting);
                                ticker = interval(timings.poll_fast);
                                ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
                            }
                        }
                        None => {
                            if connected_since.is_none() && started.elapsed() > timings.ready_timeout {
                                running.terminate(timings.stop_grace).await;
                                let detail = last_issue
                                    .clone()
                                    .map_or_else(String::new, |m| format!(" {m}"));
                                return End::Failed {
                                    message: scrub(&format!(
                                        "{name} belum tersambung setelah {} detik.{detail}",
                                        timings.ready_timeout.as_secs()
                                    )),
                                    connected_for: Duration::ZERO,
                                };
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
