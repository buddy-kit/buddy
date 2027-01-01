//! Experimental renderer for the independently dispatched game UI process.
use crate::plugins::Installed;
use buddy_plugin_api::{Frame, General, Request, WindowFrame};
use eframe::egui::{self, Event, TextureHandle, TextureId};
use std::{
    collections::BTreeMap,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(serde::Deserialize)]
pub struct Window {
    #[serde(default)]
    pub shared_settings: bool,
    #[serde(default)]
    pub network_host_v1: bool,
    #[serde(default)]
    pub bridge_v1: bool,
    #[serde(default)]
    pub chat_replay_v1: bool,
    pub title: String,
    pub size: [f32; 2],
    pub minimum: [f32; 2],
    #[serde(default)]
    pub fit: Option<[f32; 2]>,
}
pub fn window(plugin: &Installed) -> Option<Window> {
    let w: Window =
        serde_json::from_slice(&std::fs::read(plugin.dir.join("buddy-window.json")).ok()?).ok()?;
    (w.size
        .iter()
        .chain(&w.minimum)
        .all(|n| (200.0..=4096.0).contains(n))
        && w.minimum[0] <= w.size[0]
        && w.minimum[1] <= w.size[1]
        && w.fit
            .is_none_or(|v| v.iter().all(|n| (200.0..=4096.0).contains(n)))
        && !w.title.trim().is_empty())
    .then_some(w)
}
/// Capability sidecar is independent of layout/native-window opt-in.
fn notification_support(plugin: &Installed) -> bool {
    let path = plugin.dir.join("buddy-notifications.json");
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    if !meta.is_file() || meta.len() > 1024 {
        return false;
    }
    #[derive(serde::Deserialize)]
    struct Capability {
        version: u32,
    }
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Capability>(&bytes).ok())
        .is_some_and(|c| c.version == 1)
}
fn dota_background_support(dir: &std::path::Path, id: &str, linux: bool, windows: bool) -> bool {
    let marker = dir.join("buddy-background-v1");
    (linux || windows) && id == "dota2"
        && marker.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= 64)
        && std::fs::read_to_string(&marker).is_ok_and(|s| {
            (linux && s.trim() == "dota-vulkan")
                || (windows && s.trim() == "dota-vulkan-windows-v1")
        })
}

#[test]
fn background_lifecycle_requires_the_explicit_platform_dota_capability() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("buddy-background-v1");
    assert!(!dota_background_support(dir.path(), "dota2", true, false));
    assert!(!dota_background_support(dir.path(), "dota2", false, true));
    std::fs::write(&marker, "dota-vulkan\n").unwrap();
    assert!(dota_background_support(dir.path(), "dota2", true, false));
    assert!(!dota_background_support(dir.path(), "dota2", false, true));
    assert!(!dota_background_support(dir.path(), "ravenswatch", true, false));
    std::fs::write(&marker, "dota-vulkan-windows-v1\n").unwrap();
    assert!(dota_background_support(dir.path(), "dota2", false, true));
    assert!(!dota_background_support(dir.path(), "dota2", true, false));
    assert!(!dota_background_support(dir.path(), "dota2", false, false));
    assert!(!dota_background_support(dir.path(), "ravenswatch", false, true));
    std::fs::write(&marker, "unknown").unwrap();
    assert!(!dota_background_support(dir.path(), "dota2", true, false));
    assert!(!dota_background_support(dir.path(), "dota2", false, true));
}

pub struct Preview {
    pub overlay_session: Option<crate::overlay_settings::Session>,
    pub native: bool,
    /// A supported Dota child advertises its independent, idle-service lifecycle.
    pub background: bool,
    shared: bool,
    network: bool,
    notifications: bool,
    notice_queue: Vec<buddy_plugin_api::notifications::Notice>,
    pub open_network: bool,
    pub change: Option<General>,
    pub fit: Option<[f32; 2]>,
    pub games: bool,
    pub failed: bool,
    closing: bool,
    close_sent: bool,
    pub approved: bool,
    due: Instant,
    last: Option<(egui::Vec2, f32, bool, Option<General>)>,

    pub name: String,
    pub id: String,
    pub version: String,
    tx: mpsc::Sender<Request>,
    exited: mpsc::Receiver<()>,
    rx: mpsc::Receiver<Result<buddy_plugin_api::NotificationFrame, String>>,
    pending: bool,
    events: Vec<Event>,
    pub prompts: crate::social_ui::icons::Prompts,
    textures: BTreeMap<TextureId, TextureHandle>,
    frame: Option<Frame>,
    error: Option<String>,
    pointer_down: bool,
}
impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.tx.send(Request::Exit);
    }
}
impl Preview {
    pub fn wants_keyboard(&self) -> bool {
        self.frame.as_ref().is_some_and(|frame| frame.wants_keyboard)
    }

