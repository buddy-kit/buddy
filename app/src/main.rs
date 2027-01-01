#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod chat_ui;
mod embedded;
mod footer;
mod game_watch;
mod identity;
mod network;
mod notifications;
mod overlay_settings;
mod pad;
mod plugins;
mod social_ui;
mod steam_profile;
#[cfg(any(windows, target_os = "linux"))]
mod tray;
#[cfg(windows)]
mod taskbar;
mod theme;
mod updater;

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
    InstallProgress(plugins::InstallProgress),
    Install(anyhow::Result<plugins::Installed>),
    Processes(std::io::Result<BTreeSet<String>>),
}
struct Transfer {
    name: String,
    version: String,
    phase: plugins::InstallProgress,
}
impl Transfer {
    fn details(&self) -> (String, Option<f32>) {
        use plugins::InstallProgress::*;
        let prefix = format!("{} {}", self.name, self.version);
        let mib = |bytes: u64| bytes as f64 / (1024. * 1024.);
        match self.phase {
            Downloading {
                received,
                expected: Some(total),
            } if total > 0 => {
                let fraction = (received as f64 / total as f64).clamp(0., 1.);
                (
                    format!(
                        "Downloading {prefix} | {:.1}/{:.1} MiB ({:.0}%)",
                        mib(received),
                        mib(total),
                        fraction * 100.
                    ),
                    Some(fraction as f32),
                )
            }
            Downloading { received, .. } => (
                format!("Downloading {prefix} | {:.1} MiB", mib(received)),
                None,
            ),
            Verifying => (format!("Verifying {prefix}"), None),
            Installing => (format!("Installing {prefix}"), None),
        }
    }
}
enum CardAction {
    Open(plugins::Installed),
    Install(plugins::Release),
    Activate(plugins::Installed),
    Autostart(String, bool),
}

