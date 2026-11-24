//! Approval queue for `ask` mode.
//!
//! A tool call that needs approval registers itself here and waits. The UI (or tray) lists the
//! pending requests and answers them; if nobody answers before the timeout the call is denied.
//! If the HTTP client disconnects while waiting, the request is removed automatically.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{oneshot, watch};

/// How a waiting request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The user clicked Allow.
    Allowed,
    /// The user clicked Deny.
    Denied,
    /// No answer before the timeout.
    TimedOut,
}

/// A request waiting for an answer, as shown in the UI.
#[derive(Debug, Clone, Serialize)]
pub struct PendingApproval {
    /// Identifier used to answer the request.
    pub id: u64,
    /// Tool name.
    pub tool: String,
    /// Short human-readable description of what will happen.
    pub summary: String,
    /// UTC time the request was made.
    pub requested_at: String,
}

struct Entry {
    info: PendingApproval,
    tx: oneshot::Sender<bool>,
}

/// The queue of pending approvals.
pub struct Approvals {
    next: AtomicU64,
    pending: Mutex<HashMap<u64, Entry>>,
    count: watch::Sender<usize>,
}

impl Default for Approvals {
    fn default() -> Self {
        Self::new()
    }
}

/// Removes the entry when the waiting future ends or is dropped.
struct Guard<'a> {
    owner: &'a Approvals,
    id: u64,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let mut map = self.owner.lock();
        map.remove(&self.id);
        self.owner.count.send_replace(map.len());
    }
}

impl Approvals {
    /// Empty queue.
    pub fn new() -> Self {
        Self {
            next: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            count: watch::channel(0).0,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Entry>> {
        match self.pending.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// Number of pending requests, updated live (for the tray badge and notifications).
    pub fn subscribe(&self) -> watch::Receiver<usize> {
        self.count.subscribe()
    }

    /// Pending requests, oldest first.
    pub fn pending(&self) -> Vec<PendingApproval> {
        let mut v: Vec<PendingApproval> = self.lock().values().map(|e| e.info.clone()).collect();
        v.sort_by_key(|p| p.id);
        v
    }

    /// Answer a request. Returns false if it no longer exists (already answered or timed out).
    pub fn resolve(&self, id: u64, allow: bool) -> bool {
        let mut map = self.lock();
        let Some(entry) = map.remove(&id) else {
            return false;
        };
        self.count.send_replace(map.len());
        drop(map);
        entry.tx.send(allow).is_ok()
    }

    /// Register a request and wait for the answer.
    pub async fn request(&self, tool: &str, summary: &str, timeout: Duration) -> Verdict {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.lock();
            map.insert(
                id,
                Entry {
                    info: PendingApproval {
                        id,
                        tool: tool.to_string(),
                        summary: summary.to_string(),
                        requested_at: crate::now_rfc3339(),
                    },
                    tx,
                },
            );
            self.count.send_replace(map.len());
        }
        let _guard = Guard { owner: self, id };
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(true)) => Verdict::Allowed,
            Ok(Ok(false) | Err(_)) => Verdict::Denied,
            Err(_) => Verdict::TimedOut,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    async fn wait_for_pending(a: &Approvals, n: usize) {
        for _ in 0..200 {
            if a.pending().len() == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("expected {n} pending approvals");
    }

    #[tokio::test]
    async fn allow_and_deny_are_delivered() {
        let a = Arc::new(Approvals::new());
        for allow in [true, false] {
            let a2 = Arc::clone(&a);
            let t = tokio::spawn(
                async move { a2.request("bash", "dir", Duration::from_secs(5)).await },
            );
            wait_for_pending(&a, 1).await;
            let id = a.pending()[0].id;
            assert!(a.resolve(id, allow));
            let expected = if allow {
                Verdict::Allowed
            } else {
                Verdict::Denied
            };
            assert_eq!(t.await.unwrap(), expected);
            assert!(a.pending().is_empty());
        }
    }

    #[tokio::test]
    async fn unanswered_requests_time_out_and_disappear() {
        let a = Approvals::new();
        let v = a.request("bash", "dir", Duration::from_millis(50)).await;
        assert_eq!(v, Verdict::TimedOut);
        assert!(a.pending().is_empty());
    }

    #[tokio::test]
    async fn dropping_the_waiter_removes_the_request() {
        let a = Arc::new(Approvals::new());
        let a2 = Arc::clone(&a);
        let t =
            tokio::spawn(async move { a2.request("bash", "dir", Duration::from_secs(30)).await });
        wait_for_pending(&a, 1).await;
        t.abort();
        let _ = t.await;
        wait_for_pending(&a, 0).await;
    }

    #[tokio::test]
    async fn resolving_an_unknown_or_finished_id_returns_false() {
        let a = Approvals::new();
        assert!(!a.resolve(999, true));
    }

    #[tokio::test]
    async fn pending_count_is_published() {
        let a = Arc::new(Approvals::new());
        let rx = a.subscribe();
        let a2 = Arc::clone(&a);
        let t =
            tokio::spawn(async move { a2.request("bash", "dir", Duration::from_secs(5)).await });
        wait_for_pending(&a, 1).await;
        assert_eq!(*rx.borrow(), 1);
        let id = a.pending()[0].id;
        a.resolve(id, true);
        let _ = t.await;
        assert_eq!(*rx.borrow(), 0);
    }
}
