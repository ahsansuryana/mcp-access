//! Pure decisions behind the tray: what to show and when to notify. No GUI calls live here, so
//! everything is unit-tested without a desktop session.

use mcp_access_core::TunnelStatus;

/// Longest text placed in a toast or tooltip, in characters.
const MAX_TOAST_CHARS: usize = 120;

/// Which colour the tray icon takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    /// Tunnel is up (green).
    Connected,
    /// Tunnel is off (gray).
    Stopped,
    /// Starting or reconnecting (amber).
    Starting,
    /// Failed (red).
    Error,
}

/// What the tray currently reflects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// Tunnel status.
    pub status: TunnelStatus,
    /// Approval requests waiting for an answer.
    pub pending: usize,
    /// `app.autostart` from the config.
    pub autostart: bool,
    /// Whether a tunnel domain is set, so an MCP URL exists to copy.
    pub has_url: bool,
}

/// A notification to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastMsg {
    /// Bold first line.
    pub title: String,
    /// Body text.
    pub body: String,
}

fn short(text: &str) -> String {
    let mut out: String = text.chars().take(MAX_TOAST_CHARS).collect();
    if text.chars().count() > MAX_TOAST_CHARS {
        out.push('…');
    }
    out
}

/// Icon colour for a status.
pub fn icon_kind(status: &TunnelStatus) -> IconKind {
    match status {
        TunnelStatus::Connected { .. } => IconKind::Connected,
        TunnelStatus::Stopped => IconKind::Stopped,
        TunnelStatus::Starting => IconKind::Starting,
        TunnelStatus::Error { .. } => IconKind::Error,
    }
}

/// First, non-clickable menu line.
pub fn status_label(status: &TunnelStatus) -> String {
    match status {
        TunnelStatus::Connected { .. } => "Status: Terhubung".into(),
        TunnelStatus::Stopped => "Status: Berhenti".into(),
        TunnelStatus::Starting => "Status: Menghubungkan…".into(),
        TunnelStatus::Error { message } => format!("Status: Gagal ({})", short(message)),
    }
}

/// Second, non-clickable menu line.
pub fn pending_label(pending: usize) -> String {
    match pending {
        0 => "Tidak ada persetujuan menunggu".into(),
        n => format!("{n} persetujuan menunggu"),
    }
}

/// Text of the Start/Stop item.
pub fn toggle_label(status: &TunnelStatus) -> &'static str {
    match status {
        TunnelStatus::Stopped | TunnelStatus::Error { .. } => "Mulai Tunnel",
        TunnelStatus::Starting | TunnelStatus::Connected { .. } => "Hentikan Tunnel",
    }
}

/// Whether the Start/Stop item should start the tunnel (otherwise it stops it).
pub fn toggle_starts(status: &TunnelStatus) -> bool {
    matches!(status, TunnelStatus::Stopped | TunnelStatus::Error { .. })
}

/// Hover text of the tray icon.
pub fn tooltip(view: &View) -> String {
    let base = match &view.status {
        TunnelStatus::Connected { .. } => "mcp-access: terhubung",
        TunnelStatus::Stopped => "mcp-access: berhenti",
        TunnelStatus::Starting => "mcp-access: menghubungkan",
        TunnelStatus::Error { .. } => "mcp-access: gagal",
    };
    if view.pending > 0 {
        format!("{base} ({} menunggu persetujuan)", view.pending)
    } else {
        base.to_string()
    }
}

/// Toast for a tunnel change, or `None`. A user-initiated stop stays silent; losing a working
/// connection, or failing, does not.
pub fn tunnel_toast(prev: &TunnelStatus, next: &TunnelStatus) -> Option<ToastMsg> {
    match (prev, next) {
        (TunnelStatus::Connected { .. }, TunnelStatus::Starting) => Some(ToastMsg {
            title: "Tunnel terputus".into(),
            body: "Mencoba menyambung kembali otomatis.".into(),
        }),
        (TunnelStatus::Error { .. }, TunnelStatus::Error { .. }) => None,
        (_, TunnelStatus::Error { message }) => Some(ToastMsg {
            title: "Tunnel gagal".into(),
            body: short(message),
        }),
        _ => None,
    }
}

/// Toast when a new approval request arrives. `newest` describes the latest pending request.
pub fn approval_toast(prev: usize, next: usize, newest: Option<&str>) -> Option<ToastMsg> {
    if next <= prev {
        return None;
    }
    let body = match newest {
        Some(text) => short(text),
        None => "Buka dashboard untuk menjawab.".into(),
    };
    Some(ToastMsg {
        title: "Persetujuan diperlukan".into(),
        body,
    })
}

