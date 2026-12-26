#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod embedded;
mod plugins;
use eframe::egui;
use std::{collections::BTreeMap, path::PathBuf, process::Child, sync::mpsc, time::Duration};

const DEFAULT_CATALOG: &str = match option_env!("BUDDY_CATALOG_URL") {
    Some(v) => v,
    None => plugins::OFFICIAL_CATALOG,
};
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Preferences {
    catalog: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    scale_step: i8,
    #[serde(default)]
    last_game: Option<String>,
}
enum Done {
    Catalog(anyhow::Result<Vec<plugins::Release>>),
    Install(anyhow::Result<plugins::Installed>),
}
struct App {
    root: PathBuf,
    prefs: Preferences,
    available: Vec<plugins::Release>,
    running: BTreeMap<String, Child>,
    tx: mpsc::Sender<Done>,
    rx: mpsc::Receiver<Done>,
    busy: bool,
    initial_refresh: bool,
    message: String,
    multiple: bool,
    manager: bool,
    preview: Option<embedded::Preview>,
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
            .unwrap_or_else(|| Preferences {
                catalog: DEFAULT_CATALOG.into(),
                prerelease: false,
                scale_step: 0,
                last_game: None,
            });
        prefs.catalog = plugins::normalize_catalog_url(&prefs.catalog, DEFAULT_CATALOG);
        let (tx, rx) = mpsc::channel();
        Self {
            root,
            prefs,
            available: Vec::new(),
            running: BTreeMap::new(),
            tx,
            rx,
            busy: false,
            initial_refresh: true,
            message: String::new(),
            multiple: false,
            manager: true,
            preview: None,
        }
    }
    fn plugin_dir(&self) -> PathBuf {
        self.root.join("plugins")
    }
    fn save(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        std::fs::write(
            self.root.join("manager.json"),
            serde_json::to_vec_pretty(&self.prefs)?,
        )?;
        Ok(())
    }
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.busy {
            return;
        }
        self.prefs.catalog = plugins::normalize_catalog_url(&self.prefs.catalog, DEFAULT_CATALOG);
        if let Err(e) = self.save() {
            self.message = e.to_string();
            return;
        }
        self.busy = true;
        self.message = "Checking plugin releases…".into();
        let tx = self.tx.clone();
        let url = self.prefs.catalog.clone();
        let rc = self.prefs.prerelease;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Done::Catalog(plugins::catalog(&url, rc)));
            ctx.request_repaint();
        });
    }
    fn install(&mut self, ctx: &egui::Context, release: plugins::Release) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.message = format!("Downloading {} {}…", release.name, release.version);
        let tx = self.tx.clone();
        let dir = self.plugin_dir();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Done::Install(plugins::install(&dir, &release)));
            ctx.request_repaint();
        });
    }
    fn embed(&mut self, ctx: &egui::Context, p: &plugins::Installed) {
        if !self
            .preview
            .as_ref()
            .is_some_and(|v| v.id == p.manifest.id && !v.failed)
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
        self.prefs.last_game = Some(p.manifest.id.clone());
        if let Err(e) = self.save() {
            self.message = e.to_string();
        }
        let title = embedded::window(p).map_or_else(|| p.manifest.name.clone(), |w| w.title);
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        ctx.request_repaint();
    }
    fn launch(&mut self, p: &plugins::Installed) {
        if self.running.contains_key(&p.manifest.id) {
            self.message = "Plugin is already running.".into();
            return;
        }
        match p.launch() {
            Ok(child) => {
                self.running.insert(p.manifest.id.clone(), child);
                self.message = format!("Opened {}", p.manifest.name);
            }
            Err(e) => self.message = format!("Could not open {}: {e:#}", p.manifest.name),
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.initial_refresh {
            self.initial_refresh = false;
            self.refresh(ctx);
        }
        while let Ok(done) = self.rx.try_recv() {
            self.busy = false;
            match done {
                Done::Catalog(Ok(v)) => {
                    self.message = format!("{} compatible games", v.len());
                    self.available = v;
                }
                Done::Install(Ok(p)) => {
                    self.message = format!(
                        "{} {} installed. {}",
                        p.manifest.name,
                        p.manifest.version,
                        if self.running.contains_key(&p.manifest.id) {
                            "Close its current window to use the update."
                        } else {
                            "Ready to open."
                        }
                    )
                }
                Done::Catalog(Err(e)) | Done::Install(Err(e)) => self.message = format!("{e:#}"),
            }
        }
        self.running
            .retain(|_, child| child.try_wait().ok().flatten().is_none());
        if !self.running.is_empty() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        let general = buddy_plugin_api::General {
            scale_step: self.prefs.scale_step,
            prerelease: self.prefs.prerelease,
        };
        let fit = self.preview.as_ref().and_then(|v| v.fit);
        if let Some([w, h]) = fit {
            let size = ctx.content_rect().size() * ctx.zoom_factor();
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
            if (scale - ctx.zoom_factor()).abs() > 0.001 {
                ctx.set_zoom_factor(scale);
            }
        }
        if !self.manager
            && let Some(view) = &mut self.preview
        {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(egui::Color32::from_rgb(19, 18, 24)))
                .show(ctx, |ui| view.draw(ui, self.multiple, general));
            let change = view.change.take();
            if view.failed {
                self.message = format!(
                    "{} stopped responding. Reopen it or choose another version.",
                    view.name
                );
                self.preview = None;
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
                if let Err(e) = App::save(self) {
                    self.message = e.to_string();
                }
                ctx.request_repaint();
            }
            return;
        }
        let installed = plugins::installed(&self.plugin_dir());
        self.multiple = installed.len() > 1;
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(view) = &self.preview {
                if ui.button(format!("‹ Back to {}", view.name)).clicked()
                    || ctx.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    self.manager = false;
                    ctx.request_repaint();
                }
            }
            ui.heading("Games");
            if installed.is_empty() {
                ui.weak("Install a game integration from Plugins. No games are built into Buddy.");
            }
            for p in &installed {
                ui.horizontal(|ui| {
                    ui.strong(&p.manifest.name);
                    ui.weak(&p.manifest.version);
                    let active = self.running.contains_key(&p.manifest.id);
                    if ui
                        .add_enabled(
                            !active,
                            egui::Button::new(if active { "Running" } else { "Open" }),
                        )
                        .clicked()
                    {
                        self.embed(ctx, p);
                    }
                    if !active
                        && !self.preview.as_ref().is_some_and(|v| v.id == p.manifest.id)
                        && ui.button("Open separately").clicked()
                    {
                        self.launch(p);
                    }
                    if let Ok(vs) = plugins::versions(&self.plugin_dir(), &p.manifest.id) {
                        ui.menu_button("Versions ▾", |ui| {
                            for v in vs {
                                let current = v.manifest.version == p.manifest.version;
                                if ui
                                    .add_enabled(!current, egui::Button::new(&v.manifest.version))
                                    .clicked()
                                {
                                    match plugins::activate(
                                        &self.plugin_dir(),
                                        &v.manifest.id,
                                        &v.manifest.version,
                                    ) {
                                        Ok(()) => {
                                            self.message = format!(
                                                "Selected {} {}",
                                                v.manifest.name, v.manifest.version
                                            )
                                        }
                                        Err(e) => self.message = e.to_string(),
                                    };
                                    ui.close();
                                }
                            }
                        });
                    }
                });
            }
            if self.manager {
                ui.separator();
                ui.heading("Plugin manager");
                ui.horizontal(|ui| {
                    ui.label("Catalog");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.prefs.catalog)
                            .hint_text("https://organization.github.io/index.json")
                            .desired_width((ui.available_width() - 100.).max(60.)),
                    );
                    if ui
                        .add_enabled(
                            !self.busy && !self.prefs.catalog.trim().is_empty(),
                            egui::Button::new("Refresh"),
                        )
                        .clicked()
                    {
                        self.refresh(ctx);
                    }
                });
                if ui
                    .add_enabled(
                        !self.busy,
                        egui::Checkbox::new(
                            &mut self.prefs.prerelease,
                            "Include preview releases (RC)",
                        ),
                    )
                    .changed()
                {
                    self.refresh(ctx);
                }
                ui.add_space(8.);
                let mut action = None;
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for release in &self.available {
                        let old = installed.iter().find(|p| p.manifest.id == release.id);
                        let same_version =
                            old.is_some_and(|p| p.manifest.version == release.version);
                        let current =
                            old.is_some_and(|p| plugins::installed_matches_release(p, release));
                        let preview = release.prerelease
                            || semver::Version::parse(&release.version)
                                .is_ok_and(|v| !v.pre.is_empty());
                        let allowed = !preview || self.prefs.prerelease;
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                ui.strong(&release.name);
                                ui.weak(&release.version);
                                if preview {
                                    ui.colored_label(egui::Color32::YELLOW, "RC");
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add_enabled(
                                                !current && !self.busy && allowed,
                                                egui::Button::new(if current {
                                                    "Installed"
                                                } else if !allowed {
                                                    "Enable previews"
                                                } else if same_version {
                                                    "Repair"
                                                } else if old.is_some() {
                                                    "Update"
                                                } else {
                                                    "Install"
                                                }),
                                            )
                                            .clicked()
                                        {
                                            action = Some(release.clone());
                                        }
                                    },
                                );
                            });
                            if !release.description.is_empty() {
                                ui.label(&release.description);
                            }
                            if !release.author.is_empty() {
                                ui.weak(&release.author);
                            }
                            if release.homepage.starts_with("https://") {
                                ui.hyperlink_to("Project", &release.homepage);
                            }
                        });
                    }
                });
                if let Some(action) = action {
                    self.install(ctx, action);
                }
            }
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.busy {
                    ui.spinner();
                }
                ui.label(&self.message);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(format!(
                        "Plugin API {} · {}",
                        plugins::API,
                        plugins::target()
                    ));
                });
            });
        });
    }
}
fn main() -> eframe::Result<()> {
    let root = directories::ProjectDirs::from("io", "Buddy", "Buddy")
        .expect("local data directory")
        .data_local_dir()
        .join("platform-v1");
    let mut app = App::new(root);
    let installed = plugins::installed(&app.plugin_dir());
    app.multiple = installed.len() > 1;
    let initial = choose(&installed, app.prefs.last_game.as_deref(), |p| {
        &p.manifest.id
    })
    .cloned();
    let window = initial.as_ref().and_then(embedded::window);
    let title = window
        .as_ref()
        .map_or_else(
            || {
                initial
                    .as_ref()
                    .map_or("Buddy", |p| p.manifest.name.as_str())
            },
            |w| w.title.as_str(),
        )
        .to_owned();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_fullscreen(gamescope())
            .with_inner_size(window.as_ref().map_or([850., 550.], |w| w.size))
            .with_min_inner_size(window.as_ref().map_or([520., 360.], |w| w.minimum)),
        ..Default::default()
    };
    eframe::run_native(
        &title,
        options,
        Box::new(move |cc| {
            if let Some(plugin) = initial.as_ref() {
                app.embed(&cc.egui_ctx, plugin);
            }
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
