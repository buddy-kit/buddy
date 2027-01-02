//! Host-owned social UI. Plugins supply theme tokens and game endpoint mappings,
//! never their own friend/device management layout.
use crate::{plugins, theme::Theme};
use buddy_net::{
    invites::{self, Published, Scope},
    replica::{DevicePairing, DeviceStore, PairRequest},
    social::{Controller, Store, SubmissionProgress},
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
pub(crate) mod icons;

#[derive(Clone, Copy, Default)]
struct DeviceHint {
    kind: buddy_widgets::connections::Device,
    online: Option<bool>,
}
impl DeviceHint {
    fn read(store: &DeviceStore, id: &str) -> Self {
        let Some((kind, age)) = store.observed_device(id) else {
            return Self::default();
        };
        Self {
            kind: serde_json::from_value(serde_json::Value::String(kind)).unwrap_or_default(),
            online: Some(age < Duration::from_secs(24)),
        }
    }
    fn status(self) -> &'static str {
        match self.online {
            Some(true) => "Online",
            Some(false) => "Offline",
            None => "Paired",
        }
    }
}

#[derive(Clone, Default)]
struct Devices {
    name: String,
    peers: BTreeMap<String, String>,
    hints: BTreeMap<String, DeviceHint>,
    invite: Option<Published>,
    pending: Option<PairRequest>,
    message: String,
    publishing: bool,
    visible: bool,
    busy: bool,
}
impl Devices {
    fn can_pair(&self, code: &str) -> bool {
        !self.busy && self.pending.is_none() && invites::normalize(code).is_ok()
    }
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
    registry: DeviceStore,
    tx: mpsc::Sender<DeviceCommand>,
    state: Arc<Mutex<Devices>>,
}
impl DeviceController {
    fn start(root: &Path) -> anyhow::Result<Self> {
        let store_root = root.join("devices");
        let store = DeviceStore::at(store_root.clone());
        let registry = store.clone();
        let (tx, mut commands) = mpsc::channel(16);
        let state = Arc::new(Mutex::new(Devices::default()));
        let output = state.clone();
        std::thread::Builder::new().name("buddy-device-ui".into()).spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                Ok(rt) => rt,
                Err(e) => { output.lock().unwrap().message = e.to_string(); return; }
            };
            rt.block_on(async move {
                let mut jobs = tokio::task::JoinSet::new();
                let mut session = DevicePairing::new(store.clone());
                let mut grace = None::<Instant>;
                let mut tick = tokio::time::interval(Duration::from_millis(450));
                loop {
                    tokio::select! {
                        _ = tick.tick() => {
                            let pending = session.pending();
                            let mut hints=BTreeMap::new();
                            let peers = store.trusted_devices().unwrap_or_default().into_iter()
                                .map(|id| {
                                    let label = std::fs::read_to_string(store_root.join("names").join(&id))
                                        .ok().and_then(|v| buddy_net::device_identity::normalize(&v).ok())
                                        .unwrap_or_else(|| format!("Device {}", short(&id)));
                                    hints.insert(id.clone(),DeviceHint::read(&store,&id));
                                    let label=store.alias(&id).unwrap_or(label);
                                    (id,label)
                                }).collect();
                            let mut state = output.lock().unwrap();
                            state.name = store.name();
                            state.peers = peers;
                            state.hints = hints;
                            state.pending = pending;
                            let expired = state.invite.as_ref().is_some_and(|v| !v.valid());
                            if !state.busy && state.pending.is_none() &&
                                (expired || (!state.visible && (state.publishing || state.invite.is_some()))) {
                                jobs = tokio::task::JoinSet::new();
                                state.publishing = false;
                                state.invite = None;
                                session = DevicePairing::new(store.clone());
                            }
                            if grace.is_some_and(|t| t.elapsed() >= Duration::from_secs(5)) && state.invite.is_none()
                                && !state.publishing && !state.busy {
                                grace = None;
                                session = DevicePairing::new(store.clone());
                            }
                        }
                        cmd = commands.recv() => {
                            let Some(cmd) = cmd else {break};
                            let c = session.clone();
                            let store = store.clone();
                            let mut state = output.lock().unwrap();
                            if state.busy { continue; }
                            match cmd {
                                DeviceCommand::Invite => {
                                    if state.publishing || state.pending.is_some() { continue; }
                                    state.visible = true;
                                    state.publishing = true;
                                    state.message.clear();
                                    jobs.spawn(async move { DeviceEvent::Invite(c.invite().await) });
                                }
                                DeviceCommand::Pair(code) => {
                                    if !state.can_pair(&code) { continue; }
                                    // A remote code is enough. Never wait for our own publication.
                                    jobs = tokio::task::JoinSet::new();
                                    state.publishing = false;
                                    state.busy = true;
                                    state.invite = None;
                                    state.message = "Connecting… Confirm on the other device.".into();
                                    jobs.spawn(async move {
                                        let result = async {
                                            let id = invites::resolve(Scope::Device, &code).await?;
                                            Ok(if c.pair(&id, &code, &store.name()).await? {"Device paired".into()} else {"Pair request declined".into()})
                                        }.await;
                                        DeviceEvent::Done(result)
                                    });
                                }
                                DeviceCommand::Answer(req, accept) => {
                                    state.message = match c.answer(&req, accept) {
                                        Ok(()) => if accept {"Approved".into()} else {"Declined".into()},
                                        Err(e) => e.to_string(),
                                    };
                                    state.invite = None;
                                    grace = Some(Instant::now());
                                }
                                DeviceCommand::Forget(id) => {
                                    state.message = match store.forget(&id) {
                                        Ok(()) => "Device access revoked".into(),
                                        Err(e) => e.to_string(),
                                    };
                                }
                            }
                        }
                        Some(event) = jobs.join_next() => {
                            let mut s = output.lock().unwrap();
                            s.busy = false;
                            s.publishing = false;
                            match event {
                                Ok(DeviceEvent::Invite(Ok(invite))) => {s.invite=Some(invite); s.message.clear();}
                                Ok(DeviceEvent::Invite(Err(e))) => s.message = e.to_string(),
                                result => {
                                    session = DevicePairing::new(store.clone());
                                    s.message = match result {
                                        Ok(DeviceEvent::Done(Ok(msg))) => msg,
                                        Ok(DeviceEvent::Done(Err(e))) => e.to_string(),
                                        _ => "Pairing interrupted. Retry.".into(),
                                    };
                                }
                            }
                        }
                    }
                }
            });
        })?;
        Ok(Self {
            registry,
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
struct FriendSubmission {
    events: std::sync::mpsc::Receiver<SubmissionProgress>,
    stage: SubmissionProgress,
}
impl FriendSubmission {
    fn poll(&mut self) {
        while !matches!(self.stage, SubmissionProgress::Complete(_)) {
            match self.events.try_recv() {
                Ok(stage) => self.stage = stage,
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.stage =
                        SubmissionProgress::Complete(Err("Friend request interrupted.".into()));
                }
            }
        }
    }
    fn label(&self) -> &'static str {
        match self.stage {
            SubmissionProgress::Resolving => "Finding friend...",
            SubmissionProgress::Contacting => "Contacting friend...",
            SubmissionProgress::AwaitingAcceptance => "Awaiting acceptance...",
            SubmissionProgress::Complete(_) => "Updating friends...",
        }
    }
}
pub struct Social {
    pub mouse: bool,
    pub picker: Option<usize>,
    pub extra: Option<egui::TextureId>,
    pub glyphs: Option<egui::TextureId>,
    friends: Option<Controller>,
    stopping: Option<std::thread::JoinHandle<()>>,
    devices: Option<DeviceController>,
    retry: Instant,
    next_poll: Instant,
    error: String,
    tab: Tab,
    friend_code: String,
    friend_submission: Option<FriendSubmission>,
    device_code: String,
    friend_name: String,
    last_pending: Option<String>,
    pending_device: Option<String>,
    auto_open: bool,
    drawer: drawer::Drawer,
    pub device: Option<crate::pad::Device>,
    add_focus: bool,
    invite_pending: bool,
    profile_open: bool,
    name_focus: bool,
    portraits: BTreeMap<String, egui::TextureHandle>,
    synced_portraits: BTreeMap<String, String>,
    portraits_refresh: Instant,
    steam_avatar: Option<egui::TextureHandle>,
    steam_avatar_digest: Option<String>,
    avatar_refresh: Instant,
    profile_store: Option<Store>,
    cached_name: String,
    local_name: String,
    local_store: Option<DeviceStore>,
    steam_sync_path: Option<std::path::PathBuf>,
    steam_sync: bool,
    steam_name_seen: Option<String>,
    steam_name_refresh: Instant,
    offline_change: Option<bool>,
    requested_invisible: Option<bool>,
    visibility_sent: Option<Instant>,
    last_invisible: bool,
    chat: crate::chat_ui::ChatUi,
}
impl Default for Social {
    fn default() -> Self {
        Self {
            friends: None,
            stopping: None,
            devices: None,
            retry: Instant::now(),
            next_poll: Instant::now(),
            error: String::new(),
            tab: Tab::Friends,
            friend_code: String::new(),
            friend_submission: None,
            device_code: String::new(),
            mouse: false,
            picker: None,
            extra: None,
            glyphs: None,
            friend_name: String::new(),
            last_pending: None,
            pending_device: None,
            auto_open: false,
            drawer: Default::default(),
            device: None,
            add_focus: false,
            invite_pending: false,
            profile_open: false,
            name_focus: false,
            portraits: Default::default(),
            synced_portraits: Default::default(),
            portraits_refresh: Instant::now(),
            steam_avatar: None,
            steam_avatar_digest: None,
            avatar_refresh: Instant::now(),
            profile_store: None,
            cached_name: String::new(),
            local_store: None,
            local_name: buddy_net::device_identity::default_name(),
            steam_sync_path: None,
            steam_sync: false,
            steam_name_seen: None,
            steam_name_refresh: Instant::now(),
            offline_change: None,
            requested_invisible: None,
            visibility_sent: None,
            last_invisible: false,
            chat: Default::default(),
        }
    }
}
impl Social {
    fn worker_stopped(&mut self) -> bool {
        if self
            .stopping
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return false;
        }
        self.stopping = None;
        true
    }

    fn invisible(&self) -> bool {
        self.requested_invisible.unwrap_or(self.last_invisible)
    }

    pub fn update(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        mode: NetworkMode,
    ) {
        if self.profile_store.is_none() {
            let store = Store::at(root.join("social"));
            let name = crate::steam_profile::display_name()
                .unwrap_or_else(buddy_net::device_identity::default_name);
            let _ = store.adopt_name(&name);
            self.cached_name = store.name();
            let devices = DeviceStore::at(root.join("devices"));
            self.local_name = devices.name();
            self.local_store = Some(devices);
            // Local overrides are keyed by identity, never by a mutable display name.
            for id in store.friends().unwrap_or_default().keys() {
                if id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
                    let path = root.join("portraits").join(format!("{id}.png"));
                    if path
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file() && m.len() <= 256 * 1024)
                        && let Ok(data) = std::fs::read(path)
                        && let Some(image) = crate::steam_profile::decode_avatar(&data)
                    {
                        self.portraits.insert(
                            id.clone(),
                            ctx.load_texture("contact", image, Default::default()),
                        );
                    }
                }
            }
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
            if let Some(store) = &self.profile_store
                && let Some(image) = crate::steam_profile::avatar()
                && let Some(avatar) = crate::steam_profile::network_avatar(&image)
            {
                let _ = store.set_avatar(&avatar);
            }
        }
        if Instant::now() >= self.portraits_refresh {
            self.portraits_refresh = Instant::now() + Duration::from_secs(1);
            self.refresh_portraits(ctx);
        }
        if mode == NetworkMode::Disabled {
            if let Some(controller) = self.friends.take() {
                self.stopping = controller.shutdown();
                self.retry = Instant::now();
            }
            self.visibility_sent = None;
            self.requested_invisible = None;
            self.devices = None;
            self.last_pending = None;
            self.pending_device = None;
            if self.friend_submission.take().is_some() {
                self.error = "Friend request interrupted: offline".into();
            }
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let now = Instant::now();
        if now < self.next_poll {
            return;
        }
        self.next_poll = now + Duration::from_millis(250);
        if self.friends.is_none() && now >= self.retry && self.worker_stopped() {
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
            if let Some(invisible) = self.requested_invisible {
                if let Some(sent) = self.visibility_sent {
                    if profile.invisible == invisible || sent.elapsed() >= Duration::from_secs(10) {
                        self.requested_invisible = None;
                        self.visibility_sent = None;
                    }
                } else {
                    match c.set_invisible(invisible) {
                        Ok(()) => self.visibility_sent = Some(now),
                        Err(e) => {
                            self.requested_invisible = None;
                            self.error = e.to_string();
                        }
                    }
                }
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
        if let Some(submission) = &mut self.friend_submission {
            submission.poll();
            let result = match &submission.stage {
                SubmissionProgress::Complete(Err(e)) => Some(Err(e.clone())),
                SubmissionProgress::Complete(Ok(id))
                    if self
                        .friends
                        .as_ref()
                        .is_some_and(|c| c.snapshot().friends.contains_key(id)) =>
                {
                    Some(Ok(id.clone()))
                }
                _ => None,
            };
            if let Some(result) = result {
                self.friend_submission = None;
                match result {
                    Ok(id) => {
                        self.friend_code.clear();
                        self.show_new_friend(id);
                    }
                    Err(e) => self.error = e,
                }
            }
        }
        if self.devices.is_none() {
            match DeviceController::start(root) {
                Ok(controller) => self.devices = Some(controller),
                Err(e) => self.error = e.to_string(),
            }
        }
        if let Some(c) = &self.devices {
            c.state.lock().unwrap().visible = self.tab == Tab::Devices && self.invite_active();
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
    fn refresh_portraits(&mut self, ctx: &egui::Context) {
        let Some(store) = &self.profile_store else {
            return;
        };
        let side = buddy_net::social::AVATAR_SIDE;
        // The nameplate shows the shared user profile, not whichever local
        // Steam cache happens to exist on this particular device.
        if let Ok(Some(avatar)) = store.avatar()
            && let Ok(digest) = avatar.digest()
            && self.steam_avatar_digest.as_ref() != Some(&digest)
            && let Ok(pixels) = avatar.pixels()
        {
            self.steam_avatar = Some(ctx.load_texture(
                "buddy-profile-avatar",
                egui::ColorImage::from_rgba_unmultiplied([side, side], &pixels),
                egui::TextureOptions::LINEAR,
            ));
            self.steam_avatar_digest = Some(digest);
        }
        let Ok(friends) = store.friends() else {
            return;
        };
        self.synced_portraits.retain(|id, _| {
            if friends.contains_key(id) {
                true
            } else {
                self.portraits.remove(id);
                false
            }
        });
        for (id, friend) in friends {
            // Keep deliberate local overrides intact. For synced portraits
            // compare verified cached bytes, not provisional advertised metadata.
            let previous = self.synced_portraits.get(&id);
            if self.portraits.contains_key(&id) && previous.is_none() {
                continue;
            }
            if previous.is_some() && previous == friend.avatar_digest.as_ref() {
                continue;
            }
            let Ok(Some(avatar)) = store.friend_avatar(&id) else {
                continue;
            };
            let Ok(digest) = avatar.digest() else {
                continue;
            };
            if previous == Some(&digest) {
                continue;
            }
            let Ok(pixels) = avatar.pixels() else {
                continue;
            };
            self.portraits.insert(
                id.clone(),
                ctx.load_texture(
                    format!("buddy-contact-{id}"),
                    egui::ColorImage::from_rgba_unmultiplied([side, side], &pixels),
                    egui::TextureOptions::LINEAR,
                ),
            );
            self.synced_portraits.insert(id, digest);
        }
    }
    pub fn chat_typing(&self) -> bool {
        self.chat.typing()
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
        if self.picker.is_some() || self.chat.profile_settings {
            return None;
        }
        self.chat.sync_portrait(&self.portraits);
        let was_chat = self.chat.modal();
        let open = self
            .chat
            .show(ctx, root, self.friends.as_ref(), theme, installed);
        if was_chat && !self.chat.modal() {
            if self.chat.profile_settings {
                self.profile_from_chat();
            }
            self.drawer.open = true;
            self.drawer.returning = true;
            ctx.request_repaint();
        }
        open
    }
    pub fn background_chat(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        theme: &Theme,
        installed: &[plugins::Installed],
    ) -> Option<crate::chat_ui::OpenShared> {
        if self.chat.notification_popout() {
            // A notification may be activated while a game replay or settings is
            // open. Render its separate conversation without discarding that view.
            self.chat.sync_portrait(&self.portraits);
            self.chat
                .show(ctx, root, self.friends.as_ref(), theme, installed)
        } else {
            None
        }
    }
    pub fn take_chat_notices(&mut self) -> Vec<(String, String, usize)> {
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
        if self.device.is_some() {
            if self.expanded() {
                self.bumper(ui, false);
            } else {
                self.menu_hint(ui);
            }
        }
        let response = social_button(ui, show_badge, self.expanded() && self.picker.is_none())
            .on_hover_text(format!("Friends and devices • {total} unread • F7"));
        if show_badge {
            let pos = egui::pos2(response.rect.right() - 23., response.rect.center().y);
            paint_badge(ui, pos, total + pending);
        }
        if response.clicked() {
            if self.picker.is_some() {
                self.change_section(0);
            } else if self.expanded() {
                self.dismiss();
            } else {
                self.toggle();
            }
            if total > 0 {
                self.tab = Tab::Friends;
            }
        }
        self.picker.is_none() && self.drawer_ui(ui.ctx(), theme, mode)
    }
    pub fn take_network_change(&mut self) -> Option<bool> {
        self.offline_change.take()
    }
    pub fn network_error(&mut self, message: String) {
        self.requested_invisible = None;
        self.visibility_sent = None;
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
    fn add_contents(&mut self, ui: &mut egui::Ui) {
        match self.tab {
            Tab::Friends => {
                if let Some(c) = &self.friends {
                    let s = c.snapshot();
                    if self.invite_pending && !s.busy && self.friend_submission.is_none() {
                        self.invite_pending = false;
                        if !s.invite.as_ref().is_some_and(Published::valid) {
                            self.error = err(c.publish());
                        }
                    }
                    invite_row(
                        ui,
                        s.invite.as_ref(),
                        self.friend_code.is_empty(),
                        s.busy || self.friend_submission.is_some(),
                        || c.publish(),
                        &mut self.error,
                        &s.status,
                    );
                    ui.separator();
                    ui.weak("Friend code");
                    ui.horizontal(|ui| {
                        let pending = self.friend_submission.is_some();
                        let enter = ui
                            .add_enabled_ui(!pending, |ui| {
                                code_edit(
                                    ui,
                                    &mut self.friend_code,
                                    std::mem::take(&mut self.add_focus),
                                )
                            })
                            .inner;
                        let ready =
                            !pending && !s.busy && invites::normalize(&self.friend_code).is_ok();
                        let confirm = ui.add_enabled_ui(ready, |ui| check_button(ui)).inner;
                        let confirm = if let Some(submission) = &self.friend_submission {
                            confirm.on_disabled_hover_text(submission.label())
                        } else {
                            confirm
                        };
                        if ready && (confirm.clicked() || enter) {
                            match c.submit(self.friend_code.clone()) {
                                Ok(events) => {
                                    self.error.clear();
                                    self.friend_submission = Some(FriendSubmission {
                                        events,
                                        stage: SubmissionProgress::Resolving,
                                    });
                                }
                                Err(e) => self.error = e.to_string(),
                            }
                        }
                    });
                    if let Some(submission) = &self.friend_submission {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.weak(submission.label())
                                .on_hover_text(submission.label());
                        });
                    }
                } else {
                    ui.spinner();
                }
            }
            Tab::Devices => {
                if let Some(c) = &self.devices {
                    let s = c.snapshot();
                    if self.invite_pending && !s.publishing && !s.busy {
                        self.invite_pending = false;
                        if !s.invite.as_ref().is_some_and(Published::valid) {
                            self.error = err(c.send(DeviceCommand::Invite));
                        }
                    }
                    invite_row(
                        ui,
                        s.invite.as_ref(),
                        self.device_code.is_empty(),
                        s.busy || s.publishing,
                        || c.send(DeviceCommand::Invite),
                        &mut self.error,
                        &s.message,
                    );
                    ui.separator();
                    if s.message.is_empty() {
                        ui.weak("Your devices share friends, runs and game settings.");
                    } else {
                        ui.label(&s.message);
                    }
                    ui.weak("Your other device code");
                    ui.horizontal(|ui| {
                        let enter = code_edit(
                            ui,
                            &mut self.device_code,
                            std::mem::take(&mut self.add_focus),
                        );
                        let ready = s.can_pair(&self.device_code);
                        if ui
                            .add_enabled_ui(ready, |ui| check_button(ui))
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

pub(crate) fn footer_highlight(ui: &egui::Ui, rect: egui::Rect) {
    let fill = ui.visuals().selection.bg_fill;
    let color = ui.visuals().hyperlink_color;
    ui.painter().rect(
        rect,
        5.,
        fill,
        egui::Stroke::new(1_f32, fill.lerp_to_gamma(color, 0.42)),
        egui::StrokeKind::Inside,
    );
}

fn social_button(ui: &mut egui::Ui, badge: bool, active: bool) -> egui::Response {
    use egui::{Color32, vec2};
    let label = ui.painter().layout_no_wrap(
        "Social".into(),
        egui::TextStyle::Button.resolve(ui.style()),
        Color32::PLACEHOLDER,
    );
    let offset = 44.;
    let h = if active && ui.spacing().interact_size.y == crate::social_ui::drawer::LARGE_FOOTER {
        37.
    } else {
        30.
    };
    let margin = if badge { 49. } else { 12. };
    let (rect, r) = ui.allocate_exact_size(
        vec2(offset + label.size().x + margin, h),
        egui::Sense::click(),
    );
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, r.enabled(), "Social"));
    let p = ui.painter();
    let highlight = active || r.hovered() || r.has_focus();
    let color = if highlight {
        ui.visuals().hyperlink_color
    } else {
        ui.visuals().text_color()
    };
    if highlight {
        footer_highlight(ui, rect);
    }
    icons::people(p, rect.left_center() + vec2(24., 0.), color, 24.);
    p.galley(
        rect.left_center() + vec2(offset, -label.size().y / 2.),
        label,
        color,
    );
    r
}

fn err(result: anyhow::Result<()>) -> String {
    result.err().map(|e| e.to_string()).unwrap_or_default()
}
fn code_id() -> egui::Id {
    egui::Id::new("buddy-invitation-editor")
}

fn invite_action_id() -> egui::Id {
    egui::Id::new("buddy-invitation-action")
}

// Both shoulders arrive as Tab. Keep focus inside this form when the code is incomplete.
fn invite_navigation(ui: &egui::Ui, available: bool, empty: bool) {
    use egui::{Key, Modifiers};
    let action = invite_action_id();
    let editing = ui.memory(|m| m.has_focus(code_id()));
    let on_action = ui.memory(|m| m.has_focus(action));
    let switch = ui.input_mut(|i| {
        i.consume_key(Modifiers::NONE, Key::Tab)
            || i.consume_key(Modifiers::SHIFT, Key::Tab)
            || (editing && empty && i.consume_key(Modifiers::NONE, Key::ArrowLeft))
            || (on_action && i.consume_key(Modifiers::NONE, Key::ArrowDown))
    });
    if switch || (on_action && !available) {
        ui.memory_mut(|m| {
            m.move_focus(egui::FocusDirection::None);
            m.request_focus(if editing && available {
                action
            } else {
                code_id()
            });
        });
    }
}

fn invite_row(
    ui: &mut egui::Ui,
    invite: Option<&Published>,
    empty: bool,
    busy: bool,
    create: impl FnOnce() -> anyhow::Result<()>,
    error: &mut String,
    status: &str,
) {
    use egui::{Align2, FontId, Sense, Stroke, vec2};
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.), Sense::hover());
    let p = ui.painter();
    let ink = ui.visuals().hyperlink_color;
    let active = invite.filter(|v| v.valid());
    invite_navigation(ui, active.is_some() || !busy, empty);
    let button = egui::Rect::from_center_size(r.right_center() - vec2(51., 0.), vec2(102., 42.));
    let compact = r.width() < 350.;
    let start = r.left_center() + vec2(if compact { 0. } else { 82. }, 0.);
    if !compact {
        p.text(
            r.left_center(),
            Align2::LEFT_CENTER,
            "My code",
            FontId::proportional(16.),
            ui.visuals().weak_text_color(),
        );
    }
    if let Some(v) = active {
        p.text(
            start,
            Align2::LEFT_CENTER,
            &v.code,
            FontId::monospace(if r.width() < 260. { 18. } else { 23. }),
            ui.visuals().text_color(),
        );
    } else if busy {
        egui::Spinner::new().paint_at(
            ui,
            egui::Rect::from_center_size(start + vec2(14., 0.), vec2(20., 20.)),
        );
        return;
    }
    let label = if active.is_some() { "Copy" } else { "Retry" };
    let b = ui.interact(button, invite_action_id(), Sense::click());
    b.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    let p = ui.painter();
    if b.hovered() || b.has_focus() {
        p.rect_filled(button, 7., ui.visuals().selection.bg_fill);
        drawer::outline(ui, button);
    }
    if active.is_some() {
        let c = button.left_center() + vec2(22., 0.);
        for offset in [-2., 2.] {
            p.rect_stroke(
                egui::Rect::from_center_size(c + vec2(offset, offset), vec2(11., 13.)),
                2.,
                Stroke::new(1.5_f32, ink),
                egui::StrokeKind::Inside,
            );
        }
    }
    p.text(
        button.center() + vec2(if active.is_some() { 10. } else { 0. }, 0.),
        Align2::CENTER_CENTER,
        label,
        FontId::new(21., egui::TextStyle::Heading.resolve(ui.style()).family),
        ink,
    );
    if let Some(v) = active {
        if b.on_hover_text(format!(
            "Expires in {}s",
            v.expires.saturating_sub(invites::now())
        ))
        .clicked()
            || ui.input(|i| i.key_pressed(egui::Key::F8))
        {
            ui.ctx().copy_text(v.code.clone());
        }
    } else if b.on_hover_text(status).clicked() {
        *error = err(create());
    }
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
    let width = if count > 99 {
        40.
    } else if count > 9 {
        32.
    } else {
        26.
    };
    let rect = egui::Rect::from_center_size(position, egui::vec2(width, 26.));
    ui.painter()
        .rect_filled(rect, 13., egui::Color32::from_rgb(103, 202, 232));
    ui.painter().text(
        position,
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(16.),
        egui::Color32::from_rgb(19, 18, 24),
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
    let (rect, _) = ui.allocate_exact_size(egui::vec2(234., 38.), egui::Sense::hover());
    let r = ui.interact(rect, code_id(), egui::Sense::click());
    if r.clicked() || focus {
        r.request_focus();
    }
    let mut chars: String = code.chars().filter(char::is_ascii_alphanumeric).collect();
    let mut enter = false;
    if r.has_focus() {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                r.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
            m.move_focus(egui::FocusDirection::None);
        });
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
        let x = rect.left() + 14. + i as f32 * 28. + if i >= 4 { 10. } else { 0. };
        let active = r.has_focus() && i == v.len().saturating_sub(1);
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
                egui::FontId::monospace(20.),
                color,
            );
        }
    }
    p.text(
        egui::pos2(rect.left() + 117., rect.center().y),
        egui::Align2::CENTER_CENTER,
        "-",
        egui::FontId::monospace(13.),
        weak,
    );
    enter
}
fn check_button(ui: &mut egui::Ui) -> egui::Response {
    let r = ui.add_sized([36., 36.], egui::Button::new(""));
    let c = r.rect.center();
    let stroke = egui::Stroke::new(1.5_f32, ui.style().interact(&r).fg_stroke.color);
    ui.painter().add(egui::Shape::line(
        vec![
            c + egui::vec2(-5., 0.),
            c + egui::vec2(-1., 4.),
            c + egui::vec2(6., -4.),
        ],
        stroke,
    ));
    r
}
#[test]
fn invitation_underline_tracks_the_letter_changed_by_arrows() {
    use egui::{Context, Event, Key::*, Shape};
    let ctx = Context::default();
    let mut code = String::new();
    let mut frame = |key| {
        let mut input = egui::RawInput::default();
        for pressed in [true, false] {
            input.events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Default::default(),
            });
        }
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                code_edit(ui, &mut code, true);
            });
        });
        let lines: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::LineSegment { stroke, .. } => Some(stroke.width),
                _ => None,
            })
            .collect();
        assert_eq!(lines.len(), 8);
        (code.clone(), lines.iter().position(|w| *w == 2.))
    };
    for (key, expected, slot) in [
        (ArrowUp, "A", 0),
        (ArrowDown, "9", 0),
        (ArrowRight, "9A", 1),
        (ArrowUp, "9B", 1),
        (ArrowLeft, "9", 0),
        (Backspace, "", 0),
    ] {
        assert_eq!(frame(key), (expected.into(), Some(slot)));
    }
    for i in 0..8 {
        assert_eq!(frame(ArrowRight).1, Some(i));
    }
    assert_eq!(frame(ArrowUp), ("AAAA-AAAB".into(), Some(7)));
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
            registry: DeviceStore::at(std::path::PathBuf::new()),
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
    assert_eq!(pos("Devices").y, pos("Friends").y);
    assert_eq!(pos("3").y, pos("0").y);
    assert!(pos("Devices").x < pos("3").x);
    assert!(pos("Friends").x < pos("0").x);
    assert!(pos("Laptop").y < pos("Desktop").y);
    assert!(pos("This device").y > pos("Laptop").y);
    assert_eq!(pos("Desktop").x, pos("Handheld").x);
    assert!(!layout.iter().any(|t| t.0.contains("Forget")));
}