    /// Explicit tray exit lets the subprocess persist and release its bridge.
    pub fn shutdown(self) -> bool {
        let _ = self.tx.send(Request::Exit);
        self.exited.recv_timeout(Duration::from_secs(2)).is_ok()
    }

    pub fn spawn(
        plugin: &Installed,
        ctx: &egui::Context,
        root: &std::path::Path,
        shared_path: Option<&std::path::Path>,
    ) -> anyhow::Result<Self> {
        Self::start(plugin, ctx, root, shared_path, None)
    }

    fn start(
        plugin: &Installed,
        ctx: &egui::Context,
        root: &std::path::Path,
        shared_path: Option<&std::path::Path>,
        replay: Option<ReplayStart>,
    ) -> anyhow::Result<Self> {
        let config = window(plugin);
        let native = config.is_some();
        let background = shared_path.is_none() && replay.is_none()
            && dota_background_support(&plugin.dir, &plugin.manifest.id, cfg!(target_os = "linux"), cfg!(windows));
        let shared = config.as_ref().is_some_and(|w| w.shared_settings);
        let network = shared && config.as_ref().is_some_and(|w| w.network_host_v1);
        let notifications = notification_support(plugin);
        let mut command = Command::new(plugin.dir.join(&plugin.manifest.entrypoint));
        if background {
            command.env("BUDDY_DOTA_BACKGROUND_V1", "1");
        } else {
            command.env_remove("BUDDY_DOTA_BACKGROUND_V1");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        if network {
            command
                .env("BUDDY_NETWORK_HOST", "1")
                .env("BUDDY_PERSONAL_GROUP", "1");
        }
        let prompts = crate::social_ui::icons::Prompts::new(&mut command);
        command.env("BUDDY_DATA_DIR", root);
        let overlay_session=if shared_path.is_none() && replay.is_none(){crate::overlay_settings::Session::attach(plugin,root,&mut command)?}else{None};
        if crate::chat_ui::capability(plugin).is_some() {
            command.env(
                "BUDDY_SHARE_DIR",
                crate::chat_ui::staging(root, &plugin.manifest.id)?,
            );
        }
        command.env_remove("BUDDY_REPLAY_PLAN");
        if let Some(ReplayStart(_,path))=&replay {
            command.env("BUDDY_REPLAY_PLAN",path);
            command.arg("--buddy-plugin-ui");
        }
        if let Some(path) = shared_path {
            let path = path.canonicalize()?;
            anyhow::ensure!(path.is_file(), "Shared recording missing");
            command.arg("--buddy-open-share").arg(&path).env(
                "BUDDY_SHARE_INBOX",
                path.parent()
                    .ok_or_else(|| anyhow::anyhow!("Missing recording parent"))?,
            );
        }
        match replay {
            Some(ReplayStart(Some(at),_)) => { command.arg("--buddy-share-at").arg(at.to_string()); }
            None => { command.arg("--buddy-plugin-ui"); }
            _ => {}
        }
        let mut child = command
            .current_dir(&plugin.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("no plugin input"))?;
        let mut output = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("no plugin output"))?;
        let (tx, requests) = mpsc::channel();
        let (results, rx) = mpsc::channel();
        let (finished, exited) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            while let Ok(req) = requests.recv() {
                let exit = matches!(req, Request::Exit);
                let result = buddy_plugin_api::request(&mut input, &req).and_then(|_| {
                    if exit {
                        Ok(None)
                    } else {
                        if notifications {
                            buddy_plugin_api::receive_notifications(&mut output).map(Some)
                        } else if network {
                            buddy_plugin_api::receive_network(&mut output)
                                .map(|(f, c, o)| Some((f, c, o, vec![])))
                        } else if shared {
                            buddy_plugin_api::receive_settings(&mut output)
                                .map(|(f, c)| Some((f, c, false, vec![])))
                        } else if native {
                            buddy_plugin_api::receive_window(&mut output)
                                .map(|frame| Some((frame, None, false, vec![])))
                        } else {
                            buddy_plugin_api::receive(&mut output).map(|frame| {
                                Some((
                                    WindowFrame {
                                        frame,
                                        next_ms: 33,
                                        clipboard: None,
                                        open_games: false,
                                        close_allowed: false,
                                    },
                                    None,
                                    false,
                                    vec![],
                                ))
                            })
                        }
                    }
                });
                match result {
                    Ok(Some(frame)) => {
                        if results.send(Ok(frame)).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = results.send(Err(e.to_string()));
                        ctx.request_repaint();
                        break;
                    }
                }
            }
            drop(input);
            let _ = child.wait();
            let _ = finished.send(());
        });
        Ok(Self {
            overlay_session,
            native,
            background,
            shared,
            network,
            notifications,
            notice_queue: vec![],
            open_network: false,
            change: None,
            // Published API-1 Ravenswatch predates buddy-window.json. Its
            // standalone view fits itself below 760x520; a host sending an
            // undersized fixed RawInput causes that zoom to oscillate.
            // Fit the host first and allow a two-point rounding margin.
            fit: config.and_then(|w| w.fit).or_else(|| {
                (!native && plugin.manifest.id == "ravenswatch").then_some([762., 522.])
            }),
            games: false,
            failed: false,
            closing: false,
            close_sent: false,
            approved: false,
            due: Instant::now(),
            last: None,
            name: plugin.manifest.name.clone(),
            id: plugin.manifest.id.clone(),
            version: plugin.manifest.version.clone(),
            tx,
            exited,
            rx,
            pending: false,
            events: vec![],
            prompts,
            textures: BTreeMap::new(),
            frame: None,
            error: None,
            pointer_down: false,
        })
    }
    pub fn take_notifications(&mut self) -> Vec<buddy_plugin_api::notifications::Notice> {
        std::mem::take(&mut self.notice_queue)
    }
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        multiple: bool,
        general: General,
        mode: buddy_plugin_api::NetworkMode,
        input_enabled: bool,
    ) {
        if self.native && !self.approved && ui.input(|i| i.viewport().close_requested()) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.closing = true;
        }
        let rect = ui.available_rect_before_wrap();
        if rect.width() < 2. || rect.height() < 2. {
            return;
        }
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        if let Some(error) = &self.error {
            ui.label(format!("Plugin preview unavailable: {error}"));
            return;
        }
        while let Ok(result) = self.rx.try_recv() {
            self.pending = false;
            match result {
                Err(e) => {
                    self.error = Some(e);
                    self.failed = true;
                    ui.ctx().request_repaint();
                }
                Ok((output, change, open, notices)) => {
                    self.notice_queue.extend(notices);
                    if self.notice_queue.len() > 32 {
                        self.notice_queue.drain(..self.notice_queue.len() - 32);
                    }
                    self.open_network |= open;
                    self.change = change;
                    if self.close_sent {
                        self.approved = output.close_allowed;
                        self.close_sent = false;
                        self.closing = false;
                        if self.approved {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    if let Some(text) = output.clipboard {
                        ui.ctx().copy_text(text);
                    }
                    self.games = output.open_games && !self.closing;
                    self.due = Instant::now() + Duration::from_millis(output.next_ms.clamp(8, 500));
                    let frame = output.frame;
                    for (id, delta) in &frame.textures.set {
                        if let Some(pos) = delta.pos {
                            if let Some(h) = self.textures.get_mut(id) {
                                h.set_partial(pos, delta.image.clone(), delta.options);
                            }
                        } else if let Some(h) = self.textures.get_mut(id) {
                            h.set(delta.image.clone(), delta.options);
                        } else {
                            let h = ui.ctx().load_texture(
                                format!("{}-{:?}", self.id, id),
                                delta.image.clone(),
                                delta.options,
                            );
                            self.textures.insert(*id, h);
                        }
                    }
                    // Texture handles remain alive until the frame is painted below. Retain the latest frame for mouse/repaint latency.
                    self.frame = Some(frame);
                }
            }
        }
        if let Some(frame) = &self.frame {
            let painter = ui.painter_at(rect);
            for (clip, mesh) in &frame.meshes {
                let Some(texture) = self.textures.get(&mesh.texture_id) else {
                    continue;
                };
                let mut mesh = mesh.clone();
                mesh.texture_id = texture.id();
                for v in &mut mesh.vertices {
                    v.pos += rect.min.to_vec2();
                }
                let clip = clip.translate(rect.min.to_vec2()).intersect(rect);
                if clip.is_positive() {
                    painter.with_clip_rect(clip).add(egui::Shape::mesh(mesh));
                }
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(frame.cursor);
            }
        } else {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Opening…",
                egui::FontId::proportional(14.),
                ui.visuals().text_color(),
            );
        }
        // Forward local input, including a release outside the panel if dragging began inside.
        let mut raw = ui.ctx().input(|i| i.raw.clone());
        raw.focused &= input_enabled;
        let offset = rect.min.to_vec2();
        let hovered = response.hovered();
        if !input_enabled {
            if self.pointer_down {
                self.events.push(Event::PointerButton {
                    pos: egui::Pos2::ZERO,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: raw.modifiers,
                });
            }
            self.pointer_down = false;
            self.events.push(Event::PointerGone);
        }
        for event in raw.events.into_iter().filter(|_| input_enabled) {
            match event {
                Event::PointerMoved(pos) => {
                    if rect.contains(pos) || self.pointer_down {
                        self.events.push(Event::PointerMoved(pos - offset));
                    } else {
                        self.events.push(Event::PointerGone);
                    }
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } => {
                    if rect.contains(pos) || self.pointer_down {
                        self.pointer_down = pressed;
                        self.events.push(Event::PointerButton {
                            pos: pos - offset,
                            button,
                            pressed,
                            modifiers,
                        });
                    }
                }
                Event::PointerGone => self.events.push(Event::PointerGone),
                Event::MouseWheel { .. } | Event::Zoom(_) | Event::MouseMoved(_)
                    if hovered || self.pointer_down =>
                {
                    self.events.push(event)
                }
                Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)
                    if raw.focused || self.frame.as_ref().is_some_and(|f| f.wants_keyboard) =>
                {
                    self.events.push(event)
                }
                Event::Ime(_) if raw.focused => self.events.push(event),
                _ => {}
            }
        }
        // Prevent unbounded mouse movement accumulation if a trusted plugin is slow.
        if self.events.len() > 1024 {
            self.events.drain(..self.events.len() - 1024);
        }
        // The reply and the next input can share a host frame. The parent
        // persists changes after draw, so forward the acknowledged value now.
        let general = self.change.unwrap_or(general);
        let state = (
            rect.size(),
            ui.ctx().pixels_per_point(),
            raw.focused,
            self.shared.then_some(general),
        );
        let now = Instant::now();
        if !self.pending
            && self.error.is_none()
            && !self.approved
            && (self.closing
                || self.last != Some(state)
                || !self.events.is_empty()
                || now >= self.due)
        {
            self.last = Some(state);
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, rect.size())),
                time: raw.time,
                modifiers: raw.modifiers,
                events: std::mem::take(&mut self.events),
                focused: raw.focused,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(ui.ctx().pixels_per_point());
            if self
                .tx
                .send(if self.notifications {
                    if self.native {
                        self.close_sent = self.closing;
                        Request::NotifyWindow {
                            protocol: buddy_plugin_api::PROTOCOL,
                            input,
                            closing: self.closing,
                            multiple,
                            general: self.shared.then_some(general),
                            mode: self.network.then_some(mode),
                        }
                    } else {
                        Request::NotifyRender {
                            protocol: buddy_plugin_api::PROTOCOL,
                            input,
                        }
                    }
                } else if self.native {
                    self.close_sent = self.closing;
                    if self.network {
                        Request::NetworkWindow {
                            protocol: buddy_plugin_api::PROTOCOL,
                            input,
                            closing: self.closing,
                            multiple,
                            general,
                            mode,
                        }
                    } else if self.shared {
                        Request::SettingsWindow {
                            protocol: buddy_plugin_api::PROTOCOL,
                            input,
                            closing: self.closing,
                            multiple,
                            general,
                        }
                    } else {
                        Request::Window {
                            protocol: buddy_plugin_api::PROTOCOL,
                            input,
                            closing: self.closing,
                            multiple,
                        }
                    }
                } else {
                    Request::Render {
                        protocol: buddy_plugin_api::PROTOCOL,
                        input,
                    }
                })
                .is_ok()
            {
                self.pending = true;
            } else {
                self.error = Some("plugin process exited".into());
                self.failed = true;
                ui.ctx().request_repaint();
            }
        }
        // Released texture IDs are applied on subsequent frames; retaining handles through current paint avoids dangling meshes.
        if let Some(frame) = self.frame.as_mut() {
            for id in frame.textures.free.drain(..) {
                self.textures.remove(&id);
            }
        }
        if !self.pending {
            ui.ctx()
                .request_repaint_after(self.due.saturating_duration_since(Instant::now()));
        }
    }
}