struct App {
    updater: updater::State,
    overlay_settings: overlay_settings::Panel,
    network: network::Settings,
    social: social_ui::Social,
    notices: notifications::Notifications,
    root: PathBuf,
    #[cfg(windows)]
    taskbar: taskbar::TaskbarIdentity,
    prefs: Preferences,
    available: Vec<plugins::Release>,
    installed: Vec<plugins::Installed>,
    tx: mpsc::Sender<Done>,
    rx: mpsc::Receiver<Done>,
    busy: bool,
    transfer: Option<Transfer>,
    message: String,
    initialized: bool,
    catalog_state: &'static str,
    catalog_source: String,
    catalog_draft: String,
    settings: bool,
    preview: Option<embedded::Preview>,
    replay: Option<embedded::ChatReplay>,
    // Never spawn another Dota UI while its advertised background child lives.
    retained_dota: Option<embedded::Preview>,
    #[cfg(any(windows, target_os = "linux"))]
    tray: Option<tray::Tray>,
    #[cfg(any(windows, target_os = "linux"))]
    close_pending: bool,
    #[cfg(any(windows, target_os = "linux"))]
    tray_hidden: bool,
    #[cfg(any(windows, target_os = "linux"))]
    exiting: bool,
    initial: Option<plugins::Installed>,
    pad: pad::Pad,
    host_help: bool,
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

// Host screens share the game's physical size on high-DPI Gamescope displays.
fn fit_host(ctx: &egui::Context) {
    let zoom = viewer_scale(
        ctx.content_rect().size() * ctx.zoom_factor(),
        [760., 520.],
        ctx.native_pixels_per_point().unwrap_or(1.),
        gamescope(),
    );
    if (zoom - ctx.zoom_factor()).abs() > 0.001 {
        ctx.set_zoom_factor(zoom);
    }
}

// Keep focus independent from the selected value and skip disabled rows.
fn focus_rows(
    ui: &egui::Ui,
    rows: &[Vec<egui::Response>],
    initial: Option<egui::Id>,
    entering: bool,
) {
    if rows.is_empty() || buddy_widgets::keyboard::is_open(ui.ctx()) {
        return;
    }
    let delta = ui.input(|i| {
        i.key_pressed(egui::Key::ArrowDown) as isize - i.key_pressed(egui::Key::ArrowUp) as isize
    });
    if delta != 0 {
        ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    }
    let focus = ui.memory(|m| m.focused());
    let index = rows
        .iter()
        .enumerate()
        .find_map(|(i, row)| row.iter().position(|b| Some(b.id) == focus).map(|j| (i, j)));
    let selected = if let Some((i, j)) = index.filter(|_| !entering) {
        let row = &rows[i.saturating_add_signed(delta).min(rows.len() - 1)];
        &row[j.min(row.len() - 1)]
    } else {
        rows.iter()
            .flatten()
            .find(|r| Some(r.id) == initial)
            .unwrap_or(&rows[0][0])
    };
    if !selected.has_focus() {
        selected.request_focus();
        ui.ctx().request_repaint();
    }
    if !ui.clip_rect().contains_rect(selected.rect) {
        selected.scroll_to_me(None);
    }
}

fn follow_focus(ui: &egui::Ui) {
    if let Some(id) = ui.ctx().memory(|m| m.focused())
        && let Some(r) = ui.ctx().read_response(id)
        && r.layer_id == ui.layer_id()
        && r.rect.intersects(ui.min_rect())
        && !ui.clip_rect().contains_rect(r.rect)
    {
        ui.scroll_to_rect(r.rect.expand(4.), None);
    }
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
            updater: updater::State::new(updater::Handoff::default()),
            overlay_settings: Default::default(),
            network: network::Settings::new(&root),
            social: Default::default(),
            notices: Default::default(),
            root,
            #[cfg(windows)]
            taskbar: Default::default(),
            prefs,
            available,
            installed,
            tx,
            rx,
            busy: false,
            transfer: None,
            message: String::new(),
            initialized: false,
            catalog_state,
            catalog_source,
            catalog_draft,
            settings: false,
            preview: None,
            replay: None,
            retained_dota: None,
            #[cfg(any(windows, target_os = "linux"))]
            tray: None,
            #[cfg(any(windows, target_os = "linux"))]
            close_pending: false,
            #[cfg(any(windows, target_os = "linux"))]
            tray_hidden: false,
            #[cfg(any(windows, target_os = "linux"))]
            exiting: false,
            initial: None,
            pad: Default::default(),
            host_help: false,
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
            let result = plugins::install_with_progress(&dir, &release, |progress| {
                let _ = tx.send(Done::InstallProgress(progress));
                ctx.request_repaint();
            });
            let _ = tx.send(Done::Install(result));
            ctx.request_repaint();
        });
    }
    fn open(&mut self, p: &plugins::Installed, ctx: &egui::Context) {
        self.open_view(p, ctx, None);
    }
    fn open_view(&mut self, p: &plugins::Installed, ctx: &egui::Context, share: Option<&Path>) {
        if share.is_some()
            || !self.preview.as_ref().is_some_and(|v| {
                v.id == p.manifest.id && v.version == p.manifest.version && !v.failed
            })
        {
            // A running Dota owns the singleton Vulkan endpoint and hotkeys.
            // Upgrade that child on restart rather than racing the old process.
            if p.manifest.id == "dota2" && [self.preview.as_ref(), self.retained_dota.as_ref()]
                .into_iter().flatten().any(|v| v.background && v.id == p.manifest.id && v.version != p.manifest.version && !v.failed)
            {
                self.message = "Restart Buddy to switch the active Dota version.".into();
                self.manager = true;
                ctx.request_repaint();
                return;
            }
            // Shared report links have a startup-only argument. A deliberate share
            // open may replace the Dota instance, but must first release ownership.
            if share.is_some() && p.manifest.id == "dota2" {
                let mut stopped = true;
                if self.preview.as_ref().is_some_and(|v| v.background && v.id == p.manifest.id) {
                    stopped &= self.preview.take().unwrap().shutdown();
                }
                if let Some(v) = self.retained_dota.take() { stopped &= v.shutdown(); }
                if !stopped {
                    self.message = "Dota Buddy is still stopping. Please reopen the shared report.".into();
                    self.manager = true;
                    ctx.request_repaint();
                    return;
                }
            }
            let retained_matches = share.is_none() && self.retained_dota.as_ref().is_some_and(|v| {
                v.id == p.manifest.id && v.version == p.manifest.version && !v.failed
            });
            let view = if retained_matches {
                self.retained_dota.take().expect("matching retained Dota")
            } else {
                match embedded::Preview::spawn(p, ctx, &self.root, share) {
                    Ok(view) => view,
                    Err(e) => {
                        self.message = format!("Could not open {}: {e}", p.manifest.name);
                        return;
                    }
                }
            };
            if let Some(old) = self.preview.replace(view) {
                if old.background && !old.failed {
                    self.retained_dota = Some(old);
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
                Done::InstallProgress(progress) => {
                    if let Some(transfer) = &mut self.transfer {
                        transfer.phase = progress;
                    }
                }
                Done::Install(result) => {
                    self.busy = false;
                    self.transfer = None;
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
        #[cfg(any(windows, target_os = "linux"))]
        if ui.button("Exit Buddy").clicked() {
            self.exit_platform(ctx);
            return;
        }
        if ui
            .button(format!("Networking · {}", self.network.mode().label()))
            .clicked()
        {
            self.network.open = true;
            ctx.request_repaint();
        }
        ui.group(|ui| {
            ui.label("Catalog source");
            let id=egui::Id::new("catalog-url");
            let gate=buddy_widgets::keyboard::before_field(ctx,id,&mut self.catalog_draft,false);
            let field=ui.add(
                egui::TextEdit::singleline(&mut self.catalog_draft)
                    .id(id).char_limit(2048)
                    .desired_width(f32::INFINITY),
            );
            buddy_widgets::keyboard::after_field(ui,&field,&self.catalog_draft,buddy_widgets::keyboard::Config::text(2048),gate);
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
        ui.spacing_mut().item_spacing.y = 7.;
        #[cfg(windows)]
        {
            let overlay_status=self.preview.as_ref().and_then(|v|v.overlay_session.as_ref().map(|s|s.status()));
            self.overlay_settings.show(ui,&self.root,&self.installed,self.preview.as_ref().map(|v|v.id.as_str()),overlay_status);
        }
        ui.horizontal(|ui| {
            ui.heading(
                egui::RichText::new("Your games")
                    .size(24.)
                    .color(ui.visuals().strong_text_color()),
            );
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
        ui.horizontal_wrapped(|ui| {
            if !self.settings && ui
                .checkbox(&mut self.prefs.prerelease, "Preview builds")
                .on_hover_text(
                    "Allow RC installations and prefer the newest preview release when available.",
                )
                .changed()
            {
                self.save();
            }
        });
        self.updater.ui(ui, ctx);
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
                    ui.colored_label(
                        ui.visuals().hyperlink_color,
                        format!("Installed {}", installed.len()),
                    );
                    ui.separator();
                    ui.colored_label(
                        ui.visuals().hyperlink_color,
                        format!("Available {}", available.len()),
                    );
                    ui.add(egui::Separator::default().horizontal());
                });
                enum GameCard<'a> {
                    Installed(&'a plugins::Installed),
                    Available(&'a plugins::Release),
                }
                let cards: Vec<_> = installed
                    .iter()
                    .map(GameCard::Installed)
                    .chain(available.iter().map(GameCard::Available))
                    .collect();
                if cards.is_empty() {
                    ui.weak("Games will appear after the first successful catalog refresh.");
                }
                let columns = if ui.available_width() >= 650. { 2 } else { 1 };
                let dir = self.plugin_dir();
                for row in cards.chunks(columns) {
                    ui.columns(columns, |cols| {
                        for (col, card) in cols.iter_mut().zip(row) {
                            match card {
                                GameCard::Installed(p) => {
                                    let release = releases.iter().find(|r| r.id == p.manifest.id);
                                    installed_card(
                                        col,
                                        p,
                                        release,
                                        self.busy,
                                        self.prefs.prerelease,
                                        [self.preview.as_ref(), self.retained_dota.as_ref()]
                                            .into_iter().flatten().any(|v| {
                                                v.id == p.manifest.id && v.version == p.manifest.version
                                            }),
                                        self.prefs.autostart.contains(&p.manifest.id),
                                        self.active_games.contains(&p.manifest.id),
                                        &self.available,
                                        &dir,
                                        &mut action,
                                    );
                                }
                                GameCard::Available(r) => available_card(
                                    col,
                                    r,
                                    self.busy,
                                    self.prefs.prerelease,
                                    &self.available,
                                    &dir,
                                    &mut action,
                                ),
                            }
                        }
                    });
                }
                follow_focus(ui);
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
#[cfg(target_os = "windows")]
fn game_icon(
    ctx: &egui::Context,
    id: &str,
    plugin: Option<&plugins::Installed>,
) -> egui::TextureHandle {
    // Version/path/mtime distinguish upgrades and same-version repairs while
    // keeping image decoding off the per-frame path.
    let artwork = plugin.map(|p| {
        let path = p.dir.join("buddy-icon.png");
        let stamp = path
            .symlink_metadata()
            .ok()
            .map(|m| (m.len(), m.modified().ok()));
        (path, p.manifest.version.as_str(), stamp)
    });
    let key = egui::Id::new(("windows-game-art", id, artwork));
    if let Some(icon) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return icon;
    }
    let icon = identity::windows_icon(Some(id), plugin);
    let icon = ctx.load_texture(
        format!("game-art-{id}"),
        egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.rgba,
        ),
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(key, icon.clone()));
    icon
}
#[cfg(not(target_os = "windows"))]
fn game_icon(
    ctx: &egui::Context,
    id: &str,
    plugin: Option<&plugins::Installed>,
) -> egui::TextureHandle {
    let artwork = plugin.map(|p| {
        let path = p.dir.join("buddy-icon.png");
        let stamp = path
            .symlink_metadata()
            .ok()
            .map(|m| (m.len(), m.modified().ok()));
        (path, p.manifest.version.as_str(), stamp)
    });
    let key = egui::Id::new(("buddy-game-mark", id, artwork));
    if let Some(icon) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return icon;
    }
    if let Some(icon) = plugin.and_then(|p| identity::load(&p.dir)) {
        let tex = ctx.load_texture(
            format!("game-art-{id}"),
            egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            ),
            egui::TextureOptions::LINEAR,
        );
        ctx.data_mut(|d| d.insert_temp(key, tex.clone()));
        return tex;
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
fn version_labels(name: &str, version: &str) -> (String, String) {
    let host = env!("CARGO_PKG_VERSION");
    let api = plugins::API;
    (
        format!("{name} v{version} · Buddy v{host} · API {api}"),
        format!("v{version} · v{host} · API {api}"),
    )
}
#[test]
fn footer_keeps_both_versions_and_api() {
    let (full, short) = version_labels("Example", "1.2.3-rc5");
    assert!(full.starts_with("Example v1.2.3-rc5"));
    for label in [full, short] {
        assert!(label.contains(env!("CARGO_PKG_VERSION")));
        assert!(label.contains("1.2.3-rc5"));
        assert!(label.contains(&format!("API {}", plugins::API)));
    }
}

fn footer_game(
    ui: &mut egui::Ui,
    icon: &egui::TextureHandle,
    name: &str,
    active: bool,
) -> egui::Response {
    use egui::{Color32, TextStyle, vec2};
    let height = if ui.spacing().interact_size.y == crate::social_ui::drawer::LARGE_FOOTER {
        37.
    } else {
        30.
    };
    let label = ui.painter().layout_no_wrap(
        name.into(),
        TextStyle::Body.resolve(ui.style()),
        Color32::PLACEHOLDER,
    );
    let width = (label.size().x + 49.).min((ui.available_width() * 0.32).max(28.));
    let (rect, r) = ui.allocate_exact_size(vec2(width, height), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
    let p = ui.painter().with_clip_rect(rect);
    let color = if active || r.hovered() || r.has_focus() {
        social_ui::footer_highlight(ui, rect);
        ui.visuals().hyperlink_color
    } else {
        ui.visuals().weak_text_color()
    };
    egui::Image::from_texture((icon.id(), vec2(27., 27.)))
        .corner_radius(6)
        .paint_at(
            ui,
            egui::Rect::from_center_size(rect.left_center() + vec2(21.5, 0.), vec2(27., 27.)),
        );
    p.galley(
        rect.left_center() + vec2(41., -label.size().y / 2.),
        label,
        color,
    );
    r
}
fn game_button<'a>(icon: &'a egui::TextureHandle, name: &str) -> egui::Button<'a> {
    egui::Button::image_and_text(
        egui::Image::from_texture((icon.id(), egui::vec2(16., 16.))),
        name.to_owned(),
    )
}
fn card_heading(
    ui: &mut egui::Ui,
    id: &str,
    name: &str,
    status: &str,
    plugin: Option<&plugins::Installed>,
) {
    ui.horizontal(|ui| {
        let icon = game_icon(ui.ctx(), id, plugin);
        ui.add(egui::Image::from_texture((icon.id(), egui::vec2(34., 34.))));
        ui.vertical(|ui| {
            ui.heading(
                egui::RichText::new(name)
                    .size(16.)
                    .color(ui.visuals().strong_text_color()),
            );
            ui.colored_label(ui.visuals().hyperlink_color, status);
        });
    });
}
fn card_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::new()
        .fill(ui.visuals().widgets.noninteractive.bg_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(8)
        .inner_margin(8)
}
fn description(ui: &mut egui::Ui, text: &str) {
    if !text.is_empty() {
        ui.add(egui::Label::new(egui::RichText::new(text).small()).truncate())
            .on_hover_text(text);
    }
}
fn catalog_versions<'a>(all: &'a [plugins::Release], id: &str) -> Vec<&'a plugins::Release> {
    let mut releases: Vec<_> = all.iter().filter(|r| r.id == id).collect();
    releases.sort_by(|a, b| {
        semver::Version::parse(&b.version)
            .ok()
            .cmp(&semver::Version::parse(&a.version).ok())
    });
    releases.dedup_by(|a, b| a.version == b.version);
    releases
}
/// Every valid cached version can be activated offline. Every compatible
/// catalog version can be explicitly downloaded, with the existing RC opt-in.
fn versions_menu(
    ui: &mut egui::Ui,
    id: &str,
    active: Option<&plugins::Installed>,
    active_view: bool,
    busy: bool,
    previews: bool,
    all: &[plugins::Release],
    dir: &Path,
    action: &mut Option<CardAction>,
) {
    ui.menu_button("Versions", |ui| {
        ui.set_min_width(190.);
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().content_rect().height() * 0.45).min(360.))
            .show(ui, |ui| {
                let installed = plugins::versions(dir, id).unwrap_or_default();
                if !installed.is_empty() {
                    ui.weak("Installed versions");
                    for v in &installed {
                        let selected =
                            active.is_some_and(|p| p.manifest.version == v.manifest.version);
                        let text = if selected {
                            format!("v{} (active)", v.manifest.version)
                        } else {
                            format!("Activate v{}", v.manifest.version)
                        };
                        if ui
                            .add_enabled(!busy && !selected, egui::Button::new(text))
                            .clicked()
                        {
                            *action = Some(CardAction::Activate(v.clone()));
                            ui.close();
                        }
                    }
                    ui.separator();
                }
                let releases = catalog_versions(all, id);
                if releases.is_empty() {
                    ui.weak("No catalog versions available");
                } else {
                    ui.weak("Catalog versions");
                    for r in releases {
                        let local = installed.iter().find(|p| p.manifest.version == r.version);
                        let exact = local.is_some_and(|p| plugins::installed_matches_release(p, r));
                        // Repair/replace an unverified package only after the same
                        // version's currently embedded process has stopped.
                        let replacing_active =
                            active_view && active.is_some_and(|p| p.manifest.version == r.version);
                        let label = if exact {
                            format!("v{} (installed)", r.version)
                        } else if local.is_some() {
                            format!("Repair v{}", r.version)
                        } else {
                            format!("Download v{}", r.version)
                        };
                        let allowed = !busy
                            && !exact
                            && !replacing_active
                            && (previews || !preview_release(r));
                        let button = ui.add_enabled(allowed, egui::Button::new(label));
                        if button
                            .on_disabled_hover_text(if !previews && preview_release(r) {
                                "Enable Preview builds to install an RC."
                            } else if replacing_active {
                                "Close this game before repairing its active version."
                            } else {
                                "Already installed or another operation is running."
                            })
                            .clicked()
                        {
                            *action = Some(CardAction::Install(r.clone()));
                            ui.close();
                        }
                    }
                }
                follow_focus(ui);
            });
    });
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
    all: &[plugins::Release],
    dir: &Path,
    action: &mut Option<CardAction>,
) {
    let width = ui.available_width();
    let mut frame = card_frame(ui);
    if active_view {
        frame = frame.stroke(egui::Stroke::new(1.0_f32, ui.visuals().hyperlink_color));
    }
    frame.show(ui, |ui| {
        ui.set_min_width((width - 18.).max(80.));
        ui.set_min_height(100.);
        card_heading(ui, &p.manifest.id, &p.manifest.name, if running { "Game detected" } else if active_view { "Open in Buddy" } else { "Installed" }, Some(p));
        ui.horizontal_wrapped(|ui| {
            ui.weak("Installed");
            ui.monospace(format!("v{}",p.manifest.version));
            if let Some(r) = release {
                ui.separator();
                ui.weak("Available");
                ui.monospace(format!("v{}",r.version));
            }
        });
        description(ui, &p.manifest.description);
        ui.horizontal_wrapped(|ui| {
            if ui.add_sized([74., 26.], egui::Button::new("Open")).clicked() {
                *action = Some(CardAction::Open(p.clone()));
            }
            if let Some(r) = release.filter(|r| {
                let new = semver::Version::parse(&r.version);
                let old = semver::Version::parse(&p.manifest.version);
                matches!((new,old),(Ok(n),Ok(o)) if n>o || (n==o && !plugins::installed_matches_release(p,r)))
            }) {
                let label = if preview_release(r) && !previews { "Enable previews" } else if r.version == p.manifest.version { "Repair" } else { "Update" };
                if ui.add_enabled(!busy && (previews || !preview_release(r)) && !(active_view && r.version == p.manifest.version), egui::Button::new(label)).clicked() {
                    *action = Some(CardAction::Install(r.clone()));
                }
            }
            versions_menu(ui, &p.manifest.id, Some(p), active_view, busy, previews, all, dir, action);
            if ui.add_enabled(!game_watch::names(p).is_empty(), egui::Checkbox::new(&mut enabled, "Auto-start"))
                .on_hover_text(if game_watch::names(p).is_empty() { "This integration has not declared its game executable." } else { "Open inside Buddy when this game starts." }).changed() {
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
    all: &[plugins::Release],
    dir: &Path,
    action: &mut Option<CardAction>,
) {
    let width = ui.available_width();
    card_frame(ui).show(ui, |ui| {
        ui.set_min_width((width - 18.).max(80.));
        ui.set_min_height(100.);
        let preview = preview_release(r);
        card_heading(
            ui,
            &r.id,
            &r.name,
            if preview { "Preview" } else { "Available" },
            None,
        );
        ui.horizontal_wrapped(|ui| {
            ui.weak("Available");
            ui.monospace(format!("v{}", r.version));
            if !r.author.is_empty() {
                ui.separator();
                ui.weak(&r.author);
            }
        });
        description(ui, &r.description);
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
                    })
                    .min_size(egui::vec2(74., 26.)),
                )
                .clicked()
            {
                *action = Some(CardAction::Install(r.clone()));
            }
            versions_menu(ui, &r.id, None, false, busy, previews, all, dir, action);
            if r.homepage.starts_with("https://") {
                ui.hyperlink_to("Project", &r.homepage);
            }
        });
    });
}

#[cfg(any(windows, target_os = "linux"))]
impl App {
    fn exit_platform(&mut self, ctx: &egui::Context) {
        self.exiting = true;
        if let Some(view) = self.preview.take() { view.shutdown(); }
        if let Some(view) = self.retained_dota.take() { view.shutdown(); }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

}

impl App {
    fn open_chat_recording(&mut self, ctx: &egui::Context, open: chat_ui::OpenShared) {
        if let Some(p) = self.installed.iter().find(|p| {
            p.manifest.id == open.card.plugin_id
                && chat_ui::capability(p).is_some_and(|v| chat_ui::accepts(&v,&open.card.format))
        }).cloned() {
            match chat_ui::launch_viewer(ctx, &self.root, &p, open) {
                Ok(view) => { self.replay = view; ctx.request_repaint(); }
                Err(e) => self.message = format!("Could not open shared recording: {e}"),
            }
        }
    }

    fn background_chat(&mut self, ctx: &egui::Context) {
        if let Some(open) = self.social.background_chat(ctx, &self.root, &self.theme, &self.installed) {
            self.open_chat_recording(ctx, open);
        }
    }

}

#[cfg(any(windows, target_os = "linux"))]
impl App {
    fn tray_events(&mut self, ctx: &egui::Context) -> bool {
        let actions = self.tray.as_ref().map(tray::Tray::actions).unwrap_or_default();
        for action in actions {
            match action {
                tray::Action::Open => { self.tray_hidden = false; tray::restore(ctx); }
                #[cfg(target_os = "linux")]
                tray::Action::Lost if self.tray_hidden => { self.tray_hidden = false; tray::restore(ctx); }
                #[cfg(target_os = "linux")]
                tray::Action::Lost => {}
                tray::Action::Exit => {
                    self.exit_platform(ctx);
                    return true;
                }
            }
        }
        if std::mem::take(&mut self.close_pending) && !self.exiting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.tray_hidden = self.tray.as_ref().is_some_and(tray::Tray::reachable);
            ctx.send_viewport_cmd(tray::close_command(self.tray_hidden));
        }
        false
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.close_pending |= tray::intercept_root_close(input, self.exiting);
        }
        if !self.manager {self.overlay_settings.cancel();}
        if cfg!(windows) && self.manager && self.overlay_settings.raw(&self.root,input) { self.pad.poll(ctx,input,true); if self.pad.back {self.overlay_settings.cancel();self.pad.back=false;} input.events.retain(|e|!matches!(e,egui::Event::Key{..}|egui::Event::Text(_))); ctx.request_repaint(); return; }
        self.pad.osk=buddy_widgets::keyboard::is_open(ctx);
        if self.replay.is_some() {
            self.pad.footer = false;
            self.pad.chat = true;
            self.pad.invite = false;
            self.pad.roster = false;
            self.pad.row_navigation = true;
            self.pad.poll(ctx, input, true);
            let captured=buddy_widgets::keyboard::capture_raw(ctx,input,self.pad.keyboard_input());
            if captured.back {self.pad.back=false;}
            return;
        }
        let popup = egui::Popup::is_any_open(ctx);
        let picker = self.social.picker.is_some();
        let footer = self.social.expanded() && !self.network.open;
        self.pad.footer = footer;
        self.pad.chat = footer && !picker && self.social.chat_modal();
        self.pad.row_navigation = self.network.open || picker || self.social.settings_active();
        self.pad.invite = footer && !picker && self.social.invite_active();
        self.pad.roster = footer && !picker && self.social.roster_active() && !self.pad.chat;
        let offer = self.social.offer_active();
        self.pad.row_navigation |= offer;
        self.pad.poll(
            ctx,
            input,
            self.manager || popup || self.network.open || offer || footer,
        );
        let captured=buddy_widgets::keyboard::capture_raw(ctx,input,self.pad.keyboard_input());
        if captured.back {self.pad.back=false;}
        self.social.device = self.pad.device.filter(|_| !self.pad.keyboard);
        self.social.mouse = self.pad.mouse;
        if self.network.open || offer {
            self.host_help = false;
            return;
        }
        let pressed = |key| {
            input.events.iter().any(|e| {
                matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, .. } if *k == key)
            })
        };
        // A focused plugin editor (including shortcut recording) owns its
        // physical keystrokes; the host must not turn F7 into a social menu.
        let plugin_keyboard = !self.manager && !footer && !popup
            && self.preview.as_ref().is_some_and(embedded::Preview::wants_keyboard);
        let menu = input.focused && (self.pad.social || (!plugin_keyboard && pressed(egui::Key::F7)));
        let help = input.focused && (self.pad.help || pressed(egui::Key::F1));
        if self.host_help || (help && (footer || self.manager) && !popup) {
            let click = input
                .events
                .iter()
                .any(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. }));
            if !self.host_help || help || menu || pressed(egui::Key::Escape) || click {
                self.host_help = !self.host_help;
                ctx.request_repaint();
            }
            input.events.clear();
            return;
        }
        if menu || self.pad.switch {
            buddy_widgets::keyboard::cancel(ctx);
            egui::Popup::close_all(ctx);
            ctx.memory_mut(|m| m.stop_text_input());
            if menu {
                if footer {
                    self.social.dismiss();
                } else {
                    self.social.toggle();
                }
            } else {
                let at = self
                    .preview
                    .as_ref()
                    .and_then(|v| self.installed.iter().position(|g| g.manifest.id == v.id))
                    .unwrap_or(self.installed.len());
                self.social.change_section(if self.manager {
                    self.installed.len()
                } else {
                    at
                });
            }
            input.events.clear();
            ctx.request_repaint();
            return;
        }
        if footer {
            return;
        }
        if self.manager
            && !popup
            && (self.pad.tab || pressed(egui::Key::PageUp) || pressed(egui::Key::PageDown))
        {
            self.settings = !self.settings;
            ctx.memory_mut(|m| m.stop_text_input());
            input.events.clear();
            ctx.request_repaint();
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

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(any(windows, target_os = "linux"))]
        if self.tray_events(ctx) || self.exiting { return; }
        if self.updater.tick(ctx) {
            self.replay = None;
            if let Some(view) = self.preview.take() { view.shutdown(); }
            if let Some(view) = self.retained_dota.take() { view.shutdown(); }
            #[cfg(any(windows, target_os = "linux"))]
            { self.exiting = true; }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        self.pad.schedule_poll(ctx);
        self.social.update(ctx, &self.root, self.network.mode(), &self.installed);
        if let Some(peer) = self.notices.take_activation() {
            if self.social.activate_chat(&peer, self.replay.is_none() && !self.network.open) {
                #[cfg(any(windows, target_os = "linux"))]
                {
                    self.tray_hidden = false;
                    tray::restore(ctx);
                }
                #[cfg(not(any(windows, target_os = "linux")))]
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }

                ctx.request_repaint();
            }
        }
        let any_focused = ctx.input(|i| i.focused) || self.social.chat_focused();
        for (peer, name, count) in self.social.take_chat_notices() {
            let text = if count == 1 { format!("New message from {name}") }
            else { format!("{count} new messages from {name}") };
            self.notices.push_chat(ctx, peer, buddy_plugin_api::notifications::Notice::new(
                buddy_plugin_api::notifications::Kind::Info, text), any_focused);
        }
        if let Some(replay) = &mut self.replay {
            let device = self.pad.device.filter(|_| !self.pad.keyboard);
            if replay.build_dialog(ctx, &self.root, &self.theme, &self.installed, device) {
                self.background_chat(ctx);
                self.notices.show(ctx, &self.theme);
                return;
            }
            if replay.draw(ctx, self.network.mode()) {
                self.replay = None;
            }
            self.background_chat(ctx);
            self.notices.show(ctx, &self.theme);
            return;
        }
        if self.network.show(
            ctx,
            &self.root,
            &self.theme,
            self.pad.device.is_some() && !self.pad.keyboard,
        ) {
            self.background_chat(ctx);
            self.notices.show(ctx, &self.theme);
            return;
        }
        if !self.initialized {
            self.initialized = true;
            self.refresh(ctx);
        }
        if let Some(plugin) = self.initial.take() {
            self.open(&plugin, ctx);
        }
        #[cfg(windows)]
        self.taskbar.sync(
            _frame,
            &self.root,
            self.installed
                .iter()
                .find(|p| Some(p.manifest.id.as_str()) == self.prefs.last_game.as_deref()),
        );
        self.receive(ctx);
        self.watch(ctx);

        self.social.extra = self
            .preview
            .as_mut()
            .and_then(|view| view.prompts.load(ctx, self.social.device, true));
        self.social.glyphs = self
            .preview
            .as_mut()
            .filter(|_| self.social.expanded())
            .and_then(|view| view.prompts.texture(ctx, self.social.device));
        self.social.chat_context(
            self.preview.as_ref().map(|view| view.name.as_str()),
            self.network.mode(),
        );
        let handling_chat = self.social.expanded() || self.social.offer_active();
        if let Some(open) = self.social.windows(ctx, &self.root, &self.theme, &self.installed) {
            self.open_chat_recording(ctx, open);
        }
        let general = buddy_plugin_api::General {
            scale_step: self.prefs.scale_step,
            prerelease: self.prefs.prerelease,
        };
        if self.host_help {
            footer::controls(ctx, &self.social, &self.theme);
        }
        let picked = footer::picker(ctx, &mut self.social, &self.theme, &self.installed);
        if !self.manager
            && let Some(view) = &mut self.preview
        {
            // One compact switcher in the independently reserved footer.
            // Never paint a second Games row over a plugin's own header.
            let switch = picked.and_then(|i| self.installed.get(i)).cloned();
            let manage = picked == Some(self.installed.len());
            let popup_was_open = egui::Popup::is_any_open(ctx);
            let expanded = self.social.expanded();
            egui::TopBottomPanel::bottom("embedded-platform-status")
                .frame(self.theme.status_frame(&ctx.style(), true, expanded))
                .exact_height(self.social.footer_height())
                .show(ctx, |ui| {
                    self.theme
                        .status_style(ui, true, self.social.footer_height());
                    ui.horizontal(|ui| {
                        if self.social.footer(ui, &self.theme, self.network.mode()) {
                            self.network.open = true;
                            ctx.request_repaint();
                        }
                        if let Some(offline) = self.social.take_network_change() {
                            if let Err(e) = self.network.set_social_offline(&self.root, offline) {
                                self.social.network_error(e.to_string());
                            }
                            ctx.request_repaint();
                        }
                        let icon = game_icon(
                            ctx,
                            &view.id,
                            self.installed.iter().find(|p| {
                                p.manifest.id == view.id && p.manifest.version == view.version
                            }),
                        );
                        let select =
                            footer_game(ui, &icon, &view.name, self.social.picker.is_some());
                        if select.clicked() {
                            self.social.picker = Some(
                                self.installed
                                    .iter()
                                    .position(|g| g.manifest.id == view.id)
                                    .unwrap_or(0),
                            );
                            ctx.request_repaint();
                        }
                        if expanded {
                            self.social.bumper(ui, true);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.network.needs_attention()
                                && ui.button("Networking stopped · Review").clicked()
                            {
                                self.network.open = true;
                                ctx.request_repaint();
                            }
                            if expanded && self.social.device.is_some() {
                                self.social.guide(ui);
                                return;
                            }
                            let (full, compact) = version_labels(&view.name, &view.version);
                            let width = ui.available_width();
                            let font = egui::TextStyle::Small.resolve(ui.style());
                            let fits = ui
                                .painter()
                                .layout_no_wrap(
                                    full.clone(),
                                    font.clone(),
                                    ui.visuals().weak_text_color(),
                                )
                                .size()
                                .x
                                <= width;
                            let text = if fits { &full } else { &compact };
                            ui.add(
                                egui::Label::new(egui::RichText::new(text).font(font).weak())
                                    .truncate(),
                            )
                            .on_hover_text(full);
                        });
                    });
                });
            let popup_active = handling_chat
                || self.social.expanded()
                || self.social.offer_active()
                || self.pad.social
                || self.pad.back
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
            for notice in view.take_notifications() {
                self.notices.push(&view.name, notice, any_focused);
            }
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
                #[cfg(target_os = "windows")]
                identity::apply(
                    ctx,
                    self.installed
                        .iter()
                        .find(|p| Some(p.manifest.id.as_str()) == self.prefs.last_game.as_deref()),
                );
                #[cfg(not(target_os = "windows"))]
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
            self.notices.show(ctx, &self.theme);
            return;
        }
        if let Some(game) = picked.and_then(|i| self.installed.get(i)).cloned() {
            self.open(&game, ctx);
            ctx.request_repaint();
            return;
        }
        fit_host(ctx);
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
                            || (!handling_chat
                                && !self.social.active()
                                && ctx.input(|i| i.key_pressed(egui::Key::Escape)))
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
        let expanded = self.social.expanded();
        egui::TopBottomPanel::bottom("status")
            .frame(self.theme.status_frame(&ctx.style(), false, expanded))
            .exact_height(self.social.footer_height())
            .show(ctx, |ui| {
                self.theme
                    .status_style(ui, false, self.social.footer_height());
                ui.horizontal(|ui| {
                    if self.social.footer(ui, &self.theme, self.network.mode()) {
                        self.network.open = true;
                        ctx.request_repaint();
                    }
                    if let Some(offline) = self.social.take_network_change() {
                        if let Err(e) = self.network.set_social_offline(&self.root, offline) {
                            self.social.network_error(e.to_string());
                        }
                        ctx.request_repaint();
                    }
                    if expanded {
                        if ui
                            .selectable_label(self.social.picker.is_some(), "Plugins")
                            .clicked()
                        {
                            self.social.change_section(self.installed.len());
                        }
                        self.social.bumper(ui, true);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.social.device.is_some() {
                                self.social.guide(ui)
                            } else {
                                ui.weak(format!("Buddy v{} · API {}", env!("CARGO_PKG_VERSION"), plugins::API));
                            }
                        });
                        return;
                    }
                    ui.separator();
                    if let Some(transfer) = &self.transfer {
                        let (details, fraction) = transfer.details();
                        if let Some(fraction) = fraction {
                            ui.add(
                                egui::ProgressBar::new(fraction)
                                    .desired_width(80.)
                                    .desired_height(7.),
                            );
                        } else {
                            ui.spinner();
                        }
                        ui.add(egui::Label::new(details).truncate());
                    } else {
                        if self.busy {
                            ui.spinner();
                        }
                        ui.label(self.scan_status.as_deref().unwrap_or(&self.message));
                    }
                    if self.transfer.is_some() && ctx.content_rect().width() < 800. {
                        return;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.social.device.is_some() && let Some(hint) = self.pad.family {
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
        self.notices.show(ctx, &self.theme);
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
    if let Some(result) = updater::early_command() {
        if let Err(e) = result { eprintln!("Buddy update: {e:#}"); std::process::exit(1); }
        return Ok(());
    }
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
    let setup = std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--install-bundled");
    let bundled = plugins::bundled(&root, setup);
    if setup {
        if let Err(e) = bundled {
            eprintln!("Buddy: {e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let mut app = App::new(root);
    let handoff = app.updater.handoff.clone();
    let included = bundled.unwrap_or_else(|e| {
        app.message = format!("Could not install included game: {e:#}");
        None
    });
    let installed = app.installed.clone();
    app.multiple = installed.len() > 1;
    let game = std::env::args().skip_while(|a| a != "--game").nth(1);
    let initial = (!std::env::args().any(|a| a == "--manager"))
        .then(|| {
            choose(
                &installed,
                game.as_deref()
                    .or(included.as_deref())
                    .or(app.prefs.last_game.as_deref()),
                |p| &p.manifest.id,
            )
            .cloned()
        })
        .flatten();
    let window = initial.as_ref().and_then(embedded::window);
    #[cfg(target_os = "windows")]
    let startup_icon = {
        let selected = initial.as_ref().or_else(|| {
            installed
                .iter()
                .find(|p| Some(p.manifest.id.as_str()) == app.prefs.last_game.as_deref())
        });
        identity::window_icon(selected.map(|p| p.manifest.id.as_str()), selected)
    };
    #[cfg(not(target_os = "windows"))]
    let startup_icon = identity::window_icon(initial.as_ref().map(|p| p.manifest.id.as_str()), initial.as_ref());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(startup_icon)
            .with_fullscreen(gamescope())
            .with_inner_size(window.as_ref().map_or([850., 550.], |w| w.size))
            .with_min_inner_size(window.as_ref().map_or([520., 360.], |w| w.minimum)),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Buddy",
        options,
        Box::new(move |_cc| {
            #[cfg(any(windows, target_os = "linux"))]
            {
                app.tray = match tray::create(_cc) {
                    Ok(tray) => Some(tray),
                    Err(e) => { eprintln!("Buddy tray unavailable; closing will minimize: {e}"); None }
                };
            }
            app.initial = initial;
            Ok(Box::new(app))
        }),
    );
    if result.is_ok() {
        if let Err(e) = handoff.launch() {
            eprintln!("Buddy update: {e:#}");
            if let Ok(exe)=std::env::current_exe() {
                let _=std::process::Command::new(exe).args(std::env::args_os().skip(1))
                    .env("BUDDY_UPDATE_ERROR",format!("{e:#}")).spawn();
            }
        }
    }
    result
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
    fn transfer_uses_real_bytes_and_never_guesses_a_total() {
        let mut t = Transfer {
            name: "Dota 2".into(),
            version: "1.0.0".into(),
            phase: plugins::InstallProgress::Downloading {
                received: 3 * 1024 * 1024,
                expected: Some(8 * 1024 * 1024),
            },
        };
        let (text, percent) = t.details();
        assert!(text.contains("3.0/8.0 MiB (38%)"));
        assert_eq!(percent, Some(0.375));
        t.phase = plugins::InstallProgress::Downloading {
            received: 3 * 1024 * 1024,
            expected: None,
        };
        assert!(t.details().0.ends_with("3.0 MiB"));
        assert_eq!(t.details().1, None);
        t.phase = plugins::InstallProgress::Verifying;
        assert!(t.details().0.starts_with("Verifying"));
        t.phase = plugins::InstallProgress::Installing;
        assert!(t.details().0.starts_with("Installing"));
    }
    #[test]
    fn game_version_menu_keeps_distinct_older_compatible_releases() {
        let releases = vec![
            release("dota2", "1.2.0", false),
            release("dota2", "1.3.0-rc1", true),
            release("dota2", "1.0.0", false),
            release("dota2", "1.2.0", false),
            release("ravenswatch", "1.0.0", false),
        ];
        assert_eq!(
            catalog_versions(&releases, "dota2")
                .iter()
                .map(|r| r.version.as_str())
                .collect::<Vec<_>>(),
            vec!["1.3.0-rc1", "1.2.0", "1.0.0"]
        );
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