#[test]
fn reconnect_waits_for_own_worker_and_keeps_latest_presence_choice() {
    let (release, wait) = std::sync::mpsc::channel();
    let mut social = Social {
        stopping: Some(std::thread::spawn(move || wait.recv().unwrap())),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    for invisible in [true, false, true] {
        social.requested_invisible = Some(invisible);
        social.next_poll = Instant::now();
        social.update(&ctx, dir.path(), NetworkMode::Embedded);
        assert!(social.friends.is_none());
        assert!(social.error.is_empty());
        assert_eq!(social.invisible(), invisible);
    }
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !social.worker_stopped() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(social.invisible());
    social.update(&ctx, dir.path(), NetworkMode::Disabled);
    assert!(social.requested_invisible.is_none());
}

#[cfg(test)]
#[test]
fn friend_submission_reports_pending_acceptance_and_distinct_completion() {
    let (tx, events) = std::sync::mpsc::channel();
    let mut request = FriendSubmission {
        events,
        stage: SubmissionProgress::Resolving,
    };
    assert_eq!(request.label(), "Finding friend...");
    tx.send(SubmissionProgress::Contacting).unwrap();
    request.poll();
    assert_eq!(request.label(), "Contacting friend...");
    tx.send(SubmissionProgress::AwaitingAcceptance).unwrap();
    request.poll();
    assert_eq!(request.label(), "Awaiting acceptance...");
    assert!(!matches!(request.stage, SubmissionProgress::Complete(_)));
    tx.send(SubmissionProgress::Complete(Ok("verified-peer".into())))
        .unwrap();
    request.poll();
    assert!(matches!(&request.stage, SubmissionProgress::Complete(Ok(id)) if id=="verified-peer"));
    let (tx, events) = std::sync::mpsc::channel();
    let mut failed = FriendSubmission {
        events,
        stage: SubmissionProgress::Resolving,
    };
    tx.send(SubmissionProgress::Complete(Err("Declined".into())))
        .unwrap();
    failed.poll();
    assert!(matches!(&failed.stage, SubmissionProgress::Complete(Err(e)) if e=="Declined"));
}

#[cfg(test)]
#[test]
fn synchronized_portraits_appear_and_change_without_reopening_social() -> anyhow::Result<()> {
    use buddy_net::social::{AVATAR_SIDE, Avatar, Friend};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("social");
    let id = "a".repeat(64);
    let store = Store::at(root.clone());
    // Isolated persisted network-cache fixture; the buddy-net loopback tests
    // exercise the actual authenticated download and validation path.
    store.id()?;
    std::fs::create_dir_all(root.join("friend-avatars"))?;
    let mut social = Social::default();
    social.profile_store = Some(store);
    let context = egui::Context::default();
    let write = |value: u8| -> anyhow::Result<String> {
        let a = Avatar::from_rgba(&vec![value; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        let digest = a.digest()?;
        let friend = Friend {
            name: "Friend".into(),
            avatar_digest: Some(digest.clone()),
            ..Default::default()
        };
        std::fs::write(
            root.join("friends-v1.json"),
            serde_json::to_vec(&serde_json::json!({"friends":{(id.clone()): friend}}))?,
        )?;
        std::fs::write(
            root.join("friend-avatars").join(format!("{id}.json")),
            serde_json::to_vec(&a)?,
        )?;
        Ok(digest)
    };
    social.refresh_portraits(&context);
    assert!(social.portraits.is_empty());
    let digest = write(1)?;
    social.refresh_portraits(&context);
    assert_eq!(social.synced_portraits.get(&id), Some(&digest));
    let first = social.portraits[&id].clone();
    // A new digest may arrive before its bytes, or a legacy alternate may omit
    // metadata entirely. Neither may blank the currently verified texture.
    std::fs::write(
        root.join("friends-v1.json"),
        serde_json::to_vec(
            &serde_json::json!({"friends":{(id.clone()):{"name":"Friend","avatar_digest":"f".repeat(64)}}}),
        )?,
    )?;
    social.refresh_portraits(&context);
    assert_eq!(social.portraits[&id].id(), first.id());
    std::fs::write(
        root.join("friends-v1.json"),
        serde_json::to_vec(&serde_json::json!({"friends":{(id.clone()):{"name":"Friend"}}}))?,
    )?;
    social.refresh_portraits(&context);
    assert_eq!(social.portraits[&id].id(), first.id());
    let digest = write(2)?;
    social.refresh_portraits(&context);
    assert_eq!(social.synced_portraits.get(&id), Some(&digest));
    assert_ne!(social.portraits[&id].id(), first.id());
    std::fs::write(root.join("friends-v1.json"), b"{}")?;
    social.refresh_portraits(&context);
    assert!(!social.portraits.contains_key(&id));
    Ok(())
}

#[test]
fn device_code_submission_is_independent_of_invite_publication() {
    let mut state = Devices {
        publishing: true,
        ..Default::default()
    };
    assert!(!state.can_pair("AB7K"));
    assert!(state.can_pair("AB7K-2M9Q"));
    state.busy = true;
    assert!(!state.can_pair("AB7K-2M9Q"));
}

#[test]
fn add_device_submits_remote_code_while_my_code_is_loading() {
    let (tx, mut commands) = mpsc::channel(2);
    let mut social = Social {
        tab: Tab::Devices,
        add_focus: true,
        devices: Some(DeviceController {
            registry: DeviceStore::at(std::path::PathBuf::new()),
            tx,
            state: Arc::new(Mutex::new(Devices {
                publishing: true,
                ..Default::default()
            })),
        }),
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let mut frame = |events| {
        let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| social.add_contents(ui));
        });
    };
    frame(vec![]);
    frame(vec![egui::Event::Paste("ab7k-2m9q".into())]);
    frame(vec![egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }]);
    assert!(matches!(commands.try_recv(), Ok(DeviceCommand::Pair(code)) if code == "AB7K-2M9Q"));
    assert!(commands.try_recv().is_err());
}
