//! Browse public peers by country, measure latency from this device, click to add.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::Ui;
use crate::peers::{self, PublicPeer};

const ANYWHERE: &str = "All countries";
/// Simultaneous TCP connects while measuring.
const MEASURE_WIDTH: usize = 24;

#[derive(Default)]
struct State {
    all: Vec<PublicPeer>,
    country: Option<String>,
    countries: Vec<String>,
    /// uri -> ms (`None` = unreachable)
    measured: HashMap<String, Option<u32>>,
    in_flight: HashSet<String>,
    /// Measuring batches still running.
    batches: usize,
    /// Configured peers when the list was last drawn.
    drawn_for: Vec<String>,
}

impl State {
    fn online(&self, country: &str) -> usize {
        self.all.iter().filter(|p| p.up && (country == ANYWHERE || p.country == country)).count()
    }

    /// Our own measurement wins; unreachable sinks to the bottom; then the monitor's value.
    fn rank(&self, peer: &PublicPeer) -> u32 {
        match self.measured.get(&peer.uri) {
            Some(Some(ms)) => *ms,
            Some(None) => u32::MAX - 1,
            None => 100_000 + peer.response_ms.unwrap_or(50_000),
        }
    }

    /// Online peers of the selected country, fastest first.
    fn peers(&self) -> Vec<PublicPeer> {
        let country = self.country.as_deref().unwrap_or(ANYWHERE);
        let mut peers: Vec<PublicPeer> =
            self.all.iter().filter(|p| p.up && (country == ANYWHERE || p.country == country)).cloned().collect();
        peers.sort_by_key(|p| (self.rank(p), p.uri.clone()));
        peers
    }
}

struct Dialog {
    ui: Rc<Ui>,
    state: RefCell<State>,
    redraw_queued: Cell<bool>,
    /// Set while the country list is being filled programmatically.
    filling: Cell<bool>,
    country_row: adw::ComboRow,
    count_label: gtk::Label,
    measuring: gtk::Spinner,
    list: gtk::ListBox,
    loading: gtk::Spinner,
    error: gtk::Label,
    add_fastest: gtk::Button,
}

pub fn present(ui: &Rc<Ui>) {
    let country_row = adw::ComboRow::builder().title("Country").build();
    let country_list = gtk::ListBox::new();
    country_list.set_selection_mode(gtk::SelectionMode::None);
    country_list.add_css_class("boxed-list");
    country_list.append(&country_row);

    let count_label = gtk::Label::new(None);
    count_label.add_css_class("heading");
    count_label.set_xalign(0.0);
    count_label.set_hexpand(true);
    let measuring = gtk::Spinner::new();
    let heading = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    heading.append(&count_label);
    heading.append(&measuring);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");
    list.set_visible(false);

    let footer = gtk::Label::new(Some(
        "Latency is measured from this device with a TCP connect; QUIC peers show the list's own check. \
         Two or three nearby peers are plenty.",
    ));
    footer.add_css_class("caption");
    footer.add_css_class("dim-label");
    footer.set_wrap(true);
    footer.set_xalign(0.0);

    let loading = gtk::Spinner::new();
    loading.set_size_request(32, 32);
    loading.set_halign(gtk::Align::Center);
    let error = gtk::Label::new(None);
    error.add_css_class("error");
    error.set_wrap(true);
    error.set_xalign(0.0);
    error.set_visible(false);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(18);
    content.set_margin_start(12);
    content.set_margin_end(12);
    content.append(&country_list);
    content.append(&heading);
    content.append(&loading);
    content.append(&list);
    content.append(&footer);
    content.append(&error);
    let clamp = adw::Clamp::builder().maximum_size(560).child(&content).build();
    let scroller = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).build();

    let add_fastest = gtk::Button::with_label("Add Fastest");
    add_fastest.add_css_class("suggested-action");
    add_fastest.set_sensitive(false);
    let reload = gtk::Button::from_icon_name("view-refresh-symbolic");
    reload.set_tooltip_text(Some("Reload the list"));
    let header = adw::HeaderBar::new();
    header.pack_start(&reload);
    header.pack_end(&add_fastest);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&scroller));

    let window = adw::Dialog::builder().title("Public peers").content_width(520).content_height(640).child(&view).build();

    let dialog = Rc::new(Dialog {
        ui: ui.clone(),
        state: RefCell::default(),
        redraw_queued: Cell::new(false),
        filling: Cell::new(false),
        country_row,
        count_label,
        measuring,
        list,
        loading,
        error,
        add_fastest,
    });

    dialog.country_row.connect_selected_notify({
        let dialog = Rc::downgrade(&dialog);
        move |row| {
            let Some(dialog) = dialog.upgrade() else { return };
            if dialog.filling.get() {
                return;
            }
            let picked = dialog.state.borrow().countries.get(row.selected() as usize).cloned();
            dialog.state.borrow_mut().country = picked;
            dialog.draw();
            dialog.measure_all();
        }
    });
    dialog.add_fastest.connect_clicked({
        let dialog = Rc::downgrade(&dialog);
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.add_fastest();
            }
        }
    });
    reload.connect_clicked({
        let dialog = Rc::downgrade(&dialog);
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.state.borrow_mut().measured.clear();
                dialog.load();
            }
        }
    });

    // Redraw when the configured peers change (a peer was added from here).
    ui.set_on_change(Some(Rc::new({
        let dialog = Rc::downgrade(&dialog);
        move || {
            if let Some(dialog) = dialog.upgrade() {
                if dialog.state.borrow().drawn_for != dialog.ui.configured_peers() {
                    dialog.draw();
                }
            }
        }
    })));
    // The closed handler owns the dialog state, keeping it alive while shown.
    window.connect_closed({
        let dialog = RefCell::new(Some(dialog.clone()));
        move |_| {
            if let Some(dialog) = dialog.borrow_mut().take() {
                dialog.ui.set_on_change(None);
            }
        }
    });

    dialog.load();
    window.present(Some(&ui.window));
}