struct ReplayStart(Option<u32>, std::path::PathBuf);

pub struct ChatReplay {
    plan_dir: tempfile::TempDir,
    card: Option<buddy_net::chat::ShareCard>,
    plan: Option<crate::chat_ui::build_view::Preview>,
    viewing_plan: bool,
    device: Option<crate::pad::Device>,
    icons: BTreeMap<String, TextureHandle>,
    status: String,
    view: Preview,
    previous_zoom: f32,
}

fn replay_zoom(size: egui::Vec2, native: f32, gaming: bool) -> f32 {
    let factor = if gaming { native } else { 1. };
    let pixels = size * factor;
    (pixels.x / 1100.)
        .min(pixels.y / 720.)
        .clamp(0.45, if gaming { 1.0 } else { 0.9 })
        / factor
}

impl ChatReplay {
    pub fn open(
        plugin: &Installed,
        ctx: &egui::Context,
        root: &std::path::Path,
        path: &std::path::Path,
        at: Option<u32>,
    ) -> anyhow::Result<Self> {
        let plan_dir = tempfile::tempdir()?;
        Ok(Self {
            view: Preview::start(
                plugin,
                ctx,
                root,
                Some(path),
                Some(ReplayStart(at, plan_dir.path().join("plan"))),
            )?,
            plan_dir,
            device: None,
            card: None,
            plan: None,
            viewing_plan: false,
            icons: Default::default(),
            status: String::new(),
            previous_zoom: ctx.zoom_factor(),
        })
    }

