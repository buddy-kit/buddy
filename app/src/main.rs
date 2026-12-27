#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod embedded;
mod game_watch;
mod identity;
mod network;
mod pad;
mod plugins;
mod theme;

use eframe::egui;
use std::{
    collections::BTreeSet,
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

const DEFAULT_CATALOG: &str = match option_env!("BUDDY_CATALOG_URL") {
    Some(v) => v,
    None => plugins::OFFICIAL_CATALOG,
};
const SCAN_INTERVAL: Duration = Duration::from_secs(2);
const ACCENT: egui::Color32 = egui::Color32::from_rgb(233, 190, 129);

fn default_catalog() -> String {
    DEFAULT_CATALOG.into()
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Preferences {
    #[serde(default = "default_catalog")]
    catalog: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    autostart: BTreeSet<String>,
    #[serde(default)]
    scale_step: i8,
    #[serde(default)]
    last_game: Option<String>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            catalog: default_catalog(),
            prerelease: false,
            autostart: BTreeSet::new(),
            scale_step: 0,
            last_game: None,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CatalogCache {
    source: String,
    releases: Vec<plugins::Release>,
}
fn load_cache(root: &Path, source: &str) -> Vec<plugins::Release> {
    let path = root.join("catalog-cache.json");
    let result = (|| -> anyhow::Result<Vec<plugins::Release>> {
        anyhow::ensure!(
            std::fs::metadata(&path)?.len() <= 8 * 1024 * 1024,
            "catalog cache too large"
        );
        let cache: CatalogCache = serde_json::from_slice(&std::fs::read(path)?)?;
        anyhow::ensure!(cache.source == source, "catalog source changed");
        plugins::compatible_releases(cache.releases)
    })();
    result.unwrap_or_default()
}
fn atomic_json(path: &Path, data: &impl serde::Serialize) -> anyhow::Result<()> {
    let dir = path.parent().expect("local data directory");
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(&serde_json::to_vec_pretty(data)?)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

enum Done {
    Catalog(String, anyhow::Result<Vec<plugins::Release>>),
    Install(anyhow::Result<plugins::Installed>),
    Processes(std::io::Result<BTreeSet<String>>),
}
enum CardAction {
    Open(plugins::Installed),
    Install(plugins::Release),
    Activate(plugins::Installed),
    Autostart(String, bool),
}

struct App {
    network: network::Settings,
    root: PathBuf,
    prefs: Preferences,
    available: Vec<plugins::Release>,
    installed: Vec<plugins::Installed>,
    tx: mpsc::Sender<Done>,
    rx: mpsc::Receiver<Done>,
    busy: bool,
    message: String,
    initialized: bool,
    catalog_state: &'static str,
    catalog_source: String,
    catalog_draft: String,
    settings: bool,
    preview: Option<embedded::Preview>,
    initial: Option<plugins::Installed>,
    pad: pad::Pad,
    theme: theme::Theme,
    manager: bool,
    multiple: bool,
    scan_pending: bool,
    scan_status: Option<String>,
    next_scan: Instant,
    active_games: BTreeSet<String>,
}
fn gamescope() -> bool {
    cfg!(target_os = "linux") && std::env::var_os("GAMESCOPE_WAYLAND_DISPLAY").is_some()
}

fn viewer_scale(size: egui::Vec2, fit: [f32; 2], native: f32, gaming: bool) -> f32 {
    let pixels = if gaming { size * native } else { size };
    let scale = (pixels.x / fit[0]).min(pixels.y / fit[1]).clamp(0.5, 1.);
    if !gaming {
        return scale;
    }
    // Gamescope presents a physical framebuffer plus an independent X11 DPI.
    let handheld = (pixels.x / 1200.).min(pixels.y / 675.).clamp(1., 1.08);
    let large = (pixels.x / 1570.).min(pixels.y / 885.).clamp(handheld, 3.);
    (if scale < 1. { scale } else { large }) / native
}

impl App {
    fn new(root: PathBuf) -> Self {
        let mut prefs = std::fs::read(root.join("manager.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Preferences>(&b).ok())
            .unwrap_or_default();
        prefs.catalog = plugins::normalize_catalog_url(&prefs.catalog, DEFAULT_CATALOG);
        let available = load_cache(&root, &prefs.catalog);
        let catalog_state = if available.is_empty() {
            "Not synced yet"
        } else {
            "Cached"
        };
        let catalog_source = prefs.catalog.clone();
        let catalog_draft = prefs.catalog.clone();
        let installed = plugins::installed(&root.join("plugins"));
        let (tx, rx) = mpsc::channel();
        Self {
            network: network::Settings::new(&root),
            root,
            prefs,
            available,
            installed,
            tx,
            rx,
            busy: false,
            message: String::new(),
            initialized: false,
            catalog_state,
            catalog_source,
            catalog_draft,
            settings: false,
            preview: None,
            initial: None,
            pad: Default::default(),
            theme: Default::default(),
            manager: true,
            multiple: false,
            scan_pending: false,
            scan_status: None,
            next_scan: Instant::now(),
            active_games: BTreeSet::new(),
        }
    }
    fn plugin_dir(&self) -> PathBuf {
        self.root.join("plugins")
    }
    fn save(&mut self) {
        if let Err(e) = atomic_json(&self.root.join("manager.json"), &self.prefs) {
            self.message = format!("Could not save preferences: {e}");
        }
    }
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.busy || self.prefs.catalog.trim().is_empty() {
            return;
        }
        self.prefs.catalog = plugins::normalize_catalog_url(&self.prefs.catalog, DEFAULT_CATALOG);
        self.catalog_draft = self.prefs.catalog.clone();
        if self.catalog_source != self.prefs.catalog {
            self.available = load_cache(&self.root, &self.prefs.catalog);
            self.catalog_source = self.prefs.catalog.clone();
        }
        self.save();
        self.busy = true;
        self.catalog_state = "Refreshing";
        let tx = self.tx.clone();
        let url = self.prefs.catalog.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = plugins::catalog_all(&url);
            let _ = tx.send(Done::Catalog(url, result));
            ctx.request_repaint();
        });
    }
    fn install(&mut self, ctx: &egui::Context, release: plugins::Release) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.message = format!("Installing {} {}…", release.name, release.version);
        let tx = self.tx.clone();
        let dir = self.plugin_dir();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Done::Install(plugins::install(&dir, &release)));
            ctx.request_repaint();
        });
    }
    fn open(&mut self, p: &plugins::Installed, ctx: &egui::Context) {
        if !self
            .preview
            .as_ref()
            .is_some_and(|v| v.id == p.manifest.id && v.version == p.manifest.version && !v.failed)
        {
            match embedded::Preview::spawn(p, ctx) {
                Ok(view) => self.preview = Some(view),
                Err(e) => {
                    self.message = format!("Could not open {}: {e}", p.manifest.name);
                    return;
                }
            }
        }
        self.manager = false;
        self.message = format!("Opened {}", p.manifest.name);
        self.prefs.last_game = Some(p.manifest.id.clone());
        self.save();
        identity::apply(ctx, Some(p));
        self.theme = theme::Theme::load(ctx, &p.dir);
        ctx.request_repaint();
    }
    fn watch(&mut self, ctx: &egui::Context) {
        if !self.installed.iter().any(|p| {
            self.prefs.autostart.contains(&p.manifest.id) && !game_watch::names(p).is_empty()
        }) {
            self.active_games.clear();
            self.scan_status = None;
            return;
        }
        if !self.scan_pending && Instant::now() >= self.next_scan {
            self.scan_pending = true;
            self.next_scan = Instant::now() + SCAN_INTERVAL;
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Done::Processes(game_watch::scan()));
                ctx.request_repaint();
            });
        }
        ctx.request_repaint_after(SCAN_INTERVAL);
    }
    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(done) = self.rx.try_recv() {
            match done {
                Done::Catalog(url, result) => {
                    self.busy = false;
                    if url != self.prefs.catalog {
                        continue;
                    }
                    match result {
                        Ok(releases) => {
                            self.catalog_state = "Up to date";
                            self.message = String::new();
                            self.available = releases;
                            let cache = CatalogCache {
                                source: url,
                                releases: self.available.clone(),
                            };
                            if let Err(e) =
                                atomic_json(&self.root.join("catalog-cache.json"), &cache)
                            {
                                self.message = format!("Could not cache catalog: {e}");
                            }
                        }
                        Err(e) => {
                            self.catalog_state = if self.available.is_empty() {
                                "Offline"
                            } else {
                                "Cached / Offline"
                            };
                            self.message = format!("Catalog unavailable: {e:#}");
                        }
                    }
                }
                Done::Install(result) => {
                    self.busy = false;
                    match result {
                        Ok(p) => {
                            self.installed = plugins::installed(&self.plugin_dir());
                            self.multiple = self.installed.len() > 1;
                            self.message =
                                format!("{} {} installed", p.manifest.name, p.manifest.version);
                        }
                        Err(e) => self.message = format!("Install failed: {e:#}"),
                    }
                }
                Done::Processes(result) => {
                    self.scan_pending = false;
                    match result {
                        Ok(processes) => {
                            self.scan_status = None;
                            let now = game_watch::active(
                                &self.installed,
                                &self.prefs.autostart,
                                &processes,
                            );
                            if let Some(id) = game_watch::newly_active(&mut self.active_games, now)
                            {
                                if let Some(p) =
                                    self.installed.iter().find(|p| p.manifest.id == id).cloned()
                                {
                                    self.open(&p, ctx);
                                }
                            }
                        }
                        Err(e) => {
                            self.scan_status = Some(format!("Game detection unavailable: {e}"))
                        }
                    }
                }
            }
        }
    }
    fn apply(&mut self, action: CardAction, ctx: &egui::Context) {
        match action {
            CardAction::Open(p) => self.open(&p, ctx),
            CardAction::Install(r) => self.install(ctx, r),
            CardAction::Activate(p) => {
                match plugins::activate(&self.plugin_dir(), &p.manifest.id, &p.manifest.version) {
                    Ok(()) => {
                        self.installed = plugins::installed(&self.plugin_dir());
                        self.message =
                            format!("Selected {} {}", p.manifest.name, p.manifest.version);
                    }
                    Err(e) => self.message = e.to_string(),
                }
            }
            CardAction::Autostart(id, enabled) => {
                self.active_games.remove(&id);
                if enabled {
                    self.prefs.autostart.insert(id);
                } else {
                    self.prefs.autostart.remove(&id);
                }
                self.save();
                self.next_scan = Instant::now();
            }
        }
    }
    fn settings_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if ui
            .button(format!("Networking · {}", self.network.mode().label()))
            .clicked()
        {
            self.network.open = true;
            ctx.request_repaint();
        }
        ui.group(|ui| {
            ui.label("Catalog source");
            ui.add(
                egui::TextEdit::singleline(&mut self.catalog_draft)
                    .id(egui::Id::new("catalog-url"))
                    .desired_width(f32::INFINITY),
            );
            if ui
                .checkbox(&mut self.prefs.prerelease, "Prefer preview (RC) updates")
                .changed()
            {
                self.save();
            }
            ui.add_space(4.);
            if ui
                .add_enabled(
                    !self.busy && !self.catalog_draft.trim().is_empty(),
                    egui::Button::new("Save & refresh"),
                )
                .clicked()
            {
                self.prefs.catalog = self.catalog_draft.trim().to_owned();
                self.refresh(ctx);
            }
        });
    }
    fn home(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.spacing_mut().item_spacing.y = 9.;
        ui.horizontal(|ui| {
            ui.heading(egui::RichText::new("Your games").size(28.));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!self.busy, egui::Button::new("Refresh"))
                    .clicked()
                {
                    self.refresh(ctx);
                }
                if self.busy {
                    ui.spinner();
                }
                ui.weak(self.catalog_state);
            });
        });
        ui.weak("Install a game integration, open it in Buddy, or enable Auto-start.");
        let releases = plugins::select_releases(self.available.clone(), self.prefs.prerelease)
            .unwrap_or_default();
        let installed = self.installed.clone();
        let available: Vec<_> = releases
            .iter()
            .filter(|r| !installed.iter().any(|p| p.manifest.id == r.id))
            .cloned()
            .collect();
        let mut action = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.settings {
                    self.settings_panel(ui, ctx);
                }
                ui.horizontal(|ui| {
                    ui.heading(
                        egui::RichText::new("Installed").color(ui.visuals().hyperlink_color),
                    );
                    ui.weak(installed.len().to_string());
                    ui.add(egui::Separator::default().horizontal());
                });
                if installed.is_empty() {
                    ui.weak("Install your first game from the catalog below.");
                }
                let columns = if ui.available_width() >= 700. { 2 } else { 1 };
                for row in installed.chunks(columns) {
                    ui.columns(columns, |cols| {
                        for (col, p) in cols.iter_mut().zip(row) {
                            let release = releases.iter().find(|r| r.id == p.manifest.id);
                            installed_card(
                                col,
                                p,
                                release,
                                self.busy,
                                self.prefs.prerelease,
                                self.preview.as_ref().is_some_and(|v| {
                                    v.id == p.manifest.id && v.version == p.manifest.version
                                }),
                                self.prefs.autostart.contains(&p.manifest.id),
                                self.active_games.contains(&p.manifest.id),
                                &self.plugin_dir(),
                                &mut action,
                            );
                        }
                    });
                }
                if available.is_empty() && !self.available.is_empty() {
                    return;
                }
                ui.add_space(12.);
                ui.horizontal(|ui| {
                    ui.heading(
                        egui::RichText::new("Available games").color(ui.visuals().hyperlink_color),
                    );
                    ui.weak(available.len().to_string());
                });
                if available.is_empty() {
                    ui.weak(if self.available.is_empty() {
                        "Catalog will appear after the first successful refresh."
                    } else {
                        "All compatible games are installed."
                    });
                }
                for row in available.chunks(columns) {
                    ui.columns(columns, |cols| {
                        for (col, r) in cols.iter_mut().zip(row) {
                            available_card(col, r, self.busy, self.prefs.prerelease, &mut action);
                        }
                    });
                }
            });
        if let Some(action) = action {
            self.apply(action, ctx);
        }
    }
}
fn preview_release(r: &plugins::Release) -> bool {
    r.prerelease || semver::Version::parse(&r.version).is_ok_and(|v| !v.pre.is_empty())
}
// Tiny, distinctive painted integration marks, not font glyphs which
// depend on the selected plugin's custom font atlas.
fn game_icon(ctx: &egui::Context, id: &str) -> egui::TextureHandle {
    let key = egui::Id::new(("buddy-game-mark", id));
    if let Some(icon) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return icon;
    }
    let mut pixels = Vec::with_capacity(24 * 24);
    for y in 0i32..24 {
        for x in 0i32..24 {
            let pixel = match id {
                "dota2" => {
                    let slash = (x - y).abs() < 3 && x > 3 && x < 20;
                    let dot = (x > 14 && y > 3 && y < 9) || (x < 10 && y > 14 && y < 21);
                    if x < 2 || y < 2 || x > 21 || y > 21 || slash || dot {
                        egui::Color32::TRANSPARENT
                    } else {
                        egui::Color32::from_rgb(218, 85, 68)
                    }
                }
                "ravenswatch" => {
                    let dx = (x - 11).abs();
                    let wing = dx > 3 && dx < 11 && (y - (17 - dx)).abs() < 2;
                    let diamond = dx + (y - 14).abs() <= 5 && dx + (y - 14).abs() >= 3;
                    if wing || diamond {
                        egui::Color32::from_rgb(235, 187, 103)
                    } else {
                        egui::Color32::TRANSPARENT
                    }
                }
                _ => {
                    if (x - 11).pow(2) + (y - 11).pow(2) < 75 {
                        ACCENT
                    } else {
                        egui::Color32::TRANSPARENT
                    }
                }
            };
            pixels.push(pixel);
        }
    }
    let icon = ctx.load_texture(
        format!("buddy-mark-{id}"),
        egui::ColorImage::new([24, 24], pixels),
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(key, icon.clone()));
    icon
}
fn game_button<'a>(icon: &'a egui::TextureHandle, name: &str) -> egui::Button<'a> {
    egui::Button::image_and_text(
        egui::Image::from_texture((icon.id(), egui::vec2(16., 16.))),
        name.to_owned(),
    )
}
fn card_heading(ui: &mut egui::Ui, id: &str, name: &str, version: &str, status: &str) {
    ui.horizontal(|ui| {
        let icon = game_icon(ui.ctx(), id);
        ui.add(egui::Image::from_texture((icon.id(), egui::vec2(38., 38.))));
        ui.vertical(|ui| {
            ui.heading(name);
            ui.horizontal(|ui| {
                ui.weak(format!("v{version}"));
                ui.colored_label(ui.visuals().hyperlink_color, status);
            });
        });
    });
}
fn card_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::new()
        .fill(ui.visuals().widgets.noninteractive.bg_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(10)
        .inner_margin(12)
}
fn installed_card(
    ui: &mut egui::Ui,
    p: &plugins::Installed,
    release: Option<&plugins::Release>,
    busy: bool,
    previews: bool,
    active_view: bool,
    mut enabled: bool,
    running: bool,
    dir: &Path,
    action: &mut Option<CardAction>,
) {
    let width = ui.available_width();
    let mut frame = card_frame(ui);
    if active_view {
        frame = frame.stroke(egui::Stroke::new(1.0_f32, ui.visuals().hyperlink_color));
    }
    frame.show(ui, |ui| {
        ui.set_min_width((width - 26.).max(80.));
        ui.set_min_height(126.);
        card_heading(
            ui,
            &p.manifest.id,
            &p.manifest.name,
            &p.manifest.version,
            if running {
                "Game detected"
            } else {
                "Installed"
            },
        );
        ui.label(&p.manifest.description);
        ui.add_space(5.);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_sized([92., 30.], egui::Button::new("Open"))
                .clicked()
            {
                *action = Some(CardAction::Open(p.clone()));
            }
            if let Some(r) = release.filter(|r| {
                let new = semver::Version::parse(&r.version);
                let old = semver::Version::parse(&p.manifest.version);
                matches!((new,old),(Ok(n),Ok(o)) if n>o || (n==o && !plugins::installed_matches_release(p,r)))
            }) {
                if ui
                    .add_enabled(
                        !busy && (previews || !preview_release(r)) && !(active_view && r.version == p.manifest.version),
                        egui::Button::new(if preview_release(r) && !previews {
                            "Enable previews"
                        } else if r.version == p.manifest.version {
                            "Repair"
                        } else if preview_release(r) {
                            "Update preview"
                        } else {
                            "Update"
                        }),
                    )
                    .clicked()
                {
                    *action = Some(CardAction::Install(r.clone()));
                }
            }
            if let Ok(versions) = plugins::versions(dir, &p.manifest.id) {
                if versions.len() > 1 {
                    ui.menu_button("Versions", |ui| {
                        for v in versions {
                            if ui
                                .add_enabled(
                                    !busy && v.manifest.version != p.manifest.version,
                                    egui::Button::new(&v.manifest.version),
                                )
                                .clicked()
                            {
                                *action = Some(CardAction::Activate(v));
                                ui.close();
                            }
                        }
                    });
                }
            }
            if ui
                .add_enabled(
                    !game_watch::names(p).is_empty(),
                    egui::Checkbox::new(&mut enabled, "Auto-start"),
                )
                .on_hover_text(if game_watch::names(p).is_empty() {
                    "This integration has not declared its game executable."
                } else {
                    "Open inside Buddy when this game starts."
                })
                .changed()
            {
                *action = Some(CardAction::Autostart(p.manifest.id.clone(), enabled));
            }
        });
    });
}
fn available_card(
    ui: &mut egui::Ui,
    r: &plugins::Release,
    busy: bool,
    previews: bool,
    action: &mut Option<CardAction>,
) {
    let width = ui.available_width();
    card_frame(ui).show(ui, |ui| {
        ui.set_min_width((width - 26.).max(80.));
        ui.set_min_height(126.);
        let preview = preview_release(r);
        card_heading(
            ui,
            &r.id,
            &r.name,
            &r.version,
            if preview { "Preview" } else { "Available" },
        );
        ui.label(&r.description);
        ui.add_space(5.);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !busy && (previews || !preview),
                    egui::Button::new(if preview && !previews {
                        "Enable previews"
                    } else if preview {
                        "Install preview"
                    } else {
                        "Install"
                    }),
                )
                .clicked()
            {
                *action = Some(CardAction::Install(r.clone()));
            }
            if !r.author.is_empty() {
                ui.weak(&r.author);
            }
            if r.homepage.starts_with("https://") {
                ui.hyperlink_to("Project", &r.homepage);
            }
        });
    });
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let popup = egui::Popup::is_any_open(ctx);
        self.pad
            .poll(ctx, input, self.manager || popup || self.network.open);
        if self.network.open {
            return;
        }
        if self.pad.back
            && (popup || self.settings || ctx.memory(|m| m.has_focus(egui::Id::new("catalog-url"))))
        {
            if !popup && !ctx.memory(|m| m.has_focus(egui::Id::new("catalog-url"))) {
                self.settings = false;
            }
            input.events.retain(|e| {
                !matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::Escape,
                        ..
                    }
                )
            });
            if popup {
                egui::Popup::close_all(ctx);
            } else {
                ctx.memory_mut(|m| m.stop_text_input());
            }
        }
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.network.show(ctx, &self.root) {
            return;
        }
        if !self.initialized {
            self.initialized = true;
            self.refresh(ctx);
        }
        if let Some(plugin) = self.initial.take() {
            self.open(&plugin, ctx);
        }
        self.receive(ctx);
        self.watch(ctx);
        let general = buddy_plugin_api::General {
            scale_step: self.prefs.scale_step,
            prerelease: self.prefs.prerelease,
        };
        if !self.manager
            && let Some(view) = &mut self.preview
        {
            // One compact switcher in the independently reserved footer.
            // Never paint a second Games row over a plugin's own header.
            let mut switch = None;
            let mut manage = false;
            let popup_was_open = egui::Popup::is_any_open(ctx);
            egui::TopBottomPanel::bottom("embedded-platform-status")
                .exact_height(20.)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.weak("Buddy");
                        let icon = game_icon(ctx, &view.id);
                        let select = ui.add(game_button(&icon, &view.name));
                        if self.pad.switch {
                            egui::Popup::open_id(ctx, egui::Popup::default_response_id(&select));
                        }
                        egui::Popup::menu(&select).show(|ui| {
                            self.theme.apply(ui);
                            ui.set_min_width(158.);
                            for game in &self.installed {
                                let icon = game_icon(ctx, &game.manifest.id);
                                let button = ui.add(
                                    game_button(&icon, &game.manifest.name)
                                        .selected(game.manifest.id == view.id),
                                );
                                if self.pad.switch && game.manifest.id == view.id {
                                    button.request_focus();
                                }
                                if button.clicked() {
                                    switch = Some(game.clone());
                                    ui.close();
                                }
                            }
                            ui.separator();
                            if ui.button("Plugin Manager").clicked() {
                                manage = true;
                                ui.close();
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.network.needs_attention()
                                && ui.button("Networking stopped · Review").clicked()
                            {
                                self.network.open = true;
                                ctx.request_repaint();
                            }
                            ui.weak(format!(
                                "v{} · API {}",
                                env!("CARGO_PKG_VERSION"),
                                plugins::API
                            ));
                        });
                    });
                });
            let popup_active = self.pad.back
                || popup_was_open
                || egui::Popup::is_any_open(ctx)
                || switch.is_some()
                || manage;
            if let Some([w, h]) = view.fit {
                let size = ctx.available_rect().size() * ctx.zoom_factor();
                let scale = viewer_scale(
                    size,
                    [w, h],
                    ctx.native_pixels_per_point().unwrap_or(1.),
                    gamescope(),
                );
                let scale = (scale * general.percent() as f32 / 100.)
                    .min(size.x / w)
                    .min(size.y / h)
                    .max(0.25);
                if (scale - ctx.zoom_factor()).abs() > 0.001 && switch.is_none() && !manage {
                    ctx.set_zoom_factor(scale);
                    // Do not send an intermediate undersized viewport to a
                    // game with its own legacy fit logic. Eguis new scale is
                    // applied on the next frame.
                    ctx.request_repaint();
                    return;
                }
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(egui::Color32::from_rgb(19, 18, 24)))
                .show(ctx, |ui| {
                    view.draw(
                        ui,
                        self.multiple,
                        general,
                        self.network.mode(),
                        !popup_active && !self.pad.held,
                    )
                });
            if std::mem::take(&mut view.open_network) {
                self.network.open = true;
                ctx.request_repaint();
            }
            let change = view.change.take();
            if manage {
                self.manager = true;
                ctx.request_repaint();
            }
            if view.failed {
                self.message = format!(
                    "{} stopped responding. Reopen it or choose another version.",
                    view.name
                );
                self.preview = None;
                identity::apply(ctx, None);
                self.theme = Default::default();
                ctx.set_fonts(Default::default());
                self.manager = true;
                ctx.request_repaint();
            } else if std::mem::take(&mut view.games)
                || (ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Comma))
                    && !view.native)
            {
                self.manager = true;
                ctx.request_repaint();
            }
            if let Some(new) = change
                && new != general
            {
                self.prefs.scale_step = new.scale_step.clamp(-2, 4);
                self.prefs.prerelease = new.prerelease;
                self.save();
                ctx.request_repaint();
            }
            if let Some(game) = switch {
                self.open(&game, ctx);
            }
            return;
        }
        if (ctx.zoom_factor() - 1.).abs() > 0.001 {
            ctx.set_zoom_factor(1.);
        }
        self.multiple = self.installed.len() > 1;
        egui::TopBottomPanel::top("header")
            .frame(
                self.theme
                    .frame(egui::Frame::side_top_panel(&ctx.style()), false),
            )
            .show(ctx, |ui| {
                self.theme.apply(ui);
                ui.horizontal(|ui| {
                    ui.heading(egui::RichText::new("Buddy").color(ACCENT));
                    ui.weak(concat!("v", env!("CARGO_PKG_VERSION")));
                    if let Some(view) = &self.preview {
                        let active = self
                            .installed
                            .iter()
                            .find(|p| p.manifest.id == view.id)
                            .map(|p| p.manifest.version.as_str());
                        let label = resume_label(&view.name, &view.version, active);
                        if ui.button(label).clicked()
                            || ctx.input(|i| i.key_pressed(egui::Key::Escape))
                        {
                            self.manager = false;
                            ctx.request_repaint();
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.selectable_label(self.settings, "Settings").clicked() {
                            self.settings = !self.settings;
                        }
                    });
                });
            });
        egui::TopBottomPanel::bottom("status")
            .frame(
                self.theme
                    .frame(egui::Frame::side_top_panel(&ctx.style()), false),
            )
            .show(ctx, |ui| {
                self.theme.apply(ui);
                ui.horizontal(|ui| {
                    if self.busy {
                        ui.spinner();
                    }
                    ui.label(self.scan_status.as_deref().unwrap_or(&self.message));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(hint) = self.pad.family {
                            ui.weak(hint);
                        } else {
                            ui.weak(format!(
                                "Plugin API {} • {}",
                                plugins::API,
                                plugins::target()
                            ));
                        }
                    });
                });
            });
        egui::CentralPanel::default()
            .frame(
                self.theme
                    .frame(egui::Frame::central_panel(&ctx.style()), true),
            )
            .show(ctx, |ui| {
                self.theme.apply(ui);
                self.home(ui, ctx);
            });
    }
}