impl Dialog {
    fn load(self: &Rc<Self>) {
        self.loading.set_visible(true);
        self.loading.set_spinning(true);
        let dialog = self.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(peers::fetch).await.unwrap_or_else(|_| Err("fetch failed".into()));
            dialog.loading.set_spinning(false);
            dialog.loading.set_visible(false);
            match result {
                Ok(all) => {
                    dialog.error.set_visible(false);
                    dialog.set_peers(all);
                    dialog.draw();
                    dialog.measure_all();
                }
                Err(e) => {
                    dialog.error.set_text(&format!("Couldn't load the peer list: {e}"));
                    dialog.error.set_visible(true);
                }
            }
        });
    }

    fn set_peers(&self, all: Vec<PublicPeer>) {
        let mut state = self.state.borrow_mut();
        state.all = all;
        let mut countries: Vec<String> =
            state.all.iter().filter(|p| p.up).map(|p| p.country.clone()).collect::<HashSet<_>>().into_iter().collect();
        countries.sort();
        countries.insert(0, ANYWHERE.to_string());
        state.countries = countries;

        if !state.country.as_ref().is_some_and(|c| state.countries.contains(c)) {
            // Prefer the user's country only if it has a real choice of peers.
            let mine = peers::device_country().unwrap_or("");
            state.country = Some(if state.online(mine) >= 3 { mine } else { ANYWHERE }.to_string());
        }

        let labels: Vec<String> = state.countries.iter().map(|c| format!("{c} ({})", state.online(c))).collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let selected = state.countries.iter().position(|c| Some(c) == state.country.as_ref()).unwrap_or(0);
        self.filling.set(true);
        self.country_row.set_model(Some(&gtk::StringList::new(&labels)));
        self.country_row.set_selected(selected as u32);
        self.filling.set(false);
    }

    fn draw(self: &Rc<Self>) {
        let configured = self.ui.configured_peers();
        let peers = self.state.borrow().peers();
        self.list.remove_all();
        for peer in &peers {
            self.list.append(&self.row(peer, configured.contains(&peer.uri)));
        }
        self.list.set_visible(!peers.is_empty());
        self.count_label.set_text(&if peers.is_empty() { String::new() } else { format!("{} online", peers.len()) });
        let mut state = self.state.borrow_mut();
        let busy = state.batches > 0;
        self.measuring.set_spinning(busy);
        self.measuring.set_visible(busy);
        self.add_fastest.set_sensitive(!busy && !peers.is_empty());
        state.drawn_for = configured;
    }

    /// Measurements arrive in bursts; coalesce them into one redraw.
    fn queue_draw(self: &Rc<Self>) {
        if self.redraw_queued.replace(true) {
            return;
        }
        let dialog = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(200), move || {
            dialog.redraw_queued.set(false);
            dialog.draw();
        });
    }

    fn row(self: &Rc<Self>, peer: &PublicPeer, added: bool) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(peer.host().unwrap_or_else(|| peer.uri.clone()))
            .use_markup(false)
            .title_lines(1)
            .activatable(!added)
            .build();
        row.add_css_class("mono");
        row.set_tooltip_text(Some(&peer.uri));

        let scheme = gtk::Label::new(Some(&peer.scheme().to_uppercase()));
        scheme.add_css_class("scheme-tag");
        scheme.set_valign(gtk::Align::Center);
        scheme.set_width_chars(4);
        row.add_prefix(&scheme);
        row.set_subtitle(&format!(":{}", peer.port().map_or_else(|| "?".into(), |p| p.to_string())));

        if added {
            let check = gtk::Image::from_icon_name("object-select-symbolic");
            check.add_css_class("success");
            row.add_suffix(&check);
        } else {
            let label = gtk::Label::new(None);
            label.add_css_class("numeric");
            match (self.state.borrow().measured.get(&peer.uri), peer.response_ms) {
                (Some(Some(ms)), _) => {
                    label.set_text(&format!("{ms} ms"));
                    label.add_css_class(if *ms < 80 { "success" } else if *ms < 200 { "warning" } else { "error" });
                }
                (Some(None), _) => {
                    label.set_text("unreachable");
                    label.add_css_class("caption");
                    label.add_css_class("error");
                }
                (None, Some(ms)) => {
                    label.set_text(&format!("~{ms} ms"));
                    label.add_css_class("caption");
                    label.add_css_class("dim-label");
                }
                (None, None) => {}
            }
            row.add_suffix(&label);
            let ui = self.ui.clone();
            let uri = peer.uri.clone();
            row.connect_activated(move |_| ui.add_peer(&uri));
        }
        row
    }

    /// Measures unmeasured TCP peers in view, at most MEASURE_WIDTH connects at a time.
    fn measure_all(self: &Rc<Self>) {
        let queue: VecDeque<PublicPeer> = {
            let mut state = self.state.borrow_mut();
            let queue: VecDeque<PublicPeer> = state
                .peers()
                .into_iter()
                .filter(|p| p.is_tcp() && !state.measured.contains_key(&p.uri) && !state.in_flight.contains(&p.uri))
                .collect();
            if queue.is_empty() {
                return;
            }
            state.in_flight.extend(queue.iter().map(|p| p.uri.clone()));
            state.batches += 1;
            queue
        };
        self.draw();

        let (tx, rx) = async_channel::unbounded::<(String, Option<u32>)>();
        let workers = queue.len().min(MEASURE_WIDTH);
        let queue = Arc::new(Mutex::new(queue));
        for _ in 0..workers {
            let (queue, tx) = (queue.clone(), tx.clone());
            std::thread::spawn(move || {
                loop {
                    let Some(peer) = queue.lock().ok().and_then(|mut q| q.pop_front()) else { break };
                    let ms = peers::measure(&peer, Duration::from_secs(3));
                    if tx.send_blocking((peer.uri, ms)).is_err() {
                        break; // dialog closed
                    }
                }
            });
        }
        drop(tx);

        let dialog = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok((uri, ms)) = rx.recv().await {
                let Some(dialog) = dialog.upgrade() else { return };
                {
                    let mut state = dialog.state.borrow_mut();
                    state.in_flight.remove(&uri);
                    state.measured.insert(uri, ms);
                }
                dialog.queue_draw();
            }
            if let Some(dialog) = dialog.upgrade() {
                dialog.state.borrow_mut().batches -= 1;
                dialog.queue_draw();
            }
        });
    }

    /// Adds the two fastest reachable peers not already configured.
    fn add_fastest(self: &Rc<Self>) {
        let configured = self.ui.configured_peers();
        let picks: Vec<String> = {
            let state = self.state.borrow();
            state
                .peers()
                .into_iter()
                .filter(|p| !configured.contains(&p.uri) && state.measured.get(&p.uri) != Some(&None))
                .take(2)
                .map(|p| p.uri)
                .collect()
        };
        for uri in picks {
            self.ui.add_peer(&uri);
        }
    }
}