    pub fn with_card(mut self, card: buddy_net::chat::ShareCard) -> Self {
        self.card = Some(card);
        self
    }

    pub fn build_dialog(
        &mut self,
        ctx: &egui::Context,
        app_root: &std::path::Path,
        theme: &crate::theme::Theme,
        installed: &[Installed],
        device: Option<crate::pad::Device>,
    ) -> bool {
        self.device = device;
        let path = self.plan_dir.path().join("plan");
        if self.card.is_some()
            && path.exists()
            && let Some(card) = self.card.take()
        {
            match buddy_plugin_api::build::Build::read(&path, &card.plugin_id)
                .and_then(|b| crate::chat_ui::build_view::Preview::from_plan(app_root, &card, b))
            {
                Ok(plan) => self.plan = Some(plan),
                Err(e) => self.status = e,
            }
        }
        let Some(plan) = &mut self.plan else {
            return false;
        };
        if !self.viewing_plan && ctx.input(|i| i.key_pressed(egui::Key::F8)) {
            self.viewing_plan = true;
        }
        if !self.viewing_plan {
            return false;
        }
        let prompts = self.view.prompts.texture(ctx, device);
        if plan.show(
            ctx,
            theme,
            app_root,
            (device, prompts),
            installed,
            &mut self.icons,
        ) {
            self.status = plan.status.clone();
            plan.reset();
            self.viewing_plan = false;
            ctx.request_repaint();
        }
        true
    }

