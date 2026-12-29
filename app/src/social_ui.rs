//! Host-owned social UI. Plugins supply theme tokens and game endpoint mappings,
//! never their own friend/device management layout.
use crate::{embedded, plugins, theme::Theme};
use buddy_net::{
    invites::{self, Published, Scope},
    local::Client,
    replica::{DeviceStore, PairRequest},
    social::{Controller, Store},
};
use buddy_plugin_api::NetworkMode;
use eframe::egui;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

#[derive(Clone, Default)]
struct Devices {
    name: String,
    peers: BTreeMap<String, String>,
    invite: Option<Published>,
    pending: Option<PairRequest>,
    message: String,
    ready: bool,
    busy: bool,
}
enum DeviceCommand {
    Invite,
    Pair(String),
    Answer(PairRequest, bool),
    Forget(String),
}
enum DeviceEvent {
    Invite(anyhow::Result<Published>),
    Done(anyhow::Result<String>),
}
struct DeviceController {
    plugin: String,
    tx: mpsc::Sender<DeviceCommand>,
    state: Arc<Mutex<Devices>>,
}
impl DeviceController {
    fn start(root: &Path, plugin: &str) -> anyhow::Result<Self> {
        let control = root.join("network-control").join(plugin);
        let store_root = root.join("devices");
        let store = DeviceStore::at(store_root.clone());
        let client = Client::new(&control);
        let (tx, mut commands) = mpsc::channel(16);
        let state = Arc::new(Mutex::new(Devices {
            message: "Waiting for the shared device service…".into(),
            ..Default::default()
        }));
        let output = state.clone();
        std::thread::Builder::new().name("buddy-device-ui".into()).spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                Ok(rt) => rt,
                Err(e) => { output.lock().unwrap().message = e.to_string(); return; }
            };
            rt.block_on(async move {
                let (events, mut updates) = mpsc::channel(16);
                let mut tick = tokio::time::interval(Duration::from_millis(450));
                loop {
                    tokio::select! {
                        _ = tick.tick() => {
                            let available = client.ping().await.is_ok();
                            let pending = if available {client.pending().await.ok().flatten()} else {None};
                            let peers = store.trusted_devices().unwrap_or_default().into_iter()
                                .map(|id| {
                                    let label = std::fs::read_to_string(store_root.join("names").join(&id))
                                        .ok().and_then(|v| buddy_net::device_identity::normalize(&v).ok())
                                        .unwrap_or_else(|| format!("Device {}", short(&id)));
                                    (id, label)
                                }).collect();
                            let mut state = output.lock().unwrap();
                            state.ready = available;
                            state.name = store.name();
                            state.peers = peers;
                            state.pending = pending;
                            if state.invite.as_ref().is_some_and(|v| !v.valid()) {state.invite = None;}
                            if available && state.message == "Waiting for the shared device service…" {state.message.clear();}
                        }
                        cmd = commands.recv() => {
                            let Some(cmd) = cmd else {break};
                            let c = client.clone();
                            let events = events.clone();
                            let store = store.clone();
                            {
                                let mut state = output.lock().unwrap();
                                state.busy = true;
                                state.message = "Working…".into();
                            }
                            tokio::spawn(async move {
                                let result = match cmd {
                                    DeviceCommand::Invite => DeviceEvent::Invite(c.invite().await),
                                    DeviceCommand::Pair(code) => {
                                        let result = async {
                                            let code = invites::normalize(&code)?;
                                            let id = invites::resolve(Scope::Device, &code).await?;
                                            anyhow::ensure!(id != store.id()?, "Cannot pair this device with itself");
                                            Ok(if c.pair(&id, &code, &store.name()).await? {"Device paired".into()} else {"Pair request declined".into()})
                                        }.await;
                                        DeviceEvent::Done(result)
                                    }
                                    DeviceCommand::Answer(req, accept) => DeviceEvent::Done(c.answer(&req, accept).await.map(|_| if accept {"Approved; waiting for confirmation".into()} else {"Declined".into()})),
                                    DeviceCommand::Forget(id) => DeviceEvent::Done(c.forget_device(&id).await.map(|_|"Device access revoked".into())),
                                };
                                let _ = events.send(result).await;
                            });
                        }
                        Some(event) = updates.recv() => {
                            let mut s = output.lock().unwrap();
                            s.busy = false;
                            s.message = match event {
                                DeviceEvent::Invite(Ok(invite)) => {s.invite=Some(invite); "Code ready".into()},
                                DeviceEvent::Invite(Err(e)) => e.to_string(),
                                DeviceEvent::Done(Ok(msg)) => msg,
                                DeviceEvent::Done(Err(e)) => e.to_string(),
                            };
                        }
                    }
                }
            });
        })?;
        Ok(Self {
            plugin: plugin.into(),
            tx,
            state,
        })
    }
    fn snapshot(&self) -> Devices {
        self.state.lock().unwrap().clone()
    }
    fn send(&self, command: DeviceCommand) -> anyhow::Result<()> {
        self.tx
            .try_send(command)
            .map_err(|_| anyhow::anyhow!("Device service busy or unavailable"))
    }
}
fn short(id: &str) -> String {
    id.chars().take(7).collect()
}
#[derive(Copy, Clone, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Friends,
    Devices,
}
pub struct Social {
    friends: Option<Controller>,
    devices: Option<DeviceController>,
    retry: Instant,
    next_poll: Instant,
    error: String,
    tab: Tab,
    friend_code: String,
    device_code: String,
    friend_name: String,
    remove_friend: Option<String>,
    remove_device: Option<String>,
    last_pending: Option<String>,
    pending_device: Option<String>,
    auto_open: bool,
    add_open: bool,
    add_anchor: egui::Pos2,
    add_focus: bool,
    profile_open: bool,
    name_focus: bool,
    steam_avatar: Option<egui::TextureHandle>,
    avatar_refresh: Instant,
    profile_store: Option<Store>,
    cached_name: String,
    local_name: String,
    steam_sync_path: Option<std::path::PathBuf>,
    steam_sync: bool,
    steam_name_seen: Option<String>,
    steam_name_refresh: Instant,
    status_open: bool,
    status_anchor: egui::Pos2,
    offline_change: Option<bool>,
    requested_invisible: Option<bool>,
    last_invisible: bool,
    chat: crate::chat_ui::ChatUi,
}
impl Default for Social {
    fn default() -> Self {
        Self {
            friends: None,
            devices: None,
            retry: Instant::now(),
            next_poll: Instant::now(),
            error: String::new(),
            tab: Tab::Friends,
            friend_code: String::new(),
            device_code: String::new(),
            friend_name: String::new(),
            remove_friend: None,
            remove_device: None,
            last_pending: None,
            pending_device: None,
            auto_open: false,
            add_open: false,
            add_anchor: egui::Pos2::ZERO,
            add_focus: false,
            profile_open: false,
            name_focus: false,
            steam_avatar: None,
            avatar_refresh: Instant::now(),
            profile_store: None,
            cached_name: String::new(),
            local_name: buddy_net::device_identity::default_name(),
            steam_sync_path: None,
            steam_sync: false,
            steam_name_seen: None,
            steam_name_refresh: Instant::now(),
            status_open: false,
            status_anchor: egui::Pos2::ZERO,
            offline_change: None,
            requested_invisible: None,
            last_invisible: false,
            chat: Default::default(),
        }
    }
}
impl Social {
    pub fn update(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        mode: NetworkMode,
        installed: &[plugins::Installed],
    ) {
        if self.profile_store.is_none() {
            let store = Store::at(root.join("social"));
            let name = crate::steam_profile::display_name()
                .unwrap_or_else(buddy_net::device_identity::default_name);
            let _ = store.adopt_name(&name);
            self.cached_name = store.name();
            self.local_name = DeviceStore::at(root.join("devices")).name();
            self.profile_store = Some(store);
            let path = root.join("steam-name-sync-v1.json");
            self.steam_sync = std::fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<bool>(&b).ok())
                .unwrap_or(false);
            self.steam_sync_path = Some(path);
        }
        if Instant::now() >= self.avatar_refresh {
            self.avatar_refresh = Instant::now() + Duration::from_secs(60);
            if let Some(image) = crate::steam_profile::avatar() {
                if let Some(texture) = self.steam_avatar.as_mut() {
                    texture.set(image, egui::TextureOptions::LINEAR);
                } else {
                    self.steam_avatar = Some(ctx.load_texture(
                        "buddy-profile-avatar",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            } else {
                self.steam_avatar = None;
            }
        }
        if mode == NetworkMode::Disabled {
            self.friends = None;
            self.devices = None;
            self.last_pending = None;
            self.pending_device = None;
            self.error.clear();
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let now = Instant::now();
        if now < self.next_poll {
            return;
        }
        self.next_poll = now + Duration::from_millis(250);
        if self.friends.is_none() && now >= self.retry {
            self.retry = Instant::now() + Duration::from_secs(2);
            let store = Store::at(root.join("social"));
            let name = crate::steam_profile::display_name()
                .unwrap_or_else(buddy_net::device_identity::default_name);
            let _ = store.adopt_name(&name);
            match Controller::start(store) {
                Ok(c) => {
                    self.friends = Some(c);
                    self.error.clear();
                }
                Err(e) => self.error = e.to_string(),
            }
        }
        if let Some(c) = &self.friends {
            self.chat.poll_unread(root, c);
            let profile = c.snapshot();
            if !profile.name.is_empty() {
                self.cached_name = profile.name.clone();
            }
            self.last_invisible = profile.invisible;
            if let Some(invisible) = self.requested_invisible.take() {
                self.error = err(c.set_invisible(invisible));
            }
            if self.steam_sync && now >= self.steam_name_refresh {
                self.steam_name_refresh = now + Duration::from_secs(30);
                if let Some(name) = crate::steam_profile::display_name() {
                    if self.steam_name_seen.as_ref() != Some(&name) {
                        if profile.name != name {
                            match c.rename(name.clone()) {
                                Ok(()) => self.steam_name_seen = Some(name),
                                Err(e) => {
                                    self.error = e.to_string();
                                }
                            }
                        } else {
                            self.steam_name_seen = Some(name);
                        }
                    }
                }
            }
        }
        // One compatible game worker owns the shared device identity; the UI
        // controls that worker, not a second competing Iroh identity/session.
        let chosen = installed
            .iter()
            .find(|p| embedded::window(p).is_some_and(|w| w.shared_settings && w.network_host_v1))
            .map(|p| p.manifest.id.as_str());
        if self.devices.as_ref().map(|d| d.plugin.as_str()) != chosen {
            self.devices = chosen.and_then(|id| DeviceController::start(root, id).ok());
        }
        let pending = self
            .friends
            .as_ref()
            .and_then(|c| c.snapshot().incoming)
            .map(|r| r.id);
        let device = self
            .devices
            .as_ref()
            .and_then(|d| d.snapshot().pending)
            .map(|r| r.id);
        if pending.is_some() && self.last_pending != pending {
            self.tab = Tab::Friends;
            self.auto_open = true;
        } else if device.is_some() && device != self.pending_device {
            self.tab = Tab::Devices;
            self.auto_open = true;
        }
        self.last_pending = pending;
        self.pending_device = device;
    }
    pub fn open_panel(&mut self) {
        self.auto_open = true;
        self.tab = Tab::Friends;
        self.chat.inline = true;
    }
    pub fn hint(&mut self, hint: Option<&'static str>) {
        self.chat.hint = hint;
    }
    pub fn chat_modal(&self) -> bool {
        self.chat.modal()
    }
    pub fn offer_active(&self) -> bool {
        self.chat.offering()
    }
    pub fn windows(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        theme: &Theme,
        installed: &[plugins::Installed],
    ) -> Option<crate::chat_ui::OpenShared> {
        self.chat
            .show(ctx, root, self.friends.as_ref(), theme, installed)
    }
    pub fn take_chat_notices(&mut self) -> Vec<(String, usize)> {
        self.chat.take_notices()
    }
    pub fn chat_focused(&self) -> bool {
        self.chat.focused()
    }
    pub fn footer(&mut self, ui: &mut egui::Ui, theme: &Theme, mode: NetworkMode) -> bool {
        let pending =
            usize::from(self.last_pending.is_some()) + usize::from(self.pending_device.is_some());
        let total = self.chat.unread_count();
        let show_badge = total + pending > 0;
        let response = social_button(ui, show_badge)
            .on_hover_text(format!("Friends and devices • {total} unread • R3 / F7"));
        if show_badge {
            let pos = egui::pos2(response.rect.right() - 11., response.rect.center().y);
            paint_badge(ui, pos, total + pending);
        }
        if response.clicked() {
            self.chat.inline = self.chat.hint.is_some();
        }
        if response.clicked() && total > 0 {
            self.tab = Tab::Friends;
        }
        if std::mem::take(&mut self.auto_open) && !egui::Popup::is_any_open(ui.ctx()) {
            egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&response));
        }
        let mut settings = false;
        let shown = egui::Popup::menu(&response)
            .layout(egui::Layout::top_down(egui::Align::Min))
            .close_behavior(if self.add_open || self.status_open {
                egui::PopupCloseBehavior::IgnoreClicks
            } else {
                egui::PopupCloseBehavior::CloseOnClickOutside
            })
            .frame(theme.social_frame(ui.style()))
            .width(176.)
            .show(|ui| {
                theme.apply_social(ui);
                let contacts = self
                    .friends
                    .as_ref()
                    .map(Controller::snapshot)
                    .unwrap_or_default();
                let f = contacts.friends.len();
                let devices = self
                    .devices
                    .as_ref()
                    .map(DeviceController::snapshot)
                    .unwrap_or_default();
                if !devices.name.is_empty() {
                    self.local_name.clone_from(&devices.name);
                }
                let d = 1 + devices.peers.len();
                // Measure both tabs together so switching lists keeps the same width.
                let measure = |name: &str, size| {
                    ui.painter()
                        .layout_no_wrap(
                            name.into(),
                            egui::FontId::proportional(size),
                            egui::Color32::PLACEHOLDER,
                        )
                        .size()
                        .x
                };
                let profile = measure(&self.cached_name, 16.) + 74.;
                let rows = std::iter::once(&self.local_name)
                    .chain(devices.peers.values())
                    .chain(contacts.friends.values().map(|f| &f.name))
                    .map(|name| measure(name, 13.) + 120.)
                    .fold(profile, f32::max);
                let width = if self.profile_open || pending > 0 {
                    230.
                } else {
                    rows.ceil().clamp(176., 230.)
                };
                ui.set_width(width);
                // Header and add pane stay fixed. Only the roster below scrolls.
                ui.horizontal(|ui| {
                    ui.heading("Social");
                    if !self.error.is_empty() {
                        ui.colored_label(egui::Color32::LIGHT_RED, "!")
                            .on_hover_text(&self.error);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if mini_icon(ui, "gear", false)
                            .on_hover_text("Network settings")
                            .clicked()
                        {
                            settings = true;
                            self.add_open = false;
                            self.status_open = false;
                            ui.close();
                        }
                        let add = mini_icon(ui, "plus", self.add_open).on_hover_text("Add contact");
                        if add.clicked() && mode != NetworkMode::Disabled {
                            self.status_open = false;
                            self.add_open = !self.add_open;
                            self.add_anchor = add.rect.right_top();
                            self.add_focus = self.add_open;
                            self.error.clear();
                            if self.add_open && mode != NetworkMode::Disabled {
                                self.publish_if_needed();
                            }
                        }
                    });
                });
                self.profile_row(ui, mode);
                ui.horizontal(|ui| {
                    let a = format!(
                        "Friends {f}{}",
                        if self.last_pending.is_some() {
                            " •"
                        } else {
                            ""
                        }
                    );
                    let b = format!(
                        "Devices {d}{}",
                        if self.pending_device.is_some() {
                            " •"
                        } else {
                            ""
                        }
                    );
                    let prev = self.tab;
                    ui.selectable_value(
                        &mut self.tab,
                        Tab::Friends,
                        egui::RichText::new(a).size(15.),
                    );
                    ui.selectable_value(
                        &mut self.tab,
                        Tab::Devices,
                        egui::RichText::new(b).size(15.),
                    );
                    if self.tab != prev {
                        self.add_open = false;
                        self.error.clear();
                    }
                });
                ui.separator();
                if mode == NetworkMode::Disabled && self.tab == Tab::Friends {
                    ui.weak("Offline");
                    return;
                }
                match self.tab {
                    Tab::Friends => self.show_friends(ui),
                    Tab::Devices => self.show_devices(ui, devices),
                }
            });
        if shown.is_none() {
            self.add_open = false;
            self.status_open = false;
        }
        if self.status_open {
            let at = self.status_anchor;
            egui::Window::new("Presence")
                .id(egui::Id::new("buddy-presence-menu"))
                .order(egui::Order::Foreground)
                .title_bar(false)
                .resizable(false)
                .collapsible(false)
                .movable(false)
                .fixed_pos(at + egui::vec2(197., -18.))
                .default_width(105.)
                .frame(theme.social_frame(ui.style()))
                .show(ui.ctx(), |ui| {
                    theme.apply_social(ui);
                    ui.set_width(105.);
                    for (state, color, tip) in [
                        (
                            "Online",
                            egui::Color32::from_rgb(74, 180, 118),
                            "Friends can see you online",
                        ),
                        (
                            "Invisible",
                            egui::Color32::from_gray(136),
                            "Keep the network active; show offline to friends",
                        ),
                        (
                            "Offline",
                            egui::Color32::from_gray(87),
                            "Stop networking and syncing on this device",
                        ),
                    ] {
                        let r = presence_row(ui, state, color, true);
                        if r.on_hover_text(tip).clicked() {
                            if state == "Offline" {
                                self.offline_change = Some(true);
                            } else {
                                self.requested_invisible = Some(state == "Invisible");
                                if mode == NetworkMode::Disabled {
                                    self.offline_change = Some(false);
                                }
                            }
                            self.status_open = false;
                        }
                    }
                });
        }
        if self.add_open {
            let at = self.add_anchor;
            let position = egui::pos2(at.x + 40., (at.y - 115.).max(4.));
            egui::Window::new("Add contact")
                .id(egui::Id::new("buddy-add-contact"))
                .title_bar(false)
                .resizable(false)
                .collapsible(false)
                .movable(false)
                .default_pos(position)
                .fixed_pos(position)
                .default_width(238.)
                .frame(theme.social_frame(ui.style()))
                .show(ui.ctx(), |ui| {
                    theme.apply_social(ui);
                    ui.set_width(238.);
                    ui.horizontal(|ui| {
                        ui.strong(match self.tab {
                            Tab::Friends => "Add friend",
                            Tab::Devices => "Pair device",
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if mini_icon(ui, "close", false)
                                .on_hover_text("Close")
                                .clicked()
                            {
                                self.add_open = false;
                            }
                        });
                    });
                    self.add_contents(ui);
                });
        }
        settings
    }
    pub fn take_network_change(&mut self) -> Option<bool> {
        self.offline_change.take()
    }
    pub fn network_error(&mut self, message: String) {
        self.error = message;
    }
    fn set_steam_sync(&mut self, enabled: bool) {
        self.steam_sync = enabled;
        self.steam_name_seen = None;
        self.steam_name_refresh = Instant::now();
        if let Some(path) = &self.steam_sync_path {
            if let Err(e) = crate::atomic_json(path, &enabled) {
                self.error = e.to_string();
            }
        }
    }
    fn save_profile_name(&mut self) {
        self.set_steam_sync(false);
        let name = self.friend_name.clone();
        let result = if let Some(c) = &self.friends {
            c.rename(name.clone())
        } else if let Some(s) = &self.profile_store {
            s.rename(&name)
        } else {
            Err(anyhow::anyhow!("Profile unavailable"))
        };
        if result.is_ok() && self.friends.is_none() {
            self.cached_name = name;
        }
        self.error = err(result);
        self.profile_open = false;
    }
    fn profile_row(&mut self, ui: &mut egui::Ui, mode: NetworkMode) {
        let name = if self.cached_name.is_empty() {
            "Buddy player".into()
        } else {
            self.cached_name.clone()
        };
        ui.horizontal(|ui| {
            if let Some(texture) = &self.steam_avatar {
                ui.add(
                    egui::Image::new((texture.id(), egui::vec2(34., 34.)))
                        .corner_radius(egui::CornerRadius::same(4)),
                )
                .on_hover_text("Steam profile avatar");
            } else {
                avatar_sized(ui, &name, 34.);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                ui.horizontal(|ui| {
                    if self.profile_open {
                        let edit = ui.add_sized(
                            [(ui.available_width() - 30.).max(40.), 20.],
                            egui::TextEdit::singleline(&mut self.friend_name)
                                .frame(false)
                                .char_limit(64)
                                .font(egui::FontId::proportional(14.)),
                        );
                        if std::mem::take(&mut self.name_focus) {
                            edit.request_focus();
                        }
                        let enter =
                            edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if mini_icon(ui, "check", false)
                            .on_hover_text("Save profile name")
                            .clicked()
                            || enter
                        {
                            self.save_profile_name();
                        }
                    } else {
                        let label = ui
                            .scope(|ui| {
                                ui.set_max_width((ui.available_width() - 30.).max(40.));
                                ui.add(
                                    egui::Label::new(egui::RichText::new(&name).strong().size(16.))
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                )
                            })
                            .inner;
                        if label.on_hover_text("Edit identity name").clicked() {
                            self.friend_name = name.clone();
                            self.profile_open = true;
                            self.name_focus = true;
                        }
                        if steam_toggle(ui, self.steam_sync)
                            .on_hover_text(if self.steam_sync {
                                "Steam name sync enabled"
                            } else {
                                "Sync identity name with Steam"
                            })
                            .clicked()
                        {
                            self.set_steam_sync(!self.steam_sync);
                        }
                    }
                });
                let (state, color) = if mode == NetworkMode::Disabled {
                    ("Offline", egui::Color32::from_gray(87))
                } else if self.last_invisible {
                    ("Invisible", egui::Color32::from_gray(136))
                } else {
                    ("Online", egui::Color32::from_rgb(74, 180, 118))
                };
                let r = presence_row(ui, state, color, false).on_hover_text("Change presence");
                if r.clicked() {
                    self.status_open = !self.status_open;
                    self.add_open = false;
                    self.status_anchor = r.rect.left_bottom();
                }
            });
        });
    }
    fn publish_if_needed(&mut self) {
        match self.tab {
            Tab::Friends => {
                if let Some(c) = &self.friends {
                    let s = c.snapshot();
                    if !s.busy && !s.invite.as_ref().is_some_and(Published::valid) {
                        self.error = err(c.publish());
                    }
                }
            }
            Tab::Devices => {
                if let Some(c) = &self.devices {
                    let s = c.snapshot();
                    if s.ready && !s.busy && !s.invite.as_ref().is_some_and(Published::valid) {
                        self.error = err(c.send(DeviceCommand::Invite));
                    }
                }
            }
        }
    }
    fn add_contents(&mut self, ui: &mut egui::Ui) {
        let focus = std::mem::take(&mut self.add_focus);
        if self.chat.hint.is_some() {
            ui.weak("↑ ↓ Letter    → Next    ← Delete");
        }
        match self.tab {
            Tab::Friends => {
                if let Some(c) = &self.friends {
                    let s = c.snapshot();
                    invite_row(
                        ui,
                        s.invite.as_ref(),
                        s.busy,
                        || c.publish(),
                        &mut self.error,
                        &s.status,
                    );
                    ui.separator();
                    ui.weak("Friend code");
                    ui.horizontal(|ui| {
                        let enter = code_edit(ui, &mut self.friend_code, focus);
                        let ready = !s.busy && invites::normalize(&self.friend_code).is_ok();
                        if ui
                            .add_enabled_ui(ready, |ui| mini_icon(ui, "check", false))
                            .inner
                            .clicked()
                            || (ready && enter)
                        {
                            self.error = err(c.submit(self.friend_code.clone()));
                        }
                    });
                } else {
                    ui.spinner();
                }
            }
            Tab::Devices => {
                if let Some(c) = &self.devices {
                    let s = c.snapshot();
                    invite_row(
                        ui,
                        s.invite.as_ref(),
                        s.busy || !s.ready,
                        || c.send(DeviceCommand::Invite),
                        &mut self.error,
                        &s.message,
                    );
                    ui.separator();
                    ui.weak("Your devices share friends, runs and game settings.");
                    ui.weak("Your other device code");
                    ui.horizontal(|ui| {
                        let enter = code_edit(ui, &mut self.device_code, focus);
                        let ready =
                            s.ready && !s.busy && invites::normalize(&self.device_code).is_ok();
                        if ui
                            .add_enabled_ui(ready, |ui| mini_icon(ui, "check", false))
                            .inner
                            .clicked()
                            || (ready && enter)
                        {
                            self.error = err(c.send(DeviceCommand::Pair(self.device_code.clone())));
                        }
                    });
                } else {
                    ui.weak("Device service unavailable");
                }
            }
        };
    }
    fn show_friends(&mut self, ui: &mut egui::Ui) {
        let Some(c) = &self.friends else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Connecting…");
            });
            return;
        };
        let s = c.snapshot();
        roster(
            ui,
            "friends-list",
            s.friends.is_empty() && s.incoming.is_none(),
            "No friends",
            |ui| {
                if let Some(req) = s.incoming {
                    ui.group(|ui| {
                        ui.strong(&req.name)
                            .on_hover_text("Incoming friend request");
                        ui.horizontal(|ui| {
                            if ui.small_button("Accept").clicked() {
                                self.error = err(c.answer(req.clone(), true));
                            }
                            if ui.small_button("Decline").clicked() {
                                self.error = err(c.answer(req, false));
                            }
                        });
                    });
                }

                let mut friends: Vec<_> = s.friends.into_iter().collect();
                friends.sort_by(|(ai, a), (bi, b)| {
                    (!s.online.contains(ai), a.name.to_lowercase(), ai).cmp(&(
                        !s.online.contains(bi),
                        b.name.to_lowercase(),
                        bi,
                    ))
                });
                let mut last = None;
                for (id, friend) in friends {
                    let online = s.online.contains(&id);
                    if last != Some(online) {
                        ui.label(
                            egui::RichText::new(if online { "ONLINE" } else { "OFFLINE" })
                                .size(10.)
                                .weak(),
                        );
                        last = Some(online);
                    }
                    ui.horizontal(|ui| {
                        let (bar, _) =
                            ui.allocate_exact_size(egui::vec2(2., 23.), egui::Sense::hover());
                        ui.painter().rect_filled(
                            bar,
                            1.,
                            if online {
                                egui::Color32::from_rgb(74, 180, 118)
                            } else {
                                ui.visuals().widgets.inactive.bg_fill
                            },
                        );
                        avatar(ui, &friend.name);
                        if ui
                            .add_sized(
                                [(ui.available_width() - 84.).max(36.), 23.],
                                egui::Label::new(&friend.name)
                                    .truncate()
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text("Open chat")
                            .clicked()
                        {
                            self.chat.open(id.clone(), friend.name.clone());
                            ui.close();
                        }
                        let (badge, response) =
                            ui.allocate_exact_size(egui::vec2(20., 22.), egui::Sense::click());
                        let count = self.chat.unread_for(&id);
                        if count > 0 {
                            paint_badge(ui, badge.center(), count);
                            if response.on_hover_text(format!("{count} unread")).clicked() {
                                self.chat.open(id.clone(), friend.name.clone());
                                ui.close();
                            }
                        }
                        if self.remove_friend.as_ref() == Some(&id) {
                            if mini_icon(ui, "check", false)
                                .on_hover_text("Confirm removal")
                                .clicked()
                            {
                                self.error = err(c.forget(id.clone()));
                                self.remove_friend = None;
                            }
                            if mini_icon(ui, "close", false)
                                .on_hover_text("Cancel")
                                .clicked()
                            {
                                self.remove_friend = None;
                            }
                        } else {
                            if mini_icon(ui, "chat", false)
                                .on_hover_text("Open chat")
                                .clicked()
                            {
                                self.chat.open(id.clone(), friend.name.clone());
                                ui.close();
                            }
                            if mini_icon(ui, "close", false)
                                .on_hover_text("Remove friend")
                                .clicked()
                            {
                                self.remove_friend = Some(id.clone());
                            }
                        }
                    });
                }
            },
        );
    }
    fn show_devices(&mut self, ui: &mut egui::Ui, s: Devices) {
        roster(ui, "device-list", false, "", |ui| {
            device_row(ui, &self.local_name, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new("This device").weak().size(12.)).extend(),
                );
            });
            let Some(c) = &self.devices else { return };
            if let Some(req) = s.pending {
                ui.group(|ui| {
                    ui.strong(&req.name);
                    ui.weak("Only pair your own devices. They can see friends, read runs and change settings.");
                    ui.horizontal(|ui| {
                        if ui.small_button("Accept").clicked() {
                            self.error = err(c.send(DeviceCommand::Answer(req.clone(), true)));
                        }
                        if ui.small_button("Decline").clicked() {
                            self.error = err(c.send(DeviceCommand::Answer(req, false)));
                        }
                    });
                });
            }

            for (id, name) in s.peers {
                device_row(ui, &name, |ui| {
                    if self.remove_device.as_ref() == Some(&id) {
                        if ui
                            .small_button("✓")
                            .on_hover_text("Confirm revoke")
                            .clicked()
                        {
                            self.error = err(c.send(DeviceCommand::Forget(id.clone())));
                            self.remove_device = None;
                        }
                        if ui.small_button("×").on_hover_text("Cancel").clicked() {
                            self.remove_device = None;
                        }
                    } else if ui
                        .small_button("×")
                        .on_hover_text("Revoke device access")
                        .clicked()
                    {
                        self.remove_device = Some(id.clone());
                    }
                });
            }
        });
    }
}