// Keep the running view and its edits until the user explicitly opens the new version.
fn resume_label(name: &str, running: &str, active: Option<&str>) -> String {
    if active.is_some_and(|version| version != running) {
        format!("‹ Resume {name} v{running}")
    } else {
        format!("‹ Back to {name}")
    }
}

#[test]
fn returning_to_a_running_plugin_identifies_outdated_views() {
    assert_eq!(resume_label("Game", "1.0", Some("1.0")), "‹ Back to Game");
    assert_eq!(
        resume_label("Game", "1.0", Some("1.1")),
        "‹ Resume Game v1.0"
    );
    assert_eq!(
        resume_label("Game", "1.1", Some("1.0")),
        "‹ Resume Game v1.1"
    );
}

fn main() -> eframe::Result<()> {
    let root = std::env::var_os("BUDDY_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            directories::ProjectDirs::from("io", "Buddy", "Buddy")
                .expect("local data directory")
                .data_local_dir()
                .join("platform-v1")
        });
    match network::command(&root) {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        Err(e) => {
            eprintln!("Buddy: {e}");
            std::process::exit(1);
        }
    }
    let mut app = App::new(root);
    let installed = app.installed.clone();
    app.multiple = installed.len() > 1;
    let game = std::env::args().skip_while(|a| a != "--game").nth(1);
    let initial = (!std::env::args().any(|a| a == "--manager"))
        .then(|| {
            choose(
                &installed,
                game.as_deref().or(app.prefs.last_game.as_deref()),
                |p| &p.manifest.id,
            )
            .cloned()
        })
        .flatten();
    let window = initial.as_ref().and_then(embedded::window);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(egui::IconData::default())
            .with_fullscreen(gamescope())
            .with_inner_size(window.as_ref().map_or([850., 550.], |w| w.size))
            .with_min_inner_size(window.as_ref().map_or([520., 360.], |w| w.minimum)),
        ..Default::default()
    };
    eframe::run_native(
        "Buddy",
        options,
        Box::new(move |_| {
            app.initial = initial;
            Ok(Box::new(app))
        }),
    )
}

