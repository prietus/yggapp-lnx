//! YggApp for Linux: a tray icon with quick switches plus a full options
//! window, talking to the yggappd service that runs the Yggdrasil node.

mod directory;
mod dnsprobe;
mod ipc;
mod peers;
mod public_peers;
mod sites;
mod tray;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use ipc::{PeerStatus, Request, Status};

pub const APP_ID: &str = "com.prietus.yggapp";
const SERVICE: &str = "yggappd.service";

fn main() -> glib::ExitCode {
    // --background: start in the tray without opening the window (autostart).
    let background = std::env::args().any(|a| a == "--background");
    let app = adw::Application::builder().application_id(APP_ID).build();
    let ui: Rc<RefCell<Option<Rc<Ui>>>> = Rc::default();
    app.connect_activate(move |app| {
        let existing = ui.borrow().clone();
        match existing {
            // A second launch lands here: bring the window back.
            Some(ui) => ui.window.present(),
            None => {
                let created = Ui::new(app);
                if !(background && created.tray.borrow().is_some()) {
                    created.window.present();
                }
                *ui.borrow_mut() = Some(created);
            }
        }
    });
    app.run_with_args::<&str>(&[])
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Green,
    Orange,
    Gray,
}

fn set_tone(dot: &gtk::Label, tone: Tone) {
    for class in ["success", "warning", "dim-label"] {
        dot.remove_css_class(class);
    }
    dot.add_css_class(match tone {
        Tone::Green => "success",
        Tone::Orange => "warning",
        Tone::Gray => "dim-label",
    });
}

fn dot() -> gtk::Label {
    let label = gtk::Label::new(Some("●"));
    label.add_css_class("state-dot");
    label.set_valign(gtk::Align::Center);
    label
}

#[derive(Clone, PartialEq)]
enum DnsTest {
    None,
    Running,
    /// `system`: through the system resolver (proves split DNS);
    /// `direct`: raw query to the in-tunnel resolver.
    Done { system: Result<String, String>, direct: Option<dnsprobe::Outcome>, ms: u64 },
}

struct Model {
    /// `None`: the service doesn't answer.
    status: Option<Status>,
    service_error: Option<String>,
    /// A connect (true) or disconnect (false) is in flight.
    pending: Option<bool>,
    last_error: Option<String>,
    syncing: bool,
    sync_attempt: Option<Instant>,
    dns_test: DnsTest,
    /// Per site in sites::SITES: not checked yet, or the connect time (`None` = unreachable).
    site_checks: Vec<Option<Option<u32>>>,
    sites_checked: Option<Instant>,
    checking_sites: bool,
}

struct PeerRow {
    key: String,
    row: adw::ActionRow,
    dot: gtk::Label,
}

pub struct Ui {
    app: adw::Application,
    pub window: adw::ApplicationWindow,
    model: RefCell<Model>,
    /// Set while refresh() writes to switches, so their handlers stay quiet.
    updating: Cell<bool>,
    tray: RefCell<Option<ksni::blocking::Handle<tray::Tray>>>,
    tray_snapshot: RefCell<tray::Snapshot>,
    /// Called after every refresh (the public peers dialog listens).
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
    _hold: gio::ApplicationHoldGuard,

    service_banner: adw::Banner,
    error_banner: adw::Banner,
    connect_row: adw::SwitchRow,
    state_dot: gtk::Label,
    auto_row: adw::SwitchRow,
    address_row: adw::ActionRow,
    address_label: gtk::Label,
    subnet_row: adw::ActionRow,
    subnet_label: gtk::Label,
    peers_list: gtk::ListBox,
    peer_rows: RefCell<Vec<PeerRow>>,
    resolver_row: adw::ActionRow,
    resolver_label: gtk::Label,
    split_row: adw::ActionRow,
    names_label: gtk::Label,
    updated_label: gtk::Label,
    update_row: adw::ActionRow,
    update_spinner: gtk::Spinner,
    test_row: adw::ActionRow,
    test_spinner: gtk::Spinner,
    test_labels: [gtk::Label; 3],
    site_rows: Vec<(adw::ActionRow, gtk::Label)>,
    other_group: adw::PreferencesGroup,
    other_list: gtk::ListBox,
    other_rows: RefCell<Vec<PeerRow>>,
}

