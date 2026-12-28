#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Bluetooth Manager: tray + window UI for controlling paired Bluetooth devices.

use bluetooth_manager::icon::bluetooth_icon_rgba;
use bluetooth_manager::model::*;
use bluetooth_manager::platform::{Backend, Cmd, Event};
use bluetooth_manager::prefs::{Preferences, ThemePref};
use bluetooth_manager::store::{Message, Store};
use bluetooth_manager::{autostart, logging};
use eframe::egui::{self, Color32, RichText};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const TRAY_SHOW: &str = "tray|show";
const TRAY_REFRESH: &str = "tray|refresh";
const TRAY_QUIT: &str = "tray|quit";
const DEV_PREFIX: &str = "dev|";
const NOOP_PREFIX: &str = "noop|";

fn connected_color() -> Color32 {
    Color32::from_rgb(0x3F, 0xB9, 0x50)
}

fn error_color() -> Color32 {
    Color32::from_rgb(0xE0, 0x5A, 0x5A)
}

fn accent_color() -> Color32 {
    Color32::from_rgb(0x42, 0xA5, 0xF5)
}

/// Requests queued by the UI and applied after the frame is built.
enum Request {
    Connect(String),
    Disconnect(String),
    AskUnpair(String),
    CancelUnpair,
    Unpair(String),
    Pair(NearbyDevice),
    ToggleScan,
    Refresh,
    Theme(ThemePref),
    ToggleCloseToTray,
    ToggleStartMinimized,
    ToggleAutostart,
    Select(String),
    ClearSelection,
}

struct App {
    backend: Backend,
    store: Store,
    prefs: Preferences,
    tray: Option<TrayIcon>,
    tray_sig: String,
    selected: Option<String>,
    hidden: bool,
    quitting: bool,
    last_save: Instant,
    last_geom: Option<([f32; 2], [f32; 2])>,
    unpair_confirm: Option<String>,
    applied_theme: ThemePref,
}

fn apply_theme(ctx: &egui::Context, theme: ThemePref) {
    match theme {
        ThemePref::System => ctx.set_theme(egui::ThemePreference::System),
        ThemePref::Light => ctx.set_theme(egui::ThemePreference::Light),
        ThemePref::Dark => ctx.set_theme(egui::ThemePreference::Dark),
    }
}

fn tray_icon() -> Option<tray_icon::Icon> {
    tray_icon::Icon::from_rgba(bluetooth_icon_rgba(32), 32, 32).ok()
}

fn build_menu(store: &Store) -> Menu {
    let menu = Menu::new();
    let _ = menu.append(&MenuItem::with_id(
        TRAY_SHOW,
        "Show Bluetooth Manager",
        true,
        None,
    ));
    let _ = menu.append(&MenuItem::with_id(
        TRAY_REFRESH,
        "Refresh devices",
        true,
        None,
    ));
    let _ = menu.append(&PredefinedMenuItem::separator());

    if store.devices.is_empty() {
        let _ = menu.append(&MenuItem::with_id(
            format!("{NOOP_PREFIX}empty"),
            "No paired devices yet",
            false,
            None,
        ));
    }
    for d in &store.devices {
        let dot = if d.connected { "●" } else { "○" };
        if d.control().actionable() {
            let (action_label, action) = if d.connected {
                ("Disconnect", Action::Disconnect)
            } else {
                ("Connect", Action::Connect)
            };
            let id = format!("{DEV_PREFIX}{}|{}", action.label(), d.address);
            let text = format!("{dot} {}  —  {action_label}", d.name);
            let _ = menu.append(&MenuItem::with_id(
                id,
                text,
                true,
                None,
            ));
        } else {
            let text = format!("{dot} {}  (status only)", d.name);
            let _ = menu.append(&MenuItem::with_id(
                format!("{NOOP_PREFIX}{}", d.address),
                text,
                false,
                None,
            ));
        }
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id(
        TRAY_QUIT,
        "Quit Bluetooth Manager",
        true,
        None,
    ));
    menu
}