fn device_row(ui: &mut egui::Ui, name: &str, trailing: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        avatar(ui, name);
        ui.allocate_ui_with_layout(
            egui::vec2((ui.available_width() - 74.).max(30.), 23.),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(egui::Label::new(name).truncate())
                    .on_hover_text(name);
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), trailing);
    });
}

fn social_button(ui: &mut egui::Ui, badge: bool) -> egui::Response {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let label = ui
        .painter()
        .layout_no_wrap("Social".into(), font, egui::Color32::PLACEHOLDER);
    let margin = if badge { 24. } else { 7. };
    let size = egui::vec2(23. + label.size().x + margin, 18.);
    let r = ui.add_sized(size, egui::Button::new(""));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, r.enabled(), "Social"));
    let p = ui.painter();
    let color = ui.style().interact(&r).fg_stroke.color;
    let c = r.rect.left_center() + egui::vec2(11., 0.);
    let stroke = egui::Stroke::new(1.25_f32, color);
    for (x, y, radius) in [(-2., -3., 2.2), (3.5, -2., 1.7)] {
        p.circle_stroke(c + egui::vec2(x, y), radius, stroke);
    }
    for (x, y, w) in [(-2., 4.5, 4.), (4.5, 4.5, 1.8)] {
        let points = [
            (-w, 0.),
            (-w * 0.8, -2.4),
            (0., -3.1),
            (w * 0.8, -2.4),
            (w, 0.),
        ];
        p.add(egui::Shape::line(
            points
                .into_iter()
                .map(|(a, b)| c + egui::vec2(x + a, y + b))
                .collect(),
            stroke,
        ));
    }
    p.galley(
        r.rect.left_center() + egui::vec2(23., -label.size().y / 2.),
        label,
        color,
    );
    r
}