fn value_label() -> gtk::Label {
    let label = gtk::Label::new(None);
    label.add_css_class("mono-value");
    label.set_selectable(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_xalign(1.0);
    label.set_hexpand(true);
    label
}

fn boxed_list() -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");
    list
}

fn caption(classes: &[&str]) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.add_css_class("caption");
    for class in classes {
        label.add_css_class(class);
    }
    label.set_xalign(1.0);
    label.set_wrap(true);
    label.set_max_width_chars(34);
    label.set_visible(false);
    label
}

impl Ui {
    fn new(app: &adw::Application) -> Rc<Self> {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(include_str!("style.css"));
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        gtk::Window::set_default_icon_name(APP_ID);

        // ---- Tunnel
        let connect_row = adw::SwitchRow::builder().title("Yggdrasil").subtitle("…").build();
        let state_dot = dot();
        connect_row.add_prefix(&state_dot);
        let auto_row = adw::SwitchRow::builder().title("Connect automatically").build();

        let address_label = value_label();
        let address_row = adw::ActionRow::builder().title("Address").visible(false).build();
        address_row.add_suffix(&address_label);
        let copy = gtk::Button::from_icon_name("edit-copy-symbolic");
        copy.set_valign(gtk::Align::Center);
        copy.add_css_class("flat");
        copy.set_tooltip_text(Some("Copy address"));
        address_row.add_suffix(&copy);

        let subnet_label = value_label();
        let subnet_row = adw::ActionRow::builder().title("Subnet").visible(false).build();
        subnet_row.add_suffix(&subnet_label);

        let tunnel_group = adw::PreferencesGroup::new();
        tunnel_group.add(&connect_row);
        tunnel_group.add(&auto_row);
        tunnel_group.add(&address_row);
        tunnel_group.add(&subnet_row);

        // ---- Peers
        let peers_list = boxed_list();
        peers_list.set_visible(false);
        peers_list.set_margin_bottom(12);
        let entry_row = adw::EntryRow::builder().title("tls://host:port").show_apply_button(true).build();
        entry_row.set_input_purpose(gtk::InputPurpose::Url);
        let browse_row = adw::ActionRow::builder().title("Browse public peers").activatable(true).build();
        browse_row.add_prefix(&gtk::Image::from_icon_name("network-workgroup-symbolic"));
        browse_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let add_list = boxed_list();
        add_list.append(&entry_row);
        add_list.append(&browse_row);
        let peers_group = adw::PreferencesGroup::builder().title("Peers").build();
        peers_group.add(&peers_list);
        peers_group.add(&add_list);

        // ---- DNS
        let resolver_label = value_label();
        let resolver_row = adw::ActionRow::builder().title("Resolver").visible(false).build();
        resolver_row.add_suffix(&resolver_label);

        let split_row = adw::ActionRow::builder().title("Names aren't routed to the resolver").visible(false).build();
        split_row.set_subtitle_lines(3);
        let warn = gtk::Image::from_icon_name("dialog-warning-symbolic");
        warn.add_css_class("warning");
        split_row.add_prefix(&warn);

        let names_label = gtk::Label::new(Some("0"));
        names_label.set_xalign(1.0);
        let updated_label = caption(&["dim-label"]);
        let names_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        names_box.set_valign(gtk::Align::Center);
        names_box.append(&names_label);
        names_box.append(&updated_label);
        let names_row = adw::ActionRow::builder().title("Names").build();
        names_row.add_suffix(&names_box);

        let update_spinner = gtk::Spinner::new();
        let update_row = adw::ActionRow::builder().title("Update from directory").activatable(true).build();
        update_row.add_suffix(&update_spinner);

        let test_spinner = gtk::Spinner::new();
        let test_labels = [caption(&["mono-value"]), caption(&[]), caption(&["dim-label"])];
        let test_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        test_box.set_valign(gtk::Align::Center);
        test_box.set_margin_top(6);
        test_box.set_margin_bottom(6);
        for label in &test_labels {
            test_box.append(label);
        }
        let test_row = adw::ActionRow::builder().title(format!("Test {}", directory::TEST_NAME)).activatable(true).build();
        test_row.add_suffix(&test_spinner);
        test_row.add_suffix(&test_box);

        let zones = directory::ZONES.map(|z| format!(".{z}")).join(" ");
        let dns_group = adw::PreferencesGroup::builder()
            .title("DNS (.ygg)")
            .description(format!(
                "Names in the Yggdrasil Web directory are answered inside the app; other names go to the ALFIS \
                 resolvers inside Yggdrasil (dns.r3v.dev). Only {zones} lookups use this; everything else uses \
                 your normal DNS."
            ))
            .build();
        dns_group.add(&resolver_row);
        dns_group.add(&split_row);
        dns_group.add(&names_row);
        dns_group.add(&update_row);
        dns_group.add(&test_row);

        // ---- Sites to try the network with
        let sites_group = adw::PreferencesGroup::builder()
            .title("Sites")
            .description("A few Yggdrasil sites to check that the network is reachable. They open in your browser.")
            .build();
        let mut site_rows = Vec::new();
        for site in &sites::SITES {
            let row = adw::ActionRow::builder().title(site.title).subtitle(site.host()).activatable(true).build();
            row.set_subtitle_lines(1);
            let latency = gtk::Label::new(None);
            latency.add_css_class("numeric");
            latency.add_css_class("caption");
            row.add_suffix(&latency);
            row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
            sites_group.add(&row);
            site_rows.push((row, latency));
        }

        // ---- Inbound / unconfigured peers
        let other_list = boxed_list();
        let other_group = adw::PreferencesGroup::builder().title("Other connections").visible(false).build();
        other_group.add(&other_list);

        let page = adw::PreferencesPage::new();
        page.set_vexpand(true);
        page.add(&tunnel_group);
        page.add(&peers_group);
        page.add(&sites_group);
        page.add(&dns_group);
        page.add(&other_group);

        let service_banner = adw::Banner::new("The YggApp service isn't running.");
        service_banner.set_button_label(Some("Start Service"));
        let error_banner = adw::Banner::new("");
        error_banner.set_button_label(Some("Dismiss"));

        let retry = gtk::Button::from_icon_name("view-refresh-symbolic");
        retry.set_tooltip_text(Some("Retry peers now"));
        let header = adw::HeaderBar::new();
        header.pack_start(&retry);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&service_banner);
        content.append(&error_banner);
        content.append(&page);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&content));

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("YggApp")
            .icon_name(APP_ID)
            .default_width(520)
            .default_height(720)
            .width_request(360)
            .height_request(420)
            .content(&view)
            .build();

        let (tray_tx, tray_rx) = async_channel::unbounded();
        let ui = Rc::new(Ui {
            app: app.clone(),
            window,
            model: RefCell::new(Model {
                status: None,
                service_error: None,
                pending: None,
                last_error: None,
                syncing: false,
                sync_attempt: None,
                dns_test: DnsTest::None,
                site_checks: vec![None; sites::SITES.len()],
                sites_checked: None,
                checking_sites: false,
            }),
            updating: Cell::new(false),
            tray: RefCell::new(tray::spawn(tray_tx)),
            tray_snapshot: RefCell::default(),
            on_change: RefCell::new(None),
            _hold: app.hold(),
            service_banner,
            error_banner,
            connect_row,
            state_dot,
            auto_row,
            address_row,
            address_label,
            subnet_row,
            subnet_label,
            peers_list,
            peer_rows: RefCell::default(),
            resolver_row,
            resolver_label,
            split_row,
            names_label,
            updated_label,
            update_row,
            update_spinner,
            test_row,
            test_spinner,
            test_labels,
            site_rows,
            other_group,
            other_list,
            other_rows: RefCell::default(),
        });

        // ---- Signals. Closures hold weak references: the Ui owns the widgets.
        let weak = Rc::downgrade(&ui);
        macro_rules! with_ui {
            (|$ui:ident $(, $arg:ident)*| $body:expr) => {{
                let weak = weak.clone();
                move |$($arg),*| {
                    if let Some($ui) = weak.upgrade() {
                        $body
                    }
                }
            }};
        }

        ui.connect_row.connect_active_notify(with_ui!(|ui, row| {
            if !ui.updating.get() {
                ui.set_connected(row.is_active());
            }
        }));
        ui.auto_row.connect_active_notify(with_ui!(|ui, row| {
            if !ui.updating.get() {
                ui.request(Request::SetAutoConnect { value: row.is_active() });
            }
        }));
        copy.connect_clicked(with_ui!(|ui, _b| ui.copy_address()));
        retry.connect_clicked(with_ui!(|ui, _b| ui.request(Request::RetryPeers)));
        entry_row.connect_apply(with_ui!(|ui, row| {
            let uri = row.text().trim().to_string();
            row.set_text("");
            ui.add_peer(&uri);
        }));
        browse_row.connect_activated(with_ui!(|ui, _r| public_peers::present(&ui)));
        for (index, (row, _)) in ui.site_rows.iter().enumerate() {
            row.connect_activated(with_ui!(|ui, _r| ui.open_site(index)));
        }
        ui.update_row.connect_activated(with_ui!(|ui, _r| ui.sync_hosts()));
        ui.test_row.connect_activated(with_ui!(|ui, _r| ui.test_dns()));
        ui.error_banner.connect_button_clicked(with_ui!(|ui, _b| {
            ui.model.borrow_mut().last_error = None;
            ui.refresh();
        }));
        ui.service_banner.connect_button_clicked(with_ui!(|ui, _b| ui.start_service()));

        // The same things as application actions, so they can be scripted:
        // `gapplication action com.prietus.yggapp connect`.
        let actions: [(&str, fn(&Rc<Ui>)); 6] = [
            ("connect", |ui| ui.set_connected(true)),
            ("disconnect", |ui| ui.set_connected(false)),
            ("retry-peers", |ui| ui.request(Request::RetryPeers)),
            ("public-peers", |ui| {
                ui.window.present();
                public_peers::present(ui);
            }),
            ("update-names", |ui| ui.sync_hosts()),
            ("test-dns", |ui| ui.test_dns()),
        ];
        for (name, run) in actions {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(with_ui!(|ui, _a, _p| run(&ui)));
            app.add_action(&action);
        }

        // Closing the window keeps the app in the tray, when there is one.
        ui.window.connect_close_request({
            let weak = weak.clone();
            move |window| {
                let Some(ui) = weak.upgrade() else { return glib::Propagation::Proceed };
                if ui.tray.borrow().is_some() {
                    window.set_visible(false);
                } else {
                    ui.app.quit();
                }
                glib::Propagation::Stop
            }
        });

        glib::spawn_future_local({
            let weak = weak.clone();
            async move {
                while let Ok(command) = tray_rx.recv().await {
                    let Some(ui) = weak.upgrade() else { break };
                    match command {
                        tray::Command::Open => ui.window.present(),
                        tray::Command::Quit => ui.app.quit(),
                        tray::Command::SetConnected(on) => ui.set_connected(on),
                        tray::Command::SetAutoConnect(value) => ui.request(Request::SetAutoConnect { value }),
                        tray::Command::CopyAddress => ui.copy_address(),
                        tray::Command::OpenSite(index) => ui.open_site(index),
                    }
                }
            }
        });

        // Poll like the Apple apps do: status every two seconds.
        glib::timeout_add_seconds_local(2, {
            let weak = weak.clone();
            move || match weak.upgrade() {
                Some(ui) => {
                    ui.request(Request::Status);
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
        ui.refresh();
        ui.request(Request::Status);
        ui
    }

    // ---- Talking to the service

    /// Sends a request off the main thread and applies the status it returns.
    pub fn request(self: &Rc<Self>, request: Request) {
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let transition = matches!(request, Request::Connect | Request::Disconnect);
            let result = gio::spawn_blocking(move || ipc::call(&request)).await;
            let result = result.unwrap_or_else(|_| Err("request failed".into()));
            {
                let mut model = ui.model.borrow_mut();
                if transition {
                    model.pending = None;
                }
                match result {
                    Ok(mut status) => {
                        if let Some(error) = status.error.take() {
                            model.last_error = Some(error);
                        }
                        model.status = Some(status);
                        model.service_error = None;
                    }
                    Err(error) => {
                        model.status = None;
                        model.service_error = Some(error);
                    }
                }
            }
            ui.refresh();
            ui.sync_hosts_if_stale();
            ui.check_sites_if_due();
        });
    }

    fn set_connected(self: &Rc<Self>, on: bool) {
        {
            let mut model = self.model.borrow_mut();
            if model.pending.is_some() || model.status.as_ref().is_some_and(|s| s.connected() == on) {
                return;
            }
            model.pending = Some(on);
            model.last_error = None;
            if !on {
                model.dns_test = DnsTest::None;
            }
        }
        self.refresh();
        self.request(if on { Request::Connect } else { Request::Disconnect });
    }

    pub fn add_peer(self: &Rc<Self>, uri: &str) {
        if !uri.is_empty() {
            self.request(Request::AddPeer { uri: uri.to_string() });
        }
    }

    pub fn configured_peers(&self) -> Vec<String> {
        self.model.borrow().status.as_ref().map(|s| s.peers.clone()).unwrap_or_default()
    }

    pub fn set_on_change(&self, callback: Option<Rc<dyn Fn()>>) {
        *self.on_change.borrow_mut() = callback;
    }

    /// The service is the counterpart of the macOS system extension: it has
    /// to be installed and running. systemctl asks for the password itself.
    fn start_service(self: &Rc<Self>) {
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(|| {
                std::process::Command::new("systemctl").args(["enable", "--now", SERVICE]).output()
            })
            .await;
            let error = match result {
                Ok(Ok(out)) if out.status.success() => None,
                Ok(Ok(out)) => Some(String::from_utf8_lossy(&out.stderr).trim().to_string()),
                Ok(Err(e)) => Some(e.to_string()),
                Err(_) => Some("systemctl failed".into()),
            };
            if let Some(error) = error {
                ui.model.borrow_mut().last_error = Some(format!("Couldn't start the service: {error}"));
                ui.refresh();
            }
            ui.request(Request::Status);
        });
    }

    fn copy_address(&self) {
        let address = self.model.borrow().status.as_ref().map(|s| s.address.clone()).unwrap_or_default();
        if address.is_empty() {
            return;
        }
        // With the window hidden (tray menu) a Wayland client can't set the
        // clipboard itself; wl-copy can.
        if !self.window.is_active() && std::env::var_os("WAYLAND_DISPLAY").is_some() {
            if std::process::Command::new("wl-copy").arg("--").arg(&address).spawn().is_ok() {
                return;
            }
        }
        self.window.clipboard().set_text(&address);
    }

    // ---- Sites

    fn open_site(&self, index: usize) {
        let Some(site) = sites::SITES.get(index) else { return };
        if let Err(error) = gio::AppInfo::launch_default_for_uri(&site.url(), gio::AppLaunchContext::NONE) {
            self.model.borrow_mut().last_error = Some(format!("Couldn't open the browser: {error}"));
        }
    }

    /// While the node is online, time a connection to each site every minute.
    fn check_sites_if_due(self: &Rc<Self>) {
        {
            let mut model = self.model.borrow_mut();
            let online = model.status.as_ref().is_some_and(|s| s.connected() && s.live.iter().any(|p| p.up));
            if !online {
                // Stale numbers would be misleading once the tunnel is back.
                if model.sites_checked.take().is_some() {
                    model.site_checks = vec![None; sites::SITES.len()];
                    drop(model);
                    self.refresh();
                }
                return;
            }
            if model.checking_sites || model.sites_checked.is_some_and(|t| t.elapsed() < sites::CHECK_INTERVAL) {
                return;
            }
            model.checking_sites = true;
        }
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let results = gio::spawn_blocking(|| {
                std::thread::scope(|scope| {
                    let probes: Vec<_> =
                        sites::SITES.iter().map(|site| scope.spawn(|| site.probe(Duration::from_secs(5)))).collect();
                    probes.into_iter().map(|p| Some(p.join().unwrap_or(None))).collect::<Vec<_>>()
                })
            })
            .await;
            {
                let mut model = ui.model.borrow_mut();
                model.checking_sites = false;
                // Ignore results that raced with a disconnect.
                if model.status.as_ref().is_some_and(Status::connected) {
                    if let Ok(results) = results {
                        model.site_checks = results;
                    }
                    model.sites_checked = Some(Instant::now());
                }
            }
            ui.refresh();
        });
    }

    // ---- ALFIS DNS (name table fed from the web directory)

    /// Downloads the directory over the tunnel and hands the table to the service.
    fn sync_hosts(self: &Rc<Self>) {
        {
            let mut model = self.model.borrow_mut();
            if model.syncing || !model.status.as_ref().is_some_and(Status::connected) {
                return;
            }
            model.syncing = true;
            model.sync_attempt = Some(Instant::now());
        }
        self.refresh();
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(directory::fetch).await.unwrap_or_else(|_| Err("fetch failed".into()));
            ui.model.borrow_mut().syncing = false;
            match result {
                Ok(parsed) => ui.request(Request::SetHosts { hosts: parsed.hosts }),
                Err(error) => ui.model.borrow_mut().last_error = Some(format!("Directory sync: {error}")),
            }
            ui.refresh();
        });
    }

    /// Refresh the table if missing or older than a day, once the node is
    /// actually on the network. A failed attempt isn't repeated for a while.
    fn sync_hosts_if_stale(self: &Rc<Self>) {
        let due = {
            let model = self.model.borrow();
            let Some(status) = model.status.as_ref() else { return };
            let online = status.connected() && status.live.iter().any(|p| p.up);
            let stale = status.host_count == 0 || unix_now() - status.hosts_updated > directory::REFRESH_INTERVAL_S;
            let rested = model.sync_attempt.is_none_or(|t| t.elapsed() > Duration::from_secs(600));
            online && stale && rested && !model.syncing
        };
        if due {
            self.sync_hosts();
        }
    }

    fn test_dns(self: &Rc<Self>) {
        let dns_address = {
            let mut model = self.model.borrow_mut();
            let Some(status) = model.status.as_ref().filter(|s| s.connected()) else { return };
            if model.dns_test == DnsTest::Running {
                return;
            }
            let address = status.dns_address.clone();
            model.dns_test = DnsTest::Running;
            address
        };
        self.refresh();
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                let start = Instant::now();
                let (system, direct) = std::thread::scope(|scope| {
                    let system = scope.spawn(|| dnsprobe::resolve_system(directory::TEST_NAME));
                    let direct = (!dns_address.is_empty())
                        .then(|| dnsprobe::query(&dns_address, directory::TEST_NAME, Duration::from_secs(4)));
                    (system.join().unwrap_or_else(|_| Err("lookup failed".into())), direct)
                });
                DnsTest::Done { system, direct, ms: start.elapsed().as_millis() as u64 }
            })
            .await;
            ui.model.borrow_mut().dns_test = result.unwrap_or(DnsTest::None);
            ui.refresh();
        });
    }

    // ---- Presentation

    /// What the user cares about: is the node actually on the network?
    fn network_state(model: &Model) -> (String, Tone) {
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        match (&model.status, model.pending) {
            (None, _) => ("Service not running".into(), Tone::Gray),
            (Some(s), Some(true)) if !s.connected() => ("Connecting…".into(), Tone::Orange),
            (Some(s), Some(false)) if s.connected() => ("Disconnecting…".into(), Tone::Gray),
            (Some(s), _) if !s.connected() => ("Disconnected".into(), Tone::Gray),
            (Some(s), _) => {
                let up = s.live.iter().filter(|p| p.up).count();
                let (routes, configured) = (s.routing_entries, s.peers.len());
                if up > 0 {
                    (format!("Online · {up} peer{} · {routes} route{}", plural(up), plural(routes)), Tone::Green)
                } else if configured == 0 {
                    ("No peers — add one below".into(), Tone::Orange)
                } else {
                    (format!("Connecting to {configured} peer{}…", plural(configured)), Tone::Orange)
                }
            }
        }
    }

    fn refresh(self: &Rc<Self>) {
        self.updating.set(true);
        let model = self.model.borrow();
        let status = model.status.as_ref();
        let connected = status.is_some_and(Status::connected);
        let (label, tone) = Self::network_state(&model);
        let switch_on = model.pending.unwrap_or(connected);

        self.service_banner.set_revealed(status.is_none() && model.service_error.is_some());
        self.error_banner.set_title(model.last_error.as_deref().unwrap_or(""));
        self.error_banner.set_revealed(model.last_error.is_some());

        self.connect_row.set_subtitle(&label);
        set_tone(&self.state_dot, tone);
        self.connect_row.set_active(switch_on);
        self.connect_row.set_sensitive(status.is_some() && model.pending.is_none());
        self.auto_row.set_active(status.is_some_and(|s| s.auto_connect));
        self.auto_row.set_sensitive(status.is_some());

        let address = status.map(|s| s.address.as_str()).filter(|a| !a.is_empty());
        self.address_row.set_visible(address.is_some());
        self.address_label.set_text(address.unwrap_or(""));
        let subnet = status.map(|s| s.subnet.as_str()).filter(|a| !a.is_empty());
        self.subnet_row.set_visible(subnet.is_some());
        self.subnet_label.set_text(subnet.unwrap_or(""));

        // Configured peers, with what the node says about each.
        let live: &[PeerStatus] = status.map_or(&[], |s| &s.live);
        let configured: &[String] = status.map_or(&[], |s| &s.peers);
        let weak = Rc::downgrade(self);
        sync_rows(&self.peers_list, &self.peer_rows, configured.iter().map(String::as_str), |uri| {
            let weak = weak.clone();
            let uri = uri.to_string();
            Some(Box::new(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.request(Request::RemovePeer { uri: uri.clone() });
                }
            }))
        });
        for row in self.peer_rows.borrow().iter() {
            update_peer_row(row, live.iter().find(|p| same_peer(&p.uri, &row.key)));
        }
        self.peers_list.set_visible(!configured.is_empty());

        let others: Vec<&PeerStatus> = live.iter().filter(|p| !configured.iter().any(|c| same_peer(&p.uri, c))).collect();
        sync_rows(&self.other_list, &self.other_rows, others.iter().map(|p| p.id()), |_| None);
        for row in self.other_rows.borrow().iter() {
            update_peer_row(row, others.iter().copied().find(|p| p.id() == row.key));
        }
        self.other_group.set_visible(!others.is_empty());

        for ((row, latency), check) in self.site_rows.iter().zip(&model.site_checks) {
            row.set_sensitive(connected);
            for class in ["success", "warning", "error"] {
                latency.remove_css_class(class);
            }
            match check {
                Some(Some(ms)) => {
                    latency.set_text(&format!("{ms} ms"));
                    latency.add_css_class(if *ms < 600 { "success" } else { "warning" });
                }
                Some(None) => {
                    latency.set_text("unreachable");
                    latency.add_css_class("error");
                }
                None => latency.set_text(""),
            }
        }

        // DNS
        let resolver = status.map(|s| s.dns_address.as_str()).filter(|a| !a.is_empty());
        self.resolver_row.set_visible(resolver.is_some());
        self.resolver_label.set_text(resolver.unwrap_or(""));
        let split_error = status.and_then(|s| s.split_dns_error.as_deref());
        self.split_row.set_visible(split_error.is_some());
        self.split_row.set_subtitle(&glib::markup_escape_text(split_error.unwrap_or("")));
        self.names_label.set_text(&status.map_or(0, |s| s.host_count).to_string());
        let updated = status.map(|s| s.hosts_updated).filter(|t| *t > 0);
        self.updated_label.set_visible(updated.is_some());
        self.updated_label.set_text(&updated.map(relative_time).unwrap_or_default());
        self.update_row.set_sensitive(connected && !model.syncing);
        self.update_spinner.set_spinning(model.syncing);
        self.update_spinner.set_visible(model.syncing);

        self.test_row.set_sensitive(connected && model.dns_test != DnsTest::Running);
        self.test_spinner.set_spinning(model.dns_test == DnsTest::Running);
        self.test_spinner.set_visible(model.dns_test == DnsTest::Running);
        let [main, direct_label, ms_label] = &self.test_labels;
        for label in &self.test_labels {
            label.set_visible(false);
        }
        if let DnsTest::Done { system, direct, ms } = &model.dns_test {
            for class in ["success", "error", "dim-label"] {
                main.remove_css_class(class);
                direct_label.remove_css_class(class);
            }
            match system {
                Ok(address) => {
                    main.set_text(address);
                    main.add_css_class("success");
                }
                Err(error) => {
                    main.set_text(&format!("System: {error}"));
                    main.add_css_class("error");
                }
            }
            main.set_visible(true);
            if let Some(direct) = direct {
                direct_label.set_text(&format!("direct: {}", direct.summary()));
                direct_label.add_css_class(if direct.reachable() { "dim-label" } else { "error" });
                direct_label.set_visible(true);
            }
            ms_label.set_text(&format!("{ms} ms"));
            ms_label.set_visible(true);
        }

        // Tray: only touch D-Bus when something visible changed.
        let snapshot = tray::Snapshot {
            reachable: status.is_some(),
            connected,
            switch_on,
            busy: model.pending.is_some(),
            label,
            auto_connect: status.is_some_and(|s| s.auto_connect),
            address: address.map(str::to_string),
            peers: live.iter().take(5).map(|p| (host_of(&p.uri), p.up, p.latency_ms as u32)).collect(),
            more_peers: live.len().saturating_sub(5),
            error: model.last_error.clone(),
        };
        drop(model);
        if *self.tray_snapshot.borrow() != snapshot {
            if let Some(handle) = self.tray.borrow().as_ref() {
                let pushed = snapshot.clone();
                handle.update(move |tray| tray.snapshot = pushed);
            }
            *self.tray_snapshot.borrow_mut() = snapshot;
        }
        self.updating.set(false);

        let callback = self.on_change.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }
}