/// What to do to the Windows autostart entry so it matches the config.
/// `actual` is `None` when the entry could not be read; then nothing is changed.
pub fn autostart_action(wanted: bool, actual: Option<bool>) -> Option<bool> {
    match actual {
        Some(current) if current != wanted => Some(wanted),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> TunnelStatus {
        TunnelStatus::Connected {
            url: "https://x.example".into(),
        }
    }
    fn error(msg: &str) -> TunnelStatus {
        TunnelStatus::Error {
            message: msg.into(),
        }
    }

    #[test]
    fn icon_kind_follows_status() {
        assert_eq!(icon_kind(&connected()), IconKind::Connected);
        assert_eq!(icon_kind(&TunnelStatus::Stopped), IconKind::Stopped);
        assert_eq!(icon_kind(&TunnelStatus::Starting), IconKind::Starting);
        assert_eq!(icon_kind(&error("x")), IconKind::Error);
    }

    #[test]
    fn toggle_starts_only_when_not_running() {
        assert!(toggle_starts(&TunnelStatus::Stopped));
        assert!(toggle_starts(&error("x")));
        assert!(!toggle_starts(&TunnelStatus::Starting));
        assert!(!toggle_starts(&connected()));
        assert_eq!(toggle_label(&TunnelStatus::Stopped), "Mulai Tunnel");
        assert_eq!(toggle_label(&connected()), "Hentikan Tunnel");
    }

    #[test]
    fn labels_are_indonesian_and_bounded() {
        assert_eq!(status_label(&connected()), "Status: Terhubung");
        let long = "x".repeat(500);
        let label = status_label(&error(&long));
        assert!(label.chars().count() < 160, "{}", label.chars().count());
        assert_eq!(pending_label(0), "Tidak ada persetujuan menunggu");
        assert_eq!(pending_label(3), "3 persetujuan menunggu");
    }

    #[test]
    fn tooltip_mentions_pending() {
        let mut v = View {
            status: connected(),
            pending: 0,
            autostart: false,
            has_url: true,
        };
        assert_eq!(tooltip(&v), "mcp-access: terhubung");
        v.pending = 2;
        assert!(tooltip(&v).contains("2 menunggu persetujuan"));
    }

    #[test]
    fn disconnect_and_failure_notify_but_user_stop_does_not() {
        let t = tunnel_toast(&connected(), &TunnelStatus::Starting).unwrap();
        assert_eq!(t.title, "Tunnel terputus");
        assert!(tunnel_toast(&connected(), &TunnelStatus::Stopped).is_none());
        assert!(tunnel_toast(&TunnelStatus::Stopped, &TunnelStatus::Starting).is_none());
        assert!(tunnel_toast(&TunnelStatus::Starting, &connected()).is_none());
        let t = tunnel_toast(&TunnelStatus::Starting, &error("token ditolak")).unwrap();
        assert_eq!(t.title, "Tunnel gagal");
        assert_eq!(t.body, "token ditolak");
    }

    #[test]
    fn repeated_error_does_not_spam() {
        assert!(tunnel_toast(&error("a"), &error("b")).is_none());
    }

    #[test]
    fn approval_toast_only_when_count_grows() {
        assert!(approval_toast(0, 0, None).is_none());
        assert!(approval_toast(2, 1, Some("bash: dir")).is_none());
        let t = approval_toast(0, 1, Some("bash: dir")).unwrap();
        assert_eq!(t.title, "Persetujuan diperlukan");
        assert_eq!(t.body, "bash: dir");
        let t = approval_toast(1, 2, None).unwrap();
        assert_eq!(t.body, "Buka dashboard untuk menjawab.");
    }

    #[test]
    fn toast_text_is_cut() {
        let long = "é".repeat(400);
        let t = approval_toast(0, 1, Some(&long)).unwrap();
        assert_eq!(t.body.chars().count(), MAX_TOAST_CHARS + 1);
        assert!(t.body.ends_with('…'));
    }

    #[test]
    fn autostart_action_only_on_mismatch() {
        assert_eq!(autostart_action(true, Some(false)), Some(true));
        assert_eq!(autostart_action(false, Some(true)), Some(false));
        assert_eq!(autostart_action(true, Some(true)), None);
        assert_eq!(autostart_action(true, None), None);
    }
}