fn choose<'a, T>(games: &'a [T], last: Option<&str>, id: impl Fn(&T) -> &str) -> Option<&'a T> {
    games
        .iter()
        .find(|p| Some(id(p)) == last)
        .or_else(|| games.first())
}
#[test]
fn startup_resumes_an_installed_game_and_recovers_after_removal() {
    let games = ["one", "two"];
    assert_eq!(choose(&games, Some("two"), |s| *s), Some(&"two"));
    assert_eq!(choose(&games, Some("removed"), |s| *s), Some(&"one"));
    assert_eq!(choose(&games[..1], None, |s| *s), Some(&"one"));
    assert_eq!(choose(&games[..0], None, |s| *s), None);
}

#[test]
fn gamescope_uses_framebuffer_size_once() {
    for dpi in [1., 1.4167, 2.17] {
        let fit = [760., 520.];
        let tv = viewer_scale(egui::vec2(3840., 2160.) / dpi, fit, dpi, true);
        assert!((tv * dpi - 2160. / 885.).abs() < 0.001);
        let deck = viewer_scale(egui::vec2(1280., 800.) / dpi, fit, dpi, true);
        assert!((deck * dpi - 1280. / 1200.).abs() < 0.001);
        assert_eq!(viewer_scale(egui::vec2(1260., 864.), fit, dpi, false), 1.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_preferences_and_auto_start_are_compatible() {
        let tmp = tempfile::tempdir().unwrap();
        let prefs: Preferences = serde_json::from_str(
            r#"{"catalog":"https://example.com/index.json","prerelease":false}"#,
        )
        .unwrap();
        assert!(prefs.autostart.is_empty());
        let mut prefs = prefs;
        prefs.autostart.insert("dota2".into());
        atomic_json(&tmp.path().join("manager.json"), &prefs).unwrap();
        let saved: Preferences =
            serde_json::from_slice(&std::fs::read(tmp.path().join("manager.json")).unwrap())
                .unwrap();
        assert!(saved.autostart.contains("dota2"));
    }
    fn release(id: &str, version: &str, preview: bool) -> plugins::Release {
        plugins::Release {
            id: id.into(),
            name: id.into(),
            version: version.into(),
            api: plugins::API,
            description: "A game integration with a short description.".into(),
            author: "Buddy".into(),
            homepage: "https://example.com".into(),
            prerelease: preview,
            packages: vec![plugins::Package {
                target: plugins::target().into(),
                url: "https://example.com/game.zip".into(),
                sha256: "a".repeat(64),
                entrypoint: "plugin.exe".into(),
            }],
        }
    }

    #[test]
    fn catalog_cache_and_preview_selection() {
        let tmp = tempfile::tempdir().unwrap();
        let releases = vec![
            release("dota2", "0.1.2-rc2", true),
            release("ravenswatch", "0.4.1", false),
            release("ravenswatch", "0.5.0-rc1", true),
        ];
        let snapshot = CatalogCache {
            source: DEFAULT_CATALOG.into(),
            releases,
        };
        atomic_json(&tmp.path().join("catalog-cache.json"), &snapshot).unwrap();
        let cached = load_cache(tmp.path(), DEFAULT_CATALOG);
        assert_eq!(cached.len(), 3);
        assert!(load_cache(tmp.path(), "https://other.invalid/catalog.json").is_empty());
        let stable = plugins::select_releases(cached.clone(), false).unwrap();
        assert_eq!(
            stable.iter().find(|r| r.id == "dota2").unwrap().version,
            "0.1.2-rc2"
        );
        assert_eq!(
            stable
                .iter()
                .find(|r| r.id == "ravenswatch")
                .unwrap()
                .version,
            "0.4.1"
        );
        assert_eq!(
            plugins::select_releases(cached.clone(), true)
                .unwrap()
                .iter()
                .find(|r| r.id == "ravenswatch")
                .unwrap()
                .version,
            "0.5.0-rc1"
        );
    }

    #[test]
    fn home_renders_cards_at_both_window_sizes() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::new(tmp.path().to_path_buf());
        app.available = vec![
            release("dota2", "0.1.2-rc2", true),
            release("ravenswatch", "0.4.1", false),
        ];
        app.installed.push(plugins::Installed {
            dir: tmp.path().to_path_buf(),
            manifest: plugins::Manifest {
                id: "dota2".into(),
                name: "Dota 2".into(),
                version: "0.1.2-rc2".into(),
                api: plugins::API,
                target: plugins::target().into(),
                entrypoint: "dk2b.exe".into(),
                description: "Game recorder and replay analytics".into(),
                author: "Buddy".into(),
                homepage: "https://example.com".into(),
                game_processes: vec![],
            },
        });
        for size in [[520., 360.], [850., 550.]] {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.home(ui, ctx));
            });
            assert!(!output.shapes.is_empty());
        }
        let processes = BTreeSet::from(["dota2.exe".to_owned()]);
        assert!(game_watch::active(&app.installed, &BTreeSet::new(), &processes).is_empty());
        assert_eq!(
            game_watch::active(
                &app.installed,
                &BTreeSet::from(["dota2".to_owned()]),
                &processes
            ),
            BTreeSet::from(["dota2".to_owned()])
        );
    }
}

#[cfg(test)]
#[test]
#[ignore = "downloads real official packages into an explicitly provided, new preview profile"]
fn prepare_live_preview_profile() {
    let root =
        PathBuf::from(std::env::var_os("BUDDY_TEST_NEW_PROFILE").expect("set new preview path"));
    assert!(
        root.is_absolute() && !root.exists(),
        "preview path must be new"
    );
    std::fs::create_dir_all(&root).unwrap();
    let releases =
        plugins::select_releases(plugins::catalog_all(DEFAULT_CATALOG).unwrap(), true).unwrap();
    for id in ["dota2", "ravenswatch"] {
        let r = releases.iter().find(|r| r.id == id).unwrap();
        let p = plugins::install(&root.join("plugins"), r).unwrap();
        assert!(plugins::installed_matches_release(&p, r));
        println!("Verified {} {}", p.manifest.name, p.manifest.version);
    }
    let prefs = Preferences {
        prerelease: true,
        ..Default::default()
    };
    atomic_json(&root.join("manager.json"), &prefs).unwrap();
    atomic_json(
        &root.join("catalog-cache.json"),
        &CatalogCache {
            source: DEFAULT_CATALOG.into(),
            releases,
        },
    )
    .unwrap();
}
