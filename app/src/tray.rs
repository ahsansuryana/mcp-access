//! The system tray. The event loop runs on the main thread (a Windows requirement); the tokio
//! runtime lives on its own threads and talks to the loop through an `EventLoopProxy`.
//!
//! All decisions (labels, colours, when to notify) are in `tray_model`; this file only connects
//! them to the OS.

use std::sync::Arc;
use std::time::Duration;

use mcp_access_core::{SharedState, TunnelStatus};
use mcp_access_server::Approvals;
use mcp_access_tunnel::TunnelManager;
use tao::event::Event;
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::run_return::EventLoopExtRunReturn;
use tokio::runtime::Handle;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::tray_model::{self as model, IconKind, View};
use crate::{autostart, icons, platform};

/// How often the config is compared with the tray (the web UI can change it).
const CONFIG_POLL: Duration = Duration::from_secs(2);

/// Messages for the event loop.
#[derive(Debug)]
enum UserEvent {
    Menu(MenuEvent),
    Tray(TrayIconEvent),
    Status(TunnelStatus),
    Pending {
        count: usize,
        newest: Option<String>,
    },
    Config {
        autostart: bool,
        has_url: bool,
    },
    Quit,
}

/// What the tray needs from the backend.
pub struct Handles {
    pub state: Arc<SharedState>,
    pub tunnel: Arc<TunnelManager>,
    pub approvals: Arc<Approvals>,
}

struct Icons {
    list: Vec<((IconKind, bool), Icon)>,
}

impl Icons {
    fn build() -> Self {
        let mut list = Vec::new();
        for kind in [
            IconKind::Connected,
            IconKind::Stopped,
            IconKind::Starting,
            IconKind::Error,
        ] {
            for badge in [false, true] {
                match Icon::from_rgba(icons::render(kind, badge), icons::SIZE, icons::SIZE) {
                    Ok(icon) => list.push(((kind, badge), icon)),
                    Err(e) => tracing::error!("tray icon {kind:?} failed: {e}"),
                }
            }
        }
        Self { list }
    }

    fn get(&self, kind: IconKind, badge: bool) -> Option<Icon> {
        self.list
            .iter()
            .find(|(key, _)| *key == (kind, badge))
            .map(|(_, icon)| icon.clone())
    }
}

struct Items {
    status: MenuItem,
    pending: MenuItem,
    open: MenuItem,
    toggle: MenuItem,
    copy: MenuItem,
    autostart: CheckMenuItem,
    quit: MenuItem,
}

struct App {
    tray: TrayIcon,
    items: Items,
    icons: Icons,
    shown_icon: Option<(IconKind, bool)>,
    view: View,
    handles: Handles,
}

impl App {
    /// Push `self.view` to the tray icon and the menu.
    fn refresh(&mut self) {
        let v = &self.view;
        self.items.status.set_text(model::status_label(&v.status));
        self.items.pending.set_text(model::pending_label(v.pending));
        self.items.toggle.set_text(model::toggle_label(&v.status));
        self.items.copy.set_enabled(v.has_url);
        self.items.autostart.set_checked(v.autostart);
        if let Err(e) = self.tray.set_tooltip(Some(model::tooltip(v))) {
            tracing::warn!("tooltip: {e}");
        }
        let key = (model::icon_kind(&v.status), v.pending > 0);
        if self.shown_icon != Some(key) {
            if let Some(icon) = self.icons.get(key.0, key.1) {
                match self.tray.set_icon(Some(icon)) {
                    Ok(()) => self.shown_icon = Some(key),
                    Err(e) => tracing::warn!("tray icon: {e}"),
                }
            }
        }
    }

    fn dashboard_url(&self) -> String {
        format!(
            "http://127.0.0.1:{}/",
            self.handles.state.config().server.ui_port
        )
    }

    /// Returns true when the app should exit.
    fn handle(&mut self, event: UserEvent) -> bool {
        match event {
            UserEvent::Quit => return true,
            UserEvent::Tray(TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }) => platform::open_url(&self.dashboard_url()),
            UserEvent::Tray(_) => {}
            UserEvent::Menu(event) => return self.on_menu(&event.id),
            UserEvent::Status(next) => {
                if let Some(t) = model::tunnel_toast(&self.view.status, &next) {
                    platform::toast(&t.title, &t.body);
                }
                self.view.status = next;
                self.refresh();
            }
            UserEvent::Pending { count, newest } => {
                if let Some(t) = model::approval_toast(self.view.pending, count, newest.as_deref())
                {
                    platform::toast(&t.title, &t.body);
                }
                self.view.pending = count;
                self.refresh();
            }
            UserEvent::Config { autostart, has_url } => {
                if autostart != self.view.autostart {
                    apply_autostart(autostart);
                }
                self.view.autostart = autostart;
                self.view.has_url = has_url;
                self.refresh();
            }
        }
        false
    }

    fn on_menu(&mut self, id: &MenuId) -> bool {
        if *id == *self.items.quit.id() {
            return true;
        }
        if *id == *self.items.open.id() {
            platform::open_url(&self.dashboard_url());
        } else if *id == *self.items.toggle.id() {
            if model::toggle_starts(&self.view.status) {
                self.handles.tunnel.start();
            } else {
                self.handles.tunnel.stop();
            }
        } else if *id == *self.items.copy.id() {
            self.copy_url();
        } else if *id == *self.items.autostart.id() {
            self.toggle_autostart();
        }
        false
    }

    fn copy_url(&self) {
        let Some(url) = self.handles.state.public_mcp_url() else {
            platform::toast("Belum ada domain", "Isi domain tunnel di Dashboard dulu.");
            return;
        };
        match platform::copy_to_clipboard(&url) {
            Ok(()) => platform::toast("URL MCP disalin", "Tempel di Claude.ai sebagai konektor."),
            Err(e) => {
                tracing::warn!("clipboard: {e}");
                platform::toast("Gagal menyalin", "Clipboard sedang dipakai program lain.");
            }
        }
    }

    /// The check box has already flipped itself; make the config and the registry follow.
    fn toggle_autostart(&mut self) {
        let wanted = self.items.autostart.is_checked();
        let mut config = self.handles.state.config();
        config.app.autostart = wanted;
        if let Err(e) = self.handles.state.set_config(config) {
            tracing::warn!("autostart config: {e}");
            self.items.autostart.set_checked(self.view.autostart);
            return;
        }
        apply_autostart(wanted);
        self.view.autostart = wanted;
    }
}