/// Makes `list` show exactly `keys`, rebuilding only when the set changed so
/// rows keep their state between polls. `remove` gives a row its delete action.
fn sync_rows<'a>(
    list: &gtk::ListBox,
    rows: &RefCell<Vec<PeerRow>>,
    keys: impl Iterator<Item = &'a str>,
    remove: impl Fn(&str) -> Option<Box<dyn Fn()>>,
) {
    let keys: Vec<&str> = keys.collect();
    if rows.borrow().iter().map(|r| r.key.as_str()).eq(keys.iter().copied()) {
        return;
    }
    list.remove_all();
    let mut built = Vec::new();
    for key in keys {
        let row = adw::ActionRow::builder().title(key).use_markup(false).title_lines(1).subtitle_lines(2).build();
        row.add_css_class("mono");
        let dot = dot();
        row.add_prefix(&dot);
        if let Some(action) = remove(key) {
            let button = gtk::Button::from_icon_name("user-trash-symbolic");
            button.set_valign(gtk::Align::Center);
            button.add_css_class("flat");
            button.set_tooltip_text(Some("Remove peer"));
            button.connect_clicked(move |_| action());
            row.add_suffix(&button);
        }
        list.append(&row);
        built.push(PeerRow { key: key.to_string(), row, dot });
    }
    *rows.borrow_mut() = built;
}