fn tray_signature(store: &Store) -> String {
    let mut s = String::new();
    for d in &store.devices {
        s.push_str(&format!(
            "{}|{}|{};",
            d.address,
            d.connected,
            d.control().actionable()
        ));
    }
    s
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, start_hidden: bool) -> Self {
        let ctx = cc.egui_ctx.clone();
        let wake_ctx = ctx.clone();
        let backend = Backend::spawn(move || wake_ctx.request_repaint());

        let mut prefs = Preferences::load();
        prefs.autostart = autostart::is_enabled();
        apply_theme(&ctx, prefs.theme);
        let applied_theme = prefs.theme;

        let tray = tray_icon().and_then(|icon| {
            TrayIconBuilder::new()
                .with_icon(icon)
                .with_menu_on_left_click(false)
                .with_menu(Box::new(build_menu(&Store::new())))
                .build()
                .map_err(|e| log::warn!("tray icon creation failed: {e}"))
                .ok()
        });

        // Tray menu events are delivered while the window is hidden; wake the
        // egui logic pass periodically so they are processed even when no
        // window frame is being painted.
        let pump_ctx = ctx.clone();
        std::thread::Builder::new()
            .name("tray-pump".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_millis(250));
                pump_ctx.request_repaint();
            })
            .ok();

        log::info!("app started (hidden={start_hidden}, tray={})", tray.is_some());

        Self {
            backend,
            store: Store::new(),
            prefs,
            tray,
            tray_sig: String::new(),
            selected: None,
            hidden: start_hidden,
            quitting: false,
            last_save: Instant::now(),
            last_geom: None,
            unpair_confirm: None,
            applied_theme,
        }
    }

    fn persist_prefs(&self) {
        if let Err(e) = self.prefs.save() {
            log::warn!("saving preferences: {e}");
        }
    }

    fn save_prefs_now(&mut self) {
        self.persist_prefs();
        self.last_save = Instant::now();
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        self.hidden = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    fn start_action(&mut self, dev: &Device, action: Action) {
        if !dev.control().actionable() {
            return;
        }
        self.store.mark_pending(&dev.address, action);
        self.store.message = Some(Message {
            ok: true,
            text: format!("{} {}…", action.label(), dev.name),
        });
        match action {
            Action::Connect => self.backend.send(Cmd::Connect(dev.clone())),
            Action::Disconnect => self.backend.send(Cmd::Disconnect(dev.clone())),
        }
    }

    fn handle_menu_id(&mut self, ctx: &egui::Context, id: &str) {
        match id {
            TRAY_SHOW => self.show_window(ctx),
            TRAY_REFRESH => {
                self.backend.send(Cmd::Refresh);
                self.store.message = Some(Message {
                    ok: true,
                    text: "Refreshing devices…".into(),
                });
            }
            TRAY_QUIT => {
                self.quitting = true;
                self.save_prefs_now();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            other => {
                if let Some(rest) = other.strip_prefix(DEV_PREFIX) {
                    if let Some((action_label, address)) = rest.split_once('|') {
                        let action = match action_label {
                            "Connect" => Action::Connect,
                            "Disconnect" => Action::Disconnect,
                            _ => return,
                        };
                        if let Some(dev) = self.store.device_by_address(address).cloned() {
                            self.start_action(&dev, action);
                        }
                    }
                }
            }
        }
    }

    fn apply(&mut self, request: Request) {
        match request {
            Request::Connect(addr) => {
                if let Some(d) = self.store.device_by_address(&addr).cloned() {
                    self.start_action(&d, Action::Connect);
                }
            }
            Request::Disconnect(addr) => {
                if let Some(d) = self.store.device_by_address(&addr).cloned() {
                    self.start_action(&d, Action::Disconnect);
                }
            }
            Request::AskUnpair(addr) => self.unpair_confirm = Some(addr),
            Request::CancelUnpair => self.unpair_confirm = None,
            Request::Unpair(addr) => {
                self.unpair_confirm = None;
                if let Some(d) = self.store.device_by_address(&addr).cloned() {
                    self.store.message = Some(Message {
                        ok: true,
                        text: format!("Unpairing {}…", d.name),
                    });
                    self.backend.send(Cmd::Unpair(d));
                }
            }
            Request::Pair(nearby) => {
                self.store.message = Some(Message {
                    ok: true,
                    text: format!("Pairing {}… (Windows may ask for confirmation)", nearby.name),
                });
                self.backend.send(Cmd::Pair(nearby));
            }
            Request::ToggleScan => {
                if self.store.scanning {
                    self.backend.send(Cmd::StopScan);
                } else {
                    self.backend.send(Cmd::StartScan);
                }
            }
            Request::Refresh => {
                self.backend.send(Cmd::Refresh);
                self.store.message = Some(Message {
                    ok: true,
                    text: "Refreshing devices…".into(),
                });
            }
            Request::Theme(t) => {
                self.prefs.theme = t;
                self.persist_prefs();
            }
            Request::ToggleCloseToTray => {
                self.prefs.close_to_tray = !self.prefs.close_to_tray;
                self.persist_prefs();
            }
            Request::ToggleStartMinimized => {
                self.prefs.start_minimized = !self.prefs.start_minimized;
                self.persist_prefs();
            }
            Request::ToggleAutostart => {
                let want = !self.prefs.autostart;
                match autostart::set(want) {
                    Ok(()) => {
                        self.prefs.autostart = want;
                        self.store.message = Some(Message {
                            ok: true,
                            text: if want {
                                "“Start with Windows” enabled".into()
                            } else {
                                "“Start with Windows” disabled".into()
                            },
                        });
                    }
                    Err(e) => {
                        self.store.message = Some(Message {
                            ok: false,
                            text: format!("Could not update startup entry: {e}"),
                        });
                    }
                }
                self.persist_prefs();
            }
            Request::Select(addr) => {
                self.selected = Some(addr);
                self.unpair_confirm = None;
            }
            Request::ClearSelection => {
                self.selected = None;
                self.unpair_confirm = None;
            }
        }
    }

    fn action_button(
        &self,
        ui: &mut egui::Ui,
        d: &Device,
        requests: &mut Vec<Request>,
        compact: bool,
    ) {
        if !d.control().actionable() {
            let text = if compact { "Status only" } else { "Status only (Windows manages)" };
            ui.label(RichText::new(text).weak())
                .on_hover_text(Control::Unsupported.note());
            return;
        }
        let action = if d.connected {
            Action::Disconnect
        } else {
            Action::Connect
        };
        let pending = self.store.is_pending(&d.address, action);
        let label = if pending {
            format!("{}…", action.label())
        } else {
            action.label().to_string()
        };
        let button = egui::Button::new(label);
        if ui.add_enabled(!pending, button).clicked() {
            match action {
                Action::Connect => requests.push(Request::Connect(d.address.clone())),
                Action::Disconnect => requests.push(Request::Disconnect(d.address.clone())),
            }
        }
    }

    fn top_bar(&self, ui: &mut egui::Ui, requests: &mut Vec<Request>) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.label(RichText::new("Bluetooth Manager").size(20.0).strong());
            ui.add_space(10.0);
            ui.label(
                RichText::new(format!(
                    "{} connected · {} paired",
                    self.store.connected_count(),
                    self.store.paired_count()
                ))
                .weak(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(6.0);
                if ui.button("Refresh").on_hover_text("Re-enumerate paired devices and audio endpoints").clicked() {
                    requests.push(Request::Refresh);
                }
                let scan_label = if self.store.scanning {
                    "Stop scan"
                } else {
                    "Scan nearby"
                };
                if ui
                    .button(scan_label)
                    .on_hover_text("Look for unpaired Bluetooth devices in pairing mode")
                    .clicked()
                {
                    requests.push(Request::ToggleScan);
                }
                egui::ComboBox::from_id_salt("theme_combo")
                    .selected_text(format!("Theme: {}", self.prefs.theme.label()))
                    .show_ui(ui, |ui| {
                        for t in ThemePref::ALL {
                            if ui
                                .selectable_label(self.prefs.theme == t, t.label())
                                .clicked()
                            {
                                requests.push(Request::Theme(t));
                            }
                        }
                    });
            });
        });
        ui.add_space(6.0);
    }

    fn devices_panel(&self, ui: &mut egui::Ui, requests: &mut Vec<Request>) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.store.devices.is_empty() {
                    ui.add_space(28.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new("Looking for paired Bluetooth devices…").weak(),
                        );
                    });
                } else {
                    egui::Grid::new("device_grid")
                        .num_columns(7)
                        .striped(true)
                        .spacing([16.0, 8.0])
                        .show(ui, |ui| {
                            for h in ["", "Device", "Type", "Link", "Signal", "Battery", ""] {
                                ui.label(RichText::new(h).weak().strong());
                            }
                            ui.end_row();

                            for d in &self.store.devices {
                                // status dot
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(12.0, 12.0),
                                    egui::Sense::hover(),
                                );
                                let color = if d.connected {
                                    connected_color()
                                } else {
                                    ui.visuals().weak_text_color()
                                };
                                ui.painter().circle_filled(rect.center(), 5.0, color);

                                let selected =
                                    self.selected.as_deref() == Some(d.address.as_str());
                                let name_text = if d.connected {
                                    RichText::new(&d.name).strong().color(connected_color())
                                } else {
                                    RichText::new(&d.name).strong()
                                };
                                if ui.selectable_label(selected, name_text).clicked() {
                                    requests.push(Request::Select(d.address.clone()));
                                }
                                ui.label(d.kind.label());
                                ui.label(d.transport.label());
                                ui.label(
                                    d.signal
                                        .map(|s| format!("{s} dBm"))
                                        .unwrap_or_else(|| "—".into()),
                                );
                                ui.label(
                                    d.battery
                                        .map(|b| format!("{b}%"))
                                        .unwrap_or_else(|| "—".into()),
                                );
                                self.action_button(ui, d, requests, true);
                                ui.end_row();
                            }
                        });
                }

                if self.store.scanning || !self.store.nearby.is_empty() {
                    ui.add_space(16.0);
                    ui.separator();
                    ui.label(RichText::new("Nearby unpaired devices").strong());
                    if self.store.nearby.is_empty() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new(
                                    "Scanning… put the device in pairing mode and keep it close.",
                                )
                                .weak(),
                            );
                        });
                    }
                    for n in self.store.nearby.clone() {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&n.name).strong());
                            ui.label(RichText::new(n.kind.label()).weak());
                            ui.label(RichText::new(n.transport.label()).weak());
                            if let Some(s) = n.signal {
                                ui.label(RichText::new(format!("{s} dBm")).weak());
                            }
                            if ui
                                .button(format!("Pair {}", n.name))
                                .on_hover_text(format!("AEP id: {}", n.aep_id))
                                .clicked()
                            {
                                requests.push(Request::Pair(n.clone()));
                            }
                        });
                    }
                }
            });
    }

    fn details_panel(&self, ui: &mut egui::Ui, requests: &mut Vec<Request>) {
        ui.add_space(8.0);
        let Some(addr) = self.selected.clone() else {
            ui.label(RichText::new("Select a device to see details.").weak());
            return;
        };
        let Some(d) = self.store.device_by_address(&addr) else {
            requests.push(Request::ClearSelection);
            return;
        };

        ui.heading(&d.name);
        ui.add_space(2.0);

        // status badge
        ui.horizontal(|ui| {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            let color = if d.connected {
                connected_color()
            } else {
                ui.visuals().weak_text_color()
            };
            ui.painter().circle_filled(rect.center(), 5.0, color);
            ui.label(
                RichText::new(if d.connected {
                    "Connected"
                } else {
                    "Disconnected"
                })
                .strong()
                .color(color),
            );
        });
        ui.add_space(8.0);

        let pending_any = self.store.is_pending(&d.address, Action::Connect)
            || self.store.is_pending(&d.address, Action::Disconnect);
        ui.horizontal(|ui| {
            self.action_button(ui, &d, requests, false);
            if pending_any {
                ui.spinner();
            }
        });
        ui.add_space(4.0);

        if self.unpair_confirm.as_deref() == Some(d.address.as_str()) {
            ui.horizontal(|ui| {
                if ui
                    .button(RichText::new("Confirm unpair").color(error_color()))
                    .clicked()
                {
                    requests.push(Request::Unpair(d.address.clone()));
                }
                if ui.button("Cancel").clicked() {
                    requests.push(Request::CancelUnpair);
                }
            });
        } else if ui
            .button("Unpair…")
            .on_hover_text("Remove the pairing from Windows")
            .clicked()
        {
            requests.push(Request::AskUnpair(d.address.clone()));
        }

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(4.0);

        egui::Grid::new("details_grid")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label(RichText::new("Address").weak());
                ui.label(RichText::new(&d.address).monospace());
                ui.end_row();

                ui.label(RichText::new("Link").weak());
                let links = d
                    .transports
                    .iter()
                    .map(|t| t.label())
                    .collect::<Vec<_>>()
                    .join(" + ");
                ui.label(links);
                ui.end_row();

                ui.label(RichText::new("Type").weak());
                ui.label(d.kind.label());
                ui.end_row();

                if let Some((major, minor)) = d.cod {
                    ui.label(RichText::new("Class").weak());
                    ui.label(format!("0x{:02X}{:02X} (major {major}, minor {minor})", major, minor));
                    ui.end_row();
                }
                if let Some(app) = d.appearance {
                    ui.label(RichText::new("Appearance").weak());
                    ui.label(format!("0x{app:04X}"));
                    ui.end_row();
                }
                ui.label(RichText::new("Signal").weak());
                ui.label(
                    d.signal
                        .map(|s| format!("{s} dBm"))
                        .unwrap_or_else(|| "—".into()),
                );
                ui.end_row();

                ui.label(RichText::new("Battery").weak());
                ui.label(
                    d.battery
                        .map(|b| format!("{b}%"))
                        .unwrap_or_else(|| "—".into()),
                );
                ui.end_row();

                ui.label(RichText::new("Audio").weak());
                ui.label(if d.has_audio {
                    "Bluetooth audio endpoint present"
                } else {
                    "No Windows audio endpoint"
                });
                ui.end_row();

                ui.label(RichText::new("Control").weak());
                ui.label(d.control().label());
                ui.end_row();

                if let Some(cid) = &d.container_id {
                    ui.label(RichText::new("Container").weak());
                    ui.label(RichText::new(cid).monospace().small());
                    ui.end_row();
                }
            });

        ui.add_space(6.0);
        ui.label(RichText::new(d.control().note()).weak().small());

        let _ = self;
    }

    fn bottom_bar(&self, ui: &mut egui::Ui, requests: &mut Vec<Request>) {
        ui.horizontal_wrapped(|ui| {
            let mut autostart_on = self.prefs.autostart;
            if ui
                .checkbox(&mut autostart_on, "Start with Windows")
                .on_hover_text("Adds Bluetooth Manager to your user Run key (no admin needed)")
                .changed()
            {
                requests.push(Request::ToggleAutostart);
            }
            let mut close_to_tray = self.prefs.close_to_tray;
            if ui
                .checkbox(&mut close_to_tray, "Closing hides to tray")
                .changed()
            {
                requests.push(Request::ToggleCloseToTray);
            }
            let mut start_minimized = self.prefs.start_minimized;
            if ui
                .checkbox(&mut start_minimized, "Start minimized")
                .changed()
            {
                requests.push(Request::ToggleStartMinimized);
            }
        });
        ui.add_space(2.0);
        if let Some(msg) = &self.store.message {
            let color = if msg.ok {
                accent_color()
            } else {
                error_color()
            };
            ui.add(egui::Label::new(RichText::new(&msg.text).color(color)).wrap());
        } else if self.store.enumeration_done() {
            ui.label(RichText::new("Ready — live status updates active").weak());
        } else {
            ui.label(RichText::new("Live status updates active").weak());
        }
        ui.add_space(4.0);
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Some(ev) = self.backend.try_recv() {
            if let Event::Note(text) = &ev {
                log::info!("note: {text}");
            }
            self.store.apply(ev);
        }

        while let Ok(te) = TrayIconEvent::receiver().try_recv() {
            log::debug!("tray event: {te:?}");
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = te
            {
                log::info!("tray left click -> show window");
                self.show_window(ctx);
            }
        }
        while let Ok(me) = MenuEvent::receiver().try_recv() {
            log::info!("tray menu: {}", me.id.0);
            self.handle_menu_id(ctx, &me.id.0);
        }

        if self.applied_theme != self.prefs.theme {
            apply_theme(ctx, self.prefs.theme);
            self.applied_theme = self.prefs.theme;
        }

        let sig = tray_signature(&self.store);
        if sig != self.tray_sig {
            if let Some(tray) = &self.tray {
                tray.set_menu(Some(Box::new(build_menu(&self.store))));
            }
            self.tray_sig = sig;
        }

        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.quitting && self.prefs.close_to_tray {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_window(ctx);
            } else {
                self.save_prefs_now();
            }
        }

        // Remember window size (inner, matching ViewportBuilder::with_inner_size)
        // and outer position.
        if !self.hidden && self.last_save.elapsed() >= Duration::from_secs(2) {
            if let Some((sz, pos)) = ctx.input(|i| {
                let vp = i.viewport();
                if vp.minimized == Some(true) {
                    return None;
                }
                let inner = vp.inner_rect?;
                let outer = vp.outer_rect?;
                Some(([inner.size().x, inner.size().y], [outer.min.x, outer.min.y]))
            }) {
                let changed = match self.last_geom {
                    Some((s, p)) => {
                        (s[0] - sz[0]).abs() > 1.0
                            || (s[1] - sz[1]).abs() > 1.0
                            || (p[0] - pos[0]).abs() > 1.0
                            || (p[1] - pos[1]).abs() > 1.0
                    }
                    None => true,
                };
                if changed && sz[0] > 600.0 && sz[1] > 400.0 {
                    self.prefs.window_size = Some(sz);
                    self.prefs.window_pos = Some(pos);
                    self.persist_prefs();
                    self.last_save = Instant::now();
                    self.last_geom = Some((sz, pos));
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut requests: Vec<Request> = Vec::new();

        egui::Panel::top("top_bar").show(ui, |ui| {
            self.top_bar(ui, &mut requests);
        });

        egui::Panel::bottom("bottom_bar").show(ui, |ui| {
            self.bottom_bar(ui, &mut requests);
        });

        egui::Panel::right("details_panel")
            .resizable(false)
            .default_size(310.0)
            .show(ui, |ui| {
                self.details_panel(ui, &mut requests);
            });

        egui::CentralPanel::default().show(ui, |ui| {
            self.devices_panel(ui, &mut requests);
        });

        // Also offer "details" actions for the selected device row applied after
        // rendering. Requests are applied after the UI so rendering borrows are
        // done.
        for r in requests {
            self.apply(r);
        }
        let _ = &u8::MAX; // keep imports deterministic across cfgs
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_prefs_now();
    }
}

fn main() -> eframe::Result {
    logging::init(log::Level::Info);
    log::info!("starting bluetooth-manager");

    let prefs = Preferences::load();
    let start_hidden =
        prefs.start_minimized || std::env::args().any(|a| a == "--minimized");

    let rgba = bluetooth_icon_rgba(32);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Bluetooth Manager")
        .with_inner_size([980.0, 620.0])
        .with_min_inner_size([760.0, 460.0])
        .with_icon(Arc::new(egui::IconData {
            rgba,
            width: 32,
            height: 32,
        }))
        .with_visible(!start_hidden);
    if let Some([w, h]) = prefs.window_size {
        viewport = viewport.with_inner_size([w, h]);
    }
    if let Some([x, y]) = prefs.window_pos {
        viewport = viewport.with_position([x, y]);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Bluetooth Manager",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, start_hidden)))),
    )
}