    pub fn draw(&mut self, ctx: &egui::Context, mode: buddy_plugin_api::NetworkMode) -> bool {
        let zoom = replay_zoom(
            ctx.content_rect().size() * ctx.zoom_factor(),
            ctx.native_pixels_per_point().unwrap_or(1.),
            crate::gamescope(),
        );
        let mut back = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        egui::TopBottomPanel::top("shared-replay").show(ctx, |ui| {
            ui.horizontal(|ui| {
                back |= ui
                    .add_sized(
                        [144., 36.],
                        egui::Button::new("Back to chat")
                            .sense(egui::Sense::click() - egui::Sense::focusable_noninteractive()),
                    )
                    .clicked();
                ui.label("Shared run · Read only");
                if self.plan.is_some() {
                    let button = ui.add_sized(
                        [152., 36.],
                        egui::Button::new("          View build")
                            .sense(egui::Sense::click() - egui::Sense::focusable_noninteractive()),
                    );
                    let glyphs = self.view.prompts.texture(ctx, self.device);
                    crate::social_ui::icons::Action::Options.paint(
                        ui,
                        button.rect.left_center() + egui::vec2(29., 0.),
                        self.device,
                        glyphs,
                    );
                    if button.clicked() {
                        self.viewing_plan = true;
                        ctx.request_repaint();
                    }
                }
                if !self.status.is_empty() {
                    ui.label(&self.status);
                }
            });
        });
        if back {
            ctx.set_zoom_factor(self.previous_zoom);
            ctx.request_repaint();
            return true;
        }
        if (ctx.zoom_factor() - zoom).abs() > 0.001 {
            ctx.set_zoom_factor(zoom);
            ctx.request_repaint();
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                self.view.draw(ui, false, General::default(), mode, true);
            });
        false
    }
}