fn update_peer_row(row: &PeerRow, live: Option<&PeerStatus>) {
    let (tone, subtitle) = match live {
        None => (Tone::Gray, String::new()),
        Some(p) if p.up => (
            Tone::Green,
            format!("{} ms · ↓{} ↑{}", p.latency_ms as u64, bytes(p.rx_bytes), bytes(p.tx_bytes)),
        ),
        Some(p) => (Tone::Orange, p.last_error.clone().unwrap_or_default()),
    };
    set_tone(&row.dot, tone);
    row.row.set_subtitle(&subtitle);
}

fn bytes(n: u64) -> String {
    glib::format_size_full(n, glib::FormatSizeFlags::IEC_UNITS).to_string()
}

/// The core reports peers without their options ("?key=…"), so compare
/// configured and live URIs with the query dropped.
fn same_peer(a: &str, b: &str) -> bool {
    let base = |uri: &str| uri.split(['?', '#']).next().unwrap_or(uri).to_string();
    base(a) == base(b)
}

/// "tls://host:port?key=…" -> "host"
pub fn host_of(uri: &str) -> String {
    url::Url::parse(uri).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_else(|| uri.to_string())
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn relative_time(unix: i64) -> String {
    let secs = (unix_now() - unix).max(0);
    let unit = |n: i64, name: &str| format!("{n} {name}{} ago", if n == 1 { "" } else { "s" });
    match secs {
        0..60 => "just now".into(),
        60..3600 => unit(secs / 60, "minute"),
        3600..86400 => unit(secs / 3600, "hour"),
        _ => unit(secs / 86400, "day"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_peers_match_configured_ones_despite_options() {
        assert!(same_peer("tls://1.2.3.4:443", "tls://1.2.3.4:443?key=ab"));
        assert!(same_peer("tls://[2a03::1]:9443?key=ab", "tls://[2a03::1]:9443"));
        assert!(!same_peer("tls://1.2.3.4:443", "tcp://1.2.3.4:443"));
    }

    #[test]
    fn host_for_the_peer_summary() {
        assert_eq!(host_of("tls://uk.example.org:443?key=f9"), "uk.example.org");
        assert_eq!(host_of("not a uri"), "not a uri");
    }
}