fn err(result: anyhow::Result<()>) -> String {
    result.err().map(|e| e.to_string()).unwrap_or_default()
}
fn roster(
    ui: &mut egui::Ui,
    id: &str,
    empty: bool,
    caption: &str,
    draw: impl FnOnce(&mut egui::Ui),
) {
    // Fixed header and action areas are deliberately outside this scroll view.
    let max_height = (ui.ctx().content_rect().height() - 190.).clamp(72., 214.);
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if empty {
                ui.add_space(3.);
                ui.weak(caption);
                ui.add_space(3.);
            } else {
                draw(ui);
            }
        });
}
fn avatar(ui: &mut egui::Ui, name: &str) {
    avatar_sized(ui, name, 23.);
}
fn avatar_sized(ui: &mut egui::Ui, name: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let fill = ui.visuals().widgets.inactive.bg_fill;
    let stroke = ui.visuals().widgets.inactive.bg_stroke;
    ui.painter()
        .circle(rect.center(), size / 2. - 1., fill, stroke);
    let initial = name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .collect::<String>();
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial,
        egui::FontId::proportional(size * 0.48),
        ui.visuals().text_color(),
    );
}
fn invite_row(
    ui: &mut egui::Ui,
    invite: Option<&Published>,
    busy: bool,
    create: impl FnOnce() -> anyhow::Result<()>,
    error: &mut String,
    status: &str,
) {
    ui.horizontal(|ui| {
        ui.weak("My code");
        if let Some(v) = invite.filter(|v| v.valid()) {
            ui.monospace(&v.code);
            if ui
                .small_button("Copy")
                .on_hover_text(format!(
                    "Expires in {}s",
                    v.expires.saturating_sub(invites::now())
                ))
                .clicked()
            {
                ui.ctx().copy_text(v.code.clone());
            }
            let (r, response) = ui.allocate_exact_size(egui::vec2(15., 18.), egui::Sense::hover());
            let c = r.center();
            let stroke = egui::Stroke::new(1.7_f32, egui::Color32::from_rgb(74, 180, 118));
            ui.painter()
                .line_segment([c + egui::vec2(-4., 0.), c + egui::vec2(-1., 3.)], stroke);
            ui.painter()
                .line_segment([c + egui::vec2(-1., 3.), c + egui::vec2(5., -4.)], stroke);
            response.on_hover_text(status);
        } else if busy {
            ui.add_space(15.);
            ui.add(egui::Spinner::new().size(13.)).on_hover_text(status);
        } else if ui
            .small_button("Retry")
            .on_hover_text(if error.is_empty() {
                status
            } else {
                error.as_str()
            })
            .clicked()
        {
            *error = err(create());
        }
    });
}
fn formatted_code(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if clean.len() > 4 {
        format!("{}-{}", &clean[..4], &clean[4..])
    } else {
        clean
    }
}
fn paint_badge(ui: &egui::Ui, position: egui::Pos2, count: usize) {
    let label = if count > 99 {
        "99+".into()
    } else {
        count.to_string()
    };
    let width = if count > 9 { 19. } else { 14. };
    let rect = egui::Rect::from_center_size(position, egui::vec2(width, 13.));
    ui.painter()
        .rect_filled(rect, 6., egui::Color32::from_rgb(185, 52, 62));
    ui.painter().text(
        position,
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(9.),
        egui::Color32::WHITE,
    );
}
fn presence_row(
    ui: &mut egui::Ui,
    label: &str,
    color: egui::Color32,
    menu: bool,
) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(
        egui::vec2(if menu { 105. } else { 75. }, if menu { 20. } else { 14. }),
        egui::Sense::click(),
    );
    let p = ui.painter();
    if r.hovered() {
        p.rect_filled(rect, 3., ui.visuals().widgets.hovered.bg_fill);
    }
    p.circle_filled(egui::pos2(rect.left() + 5., rect.center().y), 3., color);
    p.text(
        egui::pos2(rect.left() + 13., rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(11.),
        ui.visuals().text_color(),
    );
    if !menu {
        let c = egui::pos2(rect.right() - 5., rect.center().y);
        let stroke = egui::Stroke::new(1.1_f32, ui.visuals().weak_text_color());
        p.line_segment([c + egui::vec2(-3., -1.), c + egui::vec2(0., 2.)], stroke);
        p.line_segment([c + egui::vec2(0., 2.), c + egui::vec2(3., -1.)], stroke);
    }
    r
}
fn steam_toggle(ui: &mut egui::Ui, on: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(17., 17.), egui::Sense::click());
    let p = ui.painter();
    let c = rect.center();
    let color = if on {
        egui::Color32::from_rgb(74, 180, 118)
    } else {
        ui.visuals().weak_text_color()
    };
    if r.hovered() {
        p.rect_filled(rect, 3., ui.visuals().widgets.hovered.bg_fill);
    }
    let stroke = egui::Stroke::new(1.3_f32, color);
    p.circle_stroke(c, 7., stroke);
    let pivot = c + egui::vec2(2.6, -2.5);
    let joint = c + egui::vec2(-2.2, 2.1);
    p.circle_stroke(pivot, 2.5, stroke);
    p.circle_stroke(joint, 1.8, stroke);
    p.line_segment(
        [pivot + egui::vec2(-1.6, 1.8), joint + egui::vec2(1.2, -1.3)],
        stroke,
    );
    p.line_segment([joint, c + egui::vec2(-6.3, 0.)], stroke);
    r
}
fn code_step(chars: &mut String, key: egui::Key) {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    match key {
        egui::Key::ArrowLeft => {
            chars.pop();
        }
        egui::Key::ArrowRight if chars.len() < 8 => chars.push('A'),
        egui::Key::ArrowUp | egui::Key::ArrowDown => {
            let Some(ch) = chars.pop() else {
                chars.push('A');
                return;
            };
            let pos = alphabet
                .iter()
                .position(|c| *c == ch as u8)
                .unwrap_or_default();
            let step = if key == egui::Key::ArrowUp {
                1
            } else {
                alphabet.len() - 1
            };
            chars.push(alphabet[(pos + step) % alphabet.len()] as char);
        }
        _ => (),
    }
}
#[test]
fn controller_can_build_and_correct_invitation() {
    use egui::Key::*;
    let mut code = String::new();
    for key in [
        ArrowRight, ArrowDown, ArrowRight, ArrowUp, ArrowLeft, ArrowRight,
    ] {
        code_step(&mut code, key);
    }
    assert_eq!(code, "9A");
    for _ in 0..10 {
        code_step(&mut code, ArrowRight);
    }
    assert_eq!(code.len(), 8);
}
fn code_edit(ui: &mut egui::Ui, code: &mut String, focus: bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(194., 28.), egui::Sense::click());
    if r.clicked() || focus {
        r.request_focus();
    }
    let mut chars: String = code.chars().filter(char::is_ascii_alphanumeric).collect();
    let mut enter = false;
    if r.has_focus() {
        ui.ctx()
            .data_mut(|d| d.insert_temp(egui::Id::new("buddy-code-input"), true));
        let events = ui.input(|i| i.events.clone());
        for e in events {
            match e {
                egui::Event::Key {
                    key, pressed: true, ..
                } if matches!(
                    key,
                    egui::Key::ArrowUp
                        | egui::Key::ArrowDown
                        | egui::Key::ArrowLeft
                        | egui::Key::ArrowRight
                ) =>
                {
                    code_step(&mut chars, key);
                }
                egui::Event::Text(v) => chars.extend(
                    v.chars()
                        .filter(char::is_ascii_alphanumeric)
                        .map(|c| c.to_ascii_uppercase())
                        .take(8usize.saturating_sub(chars.len())),
                ),
                egui::Event::Paste(v) => {
                    chars = v
                        .chars()
                        .filter(char::is_ascii_alphanumeric)
                        .map(|c| c.to_ascii_uppercase())
                        .take(8)
                        .collect();
                }
                egui::Event::Key {
                    key: egui::Key::Backspace,
                    pressed: true,
                    ..
                } => {
                    chars.pop();
                }
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    ..
                } => enter = true,
                egui::Event::Key {
                    key: egui::Key::A,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.command => chars.clear(),
                _ => {}
            }
        }
    }
    *code = formatted_code(&chars);
    let p = ui.painter();
    let color = ui.visuals().text_color();
    let weak = ui.visuals().weak_text_color();
    let v: Vec<_> = chars.chars().collect();
    for i in 0..8 {
        let x = rect.left() + 10. + i as f32 * 23. + if i >= 4 { 10. } else { 0. };
        let active = r.has_focus() && i == v.len();
        let fill = if active {
            ui.visuals().selection.stroke.color
        } else {
            weak
        };
        p.line_segment(
            [
                egui::pos2(x - 8., rect.bottom() - 3.),
                egui::pos2(x + 8., rect.bottom() - 3.),
            ],
            egui::Stroke::new(if active { 2.0_f32 } else { 1.0_f32 }, fill),
        );
        if let Some(c) = v.get(i) {
            p.text(
                egui::pos2(x, rect.center().y - 1.),
                egui::Align2::CENTER_CENTER,
                c,
                egui::FontId::monospace(15.),
                color,
            );
        }
    }
    p.text(
        egui::pos2(rect.left() + 96., rect.center().y),
        egui::Align2::CENTER_CENTER,
        "-",
        egui::FontId::monospace(13.),
        weak,
    );
    enter
}
fn mini_icon(ui: &mut egui::Ui, icon: &str, selected: bool) -> egui::Response {
    let r = ui.add(
        egui::Button::new("")
            .selected(selected)
            .min_size(egui::vec2(24., 22.)),
    );
    let color = ui.style().interact(&r).fg_stroke.color;
    let c = r.rect.center();
    let p = ui.painter();
    let stroke = egui::Stroke::new(1.5_f32, color);
    let line = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([c + egui::vec2(a.0, a.1), c + egui::vec2(b.0, b.1)], stroke);
    };
    match icon {
        "plus" => {
            line((-5., 0.), (5., 0.));
            line((0., -5.), (0., 5.));
        }
        "check" => {
            line((-5., 0.), (-1., 4.));
            line((-1., 4.), (6., -4.));
        }
        "close" => {
            line((-4., -4.), (4., 4.));
            line((-4., 4.), (4., -4.));
        }
        "chat" => {
            line((-6., -4.), (6., -4.));
            line((6., -4.), (6., 3.));
            line((6., 3.), (0., 3.));
            line((0., 3.), (-4., 6.));
            line((-4., 6.), (-4., 3.));
            line((-4., 3.), (-6., 3.));
            line((-6., 3.), (-6., -4.));
        }
        "pencil" => {
            line((-5., 5.), (4., -4.));
            line((-5., 5.), (-2., 5.));
            line((-5., 5.), (-5., 2.));
            line((-2., 5.), (6., -3.));
            line((4., -4.), (6., -3.));
        }
        _ => {
            p.circle_stroke(c, 4.5, stroke);
            p.circle_stroke(c, 1.8, stroke);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.;
                let d = egui::vec2(a.cos(), a.sin());
                p.line_segment([c + d * 4.5, c + d * 6.4], stroke);
            }
        }
    }
    r
}
#[test]
fn eight_character_code_entry() {
    assert_eq!(formatted_code(" abcd efgh "), "ABCD-EFGH");
    assert_eq!(formatted_code("ab-c"), "ABC");
    assert_eq!(formatted_code("abcd-efghxyz"), "ABCD-EFGH");
    assert!(invites::normalize(&formatted_code("ab")).is_err());
}