#[test]
fn shared_replay_fits_deck_independent_of_desktop_dpi() {
    for dpi in [1., 1.5, 2.] {
        let size = egui::vec2(1280., 800.) / dpi;
        assert_eq!(replay_zoom(size, dpi, true) * dpi, 1.);
    }
    assert!(replay_zoom(egui::vec2(850., 550.), 2., false) < 0.8);
}

#[test]
#[ignore = "requires an installed opt-in plugin directory and a matching test replay"]
fn embedded_replay_returns_to_chat() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("BUDDY_TEST_PLUGIN")?);
    let path = std::path::PathBuf::from(std::env::var("BUDDY_TEST_REPLAY")?);
    let plugin = Installed {
        manifest: serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?,
        dir,
    };
    assert!(window(&plugin).unwrap().chat_replay_v1);
    let root = tempfile::tempdir()?;
    for mouse in [false, true] {
        let ctx = egui::Context::default();
        let mut replay = ChatReplay::open(&plugin, &ctx, root.path(), &path, Some(500))?;
        let mut closed = false;
        let mut pressed = false;
        for _ in 0..180 {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280., 800.))),
                focused: true,
                ..Default::default()
            };
            if replay.view.frame.is_some() {
                if mouse {
                    let pos = egui::pos2(60., 18.);
                    input.events.push(Event::PointerMoved(pos));
                    input.events.push(Event::PointerButton {
                        pos, button: egui::PointerButton::Primary, pressed: !pressed,
                        modifiers: Default::default(),
                    });
                    pressed = true;
                } else {
                    input.events.push(Event::Key {
                        key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false,
                        modifiers: Default::default(),
                    });
                }
            }
            let _ = ctx.run(input, |ctx| {
                closed |= replay.draw(ctx, buddy_plugin_api::NetworkMode::Disabled);
            });
            assert!(!replay.view.failed, "{:?}", replay.view.error);
            if closed { break; }
            std::thread::sleep(Duration::from_millis(16));
        }
        assert!(closed && replay.view.frame.is_some());
        assert!(replay.view.shutdown());
    }
    Ok(())
}

#[test]
#[ignore = "requires an installed viewer and a replay that produces a plan"]
fn replay_build_cancel_and_import() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("BUDDY_TEST_PLUGIN")?);
    let path = std::path::PathBuf::from(std::env::var("BUDDY_TEST_REPLAY")?);
    let plugin = Installed {
        manifest: serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?,
        dir,
    };
    let root = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut replay = ChatReplay::open(&plugin, &ctx, root.path(), &path, None)?.with_card(
        buddy_net::chat::ShareCard {
            inventory: None,
            plugin_id: plugin.manifest.id.clone(),
            format: crate::chat_ui::capability(&plugin).unwrap().format,
            title: "Sample".into(),
            stats: vec![],
            cells: vec![],
            series: vec![],
            accent: None,
            recording_ref: "sample".into(),
            size_bytes: 1,
            blake3: "0".repeat(64),
        },
    );
    for _ in 0..180 {
        if replay.plan_dir.path().join("plan").exists() {
            break;
        }
        let _ = ctx.run(Default::default(), |ctx| {
            replay.draw(ctx, buddy_plugin_api::NetworkMode::Disabled);
        });
        std::thread::sleep(Duration::from_millis(16));
    }
    let imports = root.path().join("builds").join(&plugin.manifest.id);
    for (key, visible) in [
        (egui::Key::F8, true),
        (egui::Key::Escape, false),
        (egui::Key::F8, true),
        (egui::Key::Enter, false),
    ] {
        assert!(!imports.exists());
        let mut input = egui::RawInput::default();
        for pressed in [true, false] {
            input.events.push(Event::Key {
                key,
                pressed,
                physical_key: None,
                repeat: false,
                modifiers: Default::default(),
            });
        }
        let _ = ctx.run(input, |ctx| {
            replay.build_dialog(
                ctx,
                root.path(),
                &crate::theme::Theme::default(),
                std::slice::from_ref(&plugin),
                Some(crate::pad::Device::PlayStation),
            );
        });
        assert_eq!(replay.viewing_plan, visible, "{}", replay.status);
    }
    assert_eq!(std::fs::read_dir(imports)?.count(), 1);
    assert!(replay.view.shutdown());
    Ok(())
}
