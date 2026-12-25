#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod embedded;
mod plugins;
use eframe::egui;
use std::{collections::BTreeMap, path::PathBuf, process::Child, sync::mpsc, time::Duration};

const DEFAULT_CATALOG: &str = match option_env!("BUDDY_CATALOG_URL") {
    Some(v) => v,
    None => "https://buddy-kit.github.io/buddy/index.json",
};
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Preferences {
    catalog: String,
    #[serde(default)]
    prerelease: bool,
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
    message: String,
    manager: bool,
    preview: Option<embedded::Preview>,
}
impl App {
    fn new(root: PathBuf) -> Self {
        let prefs = std::fs::read(root.join("manager.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Preferences>(&b).ok())
            .unwrap_or_else(|| Preferences {
                catalog: DEFAULT_CATALOG.into(),
                prerelease: false,
            });
        let (tx, rx) = mpsc::channel();
        Self {
            root,
            prefs,
            available: Vec::new(),
            running: BTreeMap::new(),
            tx,
            rx,
            busy: false,
            message: String::new(),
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
        let installed = plugins::installed(&self.plugin_dir());
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(
                    egui::RichText::new("Buddy").color(egui::Color32::from_rgb(233, 190, 129)),
                );
                ui.weak(concat!("v", env!("CARGO_PKG_VERSION")));
                if let Some(preview) = &self.preview {
                    let name = preview.name.clone();
                    if ui.button("‹ Games").clicked() {
                        self.preview = None;
                    } else {
                        ui.strong(name);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.selectable_label(self.manager, "⚙ Plugins").clicked() {
                        if self.preview.is_some() {
                            self.preview = None;
                            self.manager = true;
                        } else {
                            self.manager = !self.manager;
                        }
                    }
                });
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(preview) = &mut self.preview {
                preview.draw(ui);
                return;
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
                        self.launch(p);
                    }
                    if ui
                        .add_enabled(!active, egui::Button::new("Embed (preview)"))
                        .clicked()
                    {
                        match embedded::Preview::spawn(p, ctx) {
                            Ok(preview) => {
                                self.preview = Some(preview);
                                self.manager = false;
                            }
                            Err(e) => self.message = format!("{e:#}"),
                        }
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
                            .hint_text("https://organization.github.io/buddy/index.json")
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
                ui.checkbox(&mut self.prefs.prerelease, "Include preview releases (RC)");
                ui.add_space(8.);
                let mut action = None;
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for release in &self.available {
                        let old = installed.iter().find(|p| p.manifest.id == release.id);
                        let current = old.is_some_and(|p| p.manifest.version == release.version);
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                ui.strong(&release.name);
                                ui.weak(&release.version);
                                if release.prerelease {
                                    ui.colored_label(egui::Color32::YELLOW, "RC");
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add_enabled(
                                                !current && !self.busy,
                                                egui::Button::new(if current {
                                                    "Installed"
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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([850., 550.])
            .with_min_inner_size([520., 360.]),
        ..Default::default()
    };
    eframe::run_native(
        "Buddy",
        options,
        Box::new(move |_| Ok(Box::new(App::new(root)))),
    )
}