#[test]
fn devices_menu_counts_the_local_row_but_only_peers_have_remove_actions() {
    let ctx = egui::Context::default();
    let (tx, _rx) = mpsc::channel(1);
    let mut social = Social {
        tab: Tab::Devices,
        auto_open: true,
        devices: Some(DeviceController {
            plugin: "fixture".into(),
            tx,
            state: Arc::new(Mutex::new(Devices {
                name: "Laptop".into(),
                peers: [
                    ("peer-a".into(), "Desktop".into()),
                    ("peer-b".into(), "Handheld".into()),
                ]
                .into(),
                ..Devices::default()
            })),
        }),
        ..Default::default()
    };
    let mut layout = Vec::new();
    for _ in 0..4 {
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760., 520.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::TopBottomPanel::bottom("footer").show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        social.footer(ui, &Theme::default(), NetworkMode::Standalone);
                    });
                });
            },
        );
        layout = out
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.pos, t.galley.size())),
                _ => None,
            })
            .collect();
    }
    let pos = |text: &str| {
        layout
            .iter()
            .find(|t| t.0 == text)
            .unwrap_or_else(|| panic!("Missing {text} in {layout:?}"))
            .1
    };
    assert_eq!(pos("Devices 3").y, pos("Friends 0").y);
    assert!(pos("Laptop").y < pos("Desktop").y);
    assert!(pos("This device").x > pos("Laptop").x);
    assert_eq!(pos("Desktop").x, pos("Handheld").x);
    let removes: Vec<_> = layout.iter().filter(|t| t.0 == "×").collect();
    assert_eq!(removes.len(), 2);
    assert!(removes.iter().all(|t| t.1.y > pos("This device").y + 10.));
}
