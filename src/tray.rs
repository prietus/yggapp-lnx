//! Status notifier (tray) icon: the Linux counterpart of the macOS menu bar
//! panel. Same quick switches, a peer summary, and a way into the full window.

use ksni::blocking::{Handle, TrayMethods};

pub enum Command {
    Open,
    Quit,
    SetConnected(bool),
    SetAutoConnect(bool),
    CopyAddress,
    /// Index into sites::SITES.
    OpenSite(usize),
}

/// What the menu shows; pushed from the GTK thread when it changes.
#[derive(Clone, Default, PartialEq)]
pub struct Snapshot {
    /// The yggappd service answers.
    pub reachable: bool,
    pub connected: bool,
    /// Connected or about to be.
    pub switch_on: bool,
    pub busy: bool,
    pub label: String,
    pub auto_connect: bool,
    pub address: Option<String>,
    /// (host, up, latency ms): at most five.
    pub peers: Vec<(String, bool, u32)>,
    pub more_peers: usize,
    pub error: Option<String>,
}

pub struct Tray {
    tx: async_channel::Sender<Command>,
    pub snapshot: Snapshot,
    /// Extra icon theme directory, "" when the icons are installed.
    icon_theme_path: String,
}

const ICONS: [(&str, &str); 2] = [
    ("yggapp-connected-symbolic", include_str!("../data/icons/hicolor/symbolic/apps/yggapp-connected-symbolic.svg")),
    ("yggapp-disconnected-symbolic", include_str!("../data/icons/hicolor/symbolic/apps/yggapp-disconnected-symbolic.svg")),
];

/// The tray host looks the icons up by name, and not every host searches the
/// installed icon theme (or sees it before its cache is refreshed). Unpack the
/// built-in copies and point the host at them, so the icon always shows.
fn icon_theme_path() -> String {
    if let Ok(path) = std::env::var("YGGAPP_ICON_THEME_PATH") {
        return path;
    }
    let root = gtk::glib::user_cache_dir().join("yggapp").join("icons");
    let dir = root.join("hicolor").join("symbolic").join("apps");
    let written = std::fs::create_dir_all(&dir).is_ok()
        && ICONS.iter().all(|(name, svg)| std::fs::write(dir.join(format!("{name}.svg")), svg).is_ok());
    if written { root.to_string_lossy().into_owned() } else { String::new() }
}

impl Tray {
    fn send(&self, command: Command) {
        let _ = self.tx.try_send(command);
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        crate::APP_ID.into()
    }

    fn title(&self) -> String {
        "YggApp".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Communications
    }

    /// Filled nodes while connected.
    fn icon_name(&self) -> String {
        if self.snapshot.connected { "yggapp-connected-symbolic" } else { "yggapp-disconnected-symbolic" }.into()
    }

    fn icon_theme_path(&self) -> String {
        self.icon_theme_path.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "Yggdrasil".into(), description: self.snapshot.label.clone(), ..Default::default() }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Command::Open);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let s = &self.snapshot;
        let info = |label: String| -> ksni::MenuItem<Self> { StandardItem { label, enabled: false, ..Default::default() }.into() };

        let mut items = vec![
            info(format!("Yggdrasil: {}", s.label)),
            CheckmarkItem {
                label: "Connect".into(),
                checked: s.switch_on,
                enabled: s.reachable && !s.busy,
                activate: Box::new(|this: &mut Self| this.send(Command::SetConnected(!this.snapshot.switch_on))),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Connect automatically".into(),
                checked: s.auto_connect,
                enabled: s.reachable,
                activate: Box::new(|this: &mut Self| this.send(Command::SetAutoConnect(!this.snapshot.auto_connect))),
                ..Default::default()
            }
            .into(),
        ];

        if let Some(address) = &s.address {
            items.push(ksni::MenuItem::Separator);
            items.push(info(format!("Address: {address}")));
            items.push(
                StandardItem {
                    label: "Copy address".into(),
                    icon_name: "edit-copy-symbolic".into(),
                    activate: Box::new(|this: &mut Self| this.send(Command::CopyAddress)),
                    ..Default::default()
                }
                .into(),
            );
        }

        if !s.peers.is_empty() {
            items.push(ksni::MenuItem::Separator);
            items.push(info("Peers".into()));
            for (host, up, ms) in &s.peers {
                items.push(info(if *up { format!("●  {host}  ·  {ms} ms") } else { format!("○  {host}") }));
            }
            if s.more_peers > 0 {
                items.push(info(format!("+{} more", s.more_peers)));
            }
        }

        if s.connected {
            items.push(ksni::MenuItem::Separator);
            items.push(
                SubMenu {
                    label: "Sites".into(),
                    submenu: crate::sites::SITES
                        .iter()
                        .enumerate()
                        .map(|(index, site)| {
                            StandardItem {
                                label: site.title.into(),
                                activate: Box::new(move |this: &mut Self| this.send(Command::OpenSite(index))),
                                ..Default::default()
                            }
                            .into()
                        })
                        .collect(),
                    ..Default::default()
                }
                .into(),
            );
        }

        if let Some(error) = &s.error {
            items.push(ksni::MenuItem::Separator);
            items.push(info(format!("⚠ {error}")));
        }

        items.push(ksni::MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Open YggApp…".into(),
                activate: Box::new(|this: &mut Self| this.send(Command::Open)),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Quit YggApp".into(),
                icon_name: "application-exit-symbolic".into(),
                activate: Box::new(|this: &mut Self| this.send(Command::Quit)),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

/// Registers the icon. `None` when the desktop has no status notifier host
/// (e.g. plain GNOME without an extension); the app then behaves as a normal
/// window.
pub fn spawn(tx: async_channel::Sender<Command>) -> Option<Handle<Tray>> {
    match (Tray { tx, snapshot: Snapshot::default(), icon_theme_path: icon_theme_path() }).spawn() {
        Ok(handle) => Some(handle),
        Err(e) => {
            eprintln!("yggapp: no tray icon: {e}");
            None
        }
    }
}
