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
pub(crate) mod drawer;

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
    last_pending: Option<String>,
    pending_device: Option<String>,
    auto_open: bool,
    drawer: drawer::Drawer,
    pub shoulders: Option<(&'static str, &'static str)>,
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
            last_pending: None,
            pending_device: None,
            auto_open: false,
            drawer: Default::default(),
            shoulders: None,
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
        let was_chat = self.chat.modal();
        let open = self
            .chat
            .show(ctx, root, self.friends.as_ref(), theme, installed);
        if was_chat && !self.chat.modal() {
            self.drawer.open = true;
            self.drawer.returning = true;
            ctx.request_repaint();
        }
        open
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
            self.toggle();
            if total > 0 {
                self.tab = Tab::Friends;
            }
        }
        self.drawer_ui(ui.ctx(), theme, mode)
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
            ui.weak("Up/down Letter    Right Next    Left Delete");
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
    people_icon(p, c, color, 1.);
    p.galley(
        r.rect.left_center() + egui::vec2(23., -label.size().y / 2.),
        label,
        color,
    );
    r
}

fn people_icon(p: &egui::Painter, c: egui::Pos2, color: egui::Color32, scale: f32) {
    let stroke = egui::Stroke::new(1.25_f32 * scale, color);
    for (x, y, radius) in [(-2., -3., 2.2), (3.5, -2., 1.7)] {
        p.circle_stroke(c + egui::vec2(x, y) * scale, radius * scale, stroke);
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
                .map(|(a, b)| c + egui::vec2(x + a, y + b) * scale)
                .collect(),
            stroke,
        ));
    }
}

fn err(result: anyhow::Result<()>) -> String {
    result.err().map(|e| e.to_string()).unwrap_or_default()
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
            .min_size(egui::vec2(36., 36.)),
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
    assert!(pos("This device").y > pos("Laptop").y);
    assert_eq!(pos("Desktop").x, pos("Handheld").x);
    assert!(!layout.iter().any(|t| t.0.contains("Forget")));
}