/// Make the Windows entry match `wanted`; leave it alone when it already does.
fn apply_autostart(wanted: bool) {
    if let Some(target) = model::autostart_action(wanted, autostart::is_enabled()) {
        if let Err(e) = autostart::set(target) {
            tracing::warn!("autostart: {e}");
        }
    }
}

fn build_menu(view: &View) -> Result<(Menu, Items), String> {
    let items = Items {
        status: MenuItem::new(model::status_label(&view.status), false, None),
        pending: MenuItem::new(model::pending_label(view.pending), false, None),
        open: MenuItem::new("Buka Dashboard", true, None),
        toggle: MenuItem::new(model::toggle_label(&view.status), true, None),
        copy: MenuItem::new("Salin URL MCP", view.has_url, None),
        autostart: CheckMenuItem::new("Jalankan saat Windows menyala", true, view.autostart, None),
        quit: MenuItem::new("Keluar", true, None),
    };
    let menu = Menu::new();
    menu.append_items(&[
        &items.status,
        &items.pending,
        &PredefinedMenuItem::separator(),
        &items.open,
        &items.toggle,
        &items.copy,
        &items.autostart,
        &PredefinedMenuItem::separator(),
        &items.quit,
    ])
    .map_err(|e| format!("Menu tray gagal dibuat: {e}"))?;
    Ok((menu, items))
}

/// Forward backend changes to the event loop.
fn spawn_watchers(runtime: &Handle, handles: &Handles, proxy: &EventLoopProxy<UserEvent>) {
    let mut status = handles.tunnel.subscribe_status();
    let p = proxy.clone();
    runtime.spawn(async move {
        loop {
            let current = status.borrow_and_update().clone();
            if p.send_event(UserEvent::Status(current)).is_err() || status.changed().await.is_err()
            {
                break;
            }
        }
    });

    let approvals = Arc::clone(&handles.approvals);
    let mut count = approvals.subscribe();
    let p = proxy.clone();
    runtime.spawn(async move {
        while count.changed().await.is_ok() {
            let n = *count.borrow_and_update();
            let newest = approvals
                .pending()
                .last()
                .map(|a| format!("{}: {}", a.tool, a.summary));
            if p.send_event(UserEvent::Pending { count: n, newest })
                .is_err()
            {
                break;
            }
        }
    });

    let state = Arc::clone(&handles.state);
    let p = proxy.clone();
    runtime.spawn(async move {
        let mut last: Option<(bool, bool)> = None;
        let mut tick = tokio::time::interval(CONFIG_POLL);
        loop {
            tick.tick().await;
            let cfg = state.config();
            let now = (cfg.app.autostart, !cfg.tunnel.domain.trim().is_empty());
            if last != Some(now) {
                last = Some(now);
                let event = UserEvent::Config {
                    autostart: now.0,
                    has_url: now.1,
                };
                if p.send_event(event).is_err() {
                    break;
                }
            }
        }
    });

    let p = proxy.clone();
    runtime.spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = p.send_event(UserEvent::Quit);
        }
    });
}

/// Run the tray until the user chooses Keluar. Returns when the loop has ended; the caller then
/// shuts the backend down.
pub fn run(runtime: &Handle, handles: Handles) -> Result<(), String> {
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let p = proxy.clone();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = p.send_event(UserEvent::Menu(e));
    }));
    let p = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = p.send_event(UserEvent::Tray(e));
    }));

    let cfg = handles.state.config();
    let view = View {
        status: handles.tunnel.status(),
        pending: handles.approvals.pending().len(),
        autostart: cfg.app.autostart,
        has_url: !cfg.tunnel.domain.trim().is_empty(),
    };
    apply_autostart(view.autostart);

    let (menu, items) = build_menu(&view)?;
    let icons = Icons::build();
    let first = icons.get(model::icon_kind(&view.status), view.pending > 0);
    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(model::tooltip(&view));
    if let Some(icon) = first {
        builder = builder.with_icon(icon);
    }
    let tray = builder
        .build()
        .map_err(|e| format!("Ikon tray tidak bisa dibuat: {e}"))?;

    let mut app = App {
        tray,
        items,
        icons,
        shown_icon: None,
        view,
        handles,
    };
    app.refresh();
    spawn_watchers(runtime, &app.handles, &proxy);
    tracing::info!("tray ready");

    event_loop.run_return(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        if let Event::UserEvent(user_event) = event {
            if app.handle(user_event) {
                *flow = ControlFlow::Exit;
            }
        }
    });
    Ok(())
}
