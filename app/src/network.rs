//! Per-installation policy. Plugins can request the chooser but never change mode.
mod host;
mod service;
use super::*;
use anyhow::{Result, ensure};
use buddy_plugin_api::NetworkMode as Mode;
const FILE: &str = "network-v1.json";
const CHOICES: [Mode; 3] = [Mode::Standalone, Mode::Embedded, Mode::Disabled];

fn read(root: &Path) -> Option<Mode> {
    serde_json::from_slice(&std::fs::read(root.join(FILE)).ok()?).ok()
}
fn recommended(windows: bool, available: bool) -> Mode {
    if !windows && available {
        Mode::Standalone
    } else {
        Mode::Embedded
    }
}
fn availability() -> Result<()> {
    ensure!(
        std::env::var_os("BUDDY_DATA_DIR").is_none(),
        "Portable profiles support desktop networking only."
    );
    service::available()
}
fn apply(root: &Path, next: Mode) -> Result<()> {
    let old = read(root);
    if let Some(previous) = old.filter(|m| *m != Mode::Disabled) {
        atomic_json(&root.join("network-last-active-v1.json"), &previous)?;
    }
    if next == Mode::Standalone {
        availability()?;
    }
    atomic_json(&root.join(FILE), &next)?;
    if next == Mode::Standalone {
        if let Err(e) = service::set(true) {
            if let Some(old) = old {
                atomic_json(&root.join(FILE), &old)?;
            } else {
                std::fs::remove_file(root.join(FILE))?;
            }
            return Err(e);
        }
    } else if old == Some(Mode::Standalone) {
        service::set(false)?;
    }
    Ok(())
}

// Unregister the old bundle before replacing it. The saved mode belongs to
// the user, so neither half of an update should rewrite that preference.
#[cfg(target_os = "macos")]
fn update_agent(root: &Path, resume: bool) -> Result<()> {
    if read(root) != Some(Mode::Standalone) {
        return Ok(());
    }
    availability()?;
    if resume && host::live(root) {
        return Ok(());
    }
    service::set(resume)?;
    let start = Instant::now();
    loop {
        let ready = if resume {
            host::live(root)
        } else {
            host::lock(root)?.is_some()
        };
        if ready {
            return Ok(());
        }
        ensure!(
            start.elapsed() < Duration::from_secs(15),
            "Buddy network service did not {} in time",
            if resume { "start" } else { "stop" }
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn command(root: &Path) -> Result<bool> {
    let mut args = std::env::args_os().skip(1);
    let Some(command) = args.next() else {
        return Ok(false);
    };
    match command.to_str() {
        Some("--network") => {
            if read(root) != Some(Mode::Standalone) {
                return Ok(true);
            }
            let (_tx, rx) = mpsc::channel();
            host::run(root, Mode::Standalone, rx)?;
        }
        #[cfg(target_os = "macos")]
        Some(flag @ ("--prepare-update" | "--finish-update")) => {
            ensure!(args.next().is_none(), "Unexpected update arguments");
            update_agent(root, flag == "--finish-update")?;
        }
        Some("--shutdown") => apply(root, Mode::Disabled)?,
        Some("--network-mode") => {
            let mode = match args.next().as_deref().and_then(|a| a.to_str()) {
                Some("standalone") => Mode::Standalone,
                Some("embedded") => Mode::Embedded,
                Some("disabled") => Mode::Disabled,
                _ => anyhow::bail!("Expected standalone, embedded or disabled"),
            };
            ensure!(args.next().is_none(), "Unexpected network arguments");
            apply(root, mode)?;
        }
        Some("--status") => println!(
            "{} · {}",
            read(root).map_or("Not configured", Mode::label),
            if host::live(root) {
                "Running"
            } else {
                "Stopped"
            }
        ),
        Some("--bridge") => {
            ensure!(
                args.next().as_deref() == Some(std::ffi::OsStr::new("--game")),
                "Expected --game ID"
            );
            let id = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing game ID"))?;
            let plugin = plugins::installed(&root.join("plugins"))
                .into_iter()
                .find(|p| {
                    id == p.manifest.id.as_str() && embedded::window(p).is_some_and(|w| w.bridge_v1)
                });
            let args = args.collect::<Vec<_>>();
            let mut child = if let Some(p) = plugin {
                let mut cmd = std::process::Command::new(p.dir.join(p.manifest.entrypoint));
                cmd.arg("play").args(&args);
                cmd
            } else {
                ensure!(
                    args.len() > 1 && args[0] == "--",
                    "No active Bridge for this game"
                );
                let mut cmd = std::process::Command::new(&args[1]);
                cmd.args(&args[2..]);
                cmd
            };
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                return Err(child.exec().into());
            }
            #[cfg(windows)]
            std::process::exit(child.status()?.code().unwrap_or(1));
        }
        _ => return Ok(false),
    }
    Ok(true)
}

pub struct Settings {
    current: Option<Mode>,
    choice: Mode,
    pub open: bool,
    unavailable: Option<String>,
    warning: String,
    device_name: Option<String>,
    embedded: Option<host::Embedded>,
    check: Instant,
    running: bool,
    since: Instant,
}
impl Settings {
    pub fn new(root: &Path) -> Self {
        let current = read(root);
        let unavailable = availability().err().map(|e| e.to_string());
        let choice = current.unwrap_or_else(|| recommended(cfg!(windows), unavailable.is_none()));
        Self {
            current,
            choice,
            open: current.is_none(),
            unavailable,
            warning: String::new(),
            device_name: None,
            embedded: None,
            check: Instant::now(),
            running: false,
            since: Instant::now(),
        }
    }
    pub fn mode(&self) -> Mode {
        self.current.unwrap_or(Mode::Disabled)
    }
    pub fn set_social_offline(&mut self, root: &Path, offline: bool) -> Result<()> {
        let next = if offline {
            Mode::Disabled
        } else if self.mode() != Mode::Disabled {
            self.mode()
        } else {
            let previous = std::fs::read(root.join("network-last-active-v1.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Mode>(&b).ok())
                .filter(|m| *m != Mode::Disabled);
            let mode =
                previous.unwrap_or_else(|| recommended(cfg!(windows), self.unavailable.is_none()));
            if mode == Mode::Standalone && availability().is_err() {
                Mode::Embedded
            } else {
                mode
            }
        };
        if next != self.mode() {
            apply(root, next)?;
            self.refresh(root);
        }
        Ok(())
    }
    pub fn needs_attention(&self) -> bool {
        self.mode() != Mode::Disabled
            && !self.running
            && self.since.elapsed() > Duration::from_secs(12)
    }
    fn refresh(&mut self, root: &Path) {
        let next = read(root);
        if self.current != next {
            self.since = Instant::now();
            self.choice = next.unwrap_or(Mode::Disabled);
        }
        self.current = next;
        if self.current == Some(Mode::Embedded) {
            self.embedded
                .get_or_insert_with(|| host::Embedded::start(root.to_owned()));
        } else {
            self.embedded = None;
        }
        self.running = host::live(root);
        if self.running {
            self.since = Instant::now();
        }
        self.check = Instant::now() + Duration::from_secs(2);
    }
    pub fn show(&mut self, ctx: &egui::Context, root: &Path) -> bool {
        if Instant::now() >= self.check {
            self.refresh(root);
        }
        ctx.request_repaint_after(Duration::from_secs(2));
        if !self.open {
            return false;
        }
        super::fit_host(ctx);
        if (ctx.input(|i| i.key_pressed(egui::Key::Escape)))
            && let Some(m) = self.current
        {
            self.choice = m;
            self.open = false;
            ctx.request_repaint();
            return true;
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style()).fill(egui::Color32::from_rgb(19, 18, 24)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.set_max_width(530.);
                        for kind in [egui::TextStyle::Button, egui::TextStyle::Body] {
                            ui.style_mut()
                                .text_styles
                                .insert(kind, egui::FontId::proportional(17.));
                        }
                        ui.spacing_mut().interact_size.y = 38.;
                        let action_size = egui::vec2(122., 40.);
                        ui.add_space(((ctx.content_rect().height() - 350.) / 2.).clamp(0., 100.));
                        ui.visuals_mut().selection.bg_fill = egui::Color32::from_rgb(82, 61, 44);
                        ui.visuals_mut().selection.stroke = egui::Stroke::new(1.5_f32, ACCENT);
                        ui.visuals_mut().widgets.inactive.bg_fill =
                            egui::Color32::from_rgb(39, 36, 39);
                        ui.visuals_mut().widgets.hovered.bg_stroke =
                            egui::Stroke::new(1.5_f32, ACCENT);
                        ui.heading(
                            egui::RichText::new(if self.current.is_none() {
                                "Welcome to Buddy"
                            } else {
                                "Networking"
                            })
                            .size(24.)
                            .color(ACCENT),
                        );
                        ui.add_space(8.);
                        let device = buddy_net::replica::DeviceStore::at(root.join("devices"));
                        let name = self.device_name.get_or_insert_with(|| device.name());
                        ui.horizontal(|ui| {
                            ui.label("Device name");
                            ui.add(
                                egui::TextEdit::singleline(name)
                                    .desired_width((ui.available_width() - 138.).clamp(72., 240.))
                                    .char_limit(64),
                            );
                            if ui
                                .add_sized(action_size, egui::Button::new("Save"))
                                .clicked()
                            {
                                self.warning = device
                                    .rename(name)
                                    .err()
                                    .map(|e| e.to_string())
                                    .unwrap_or_default();
                            }
                        });
                        ui.add_space(8.);
                        for (mode, desc) in CHOICES.into_iter().zip([
                            "Start at sign-in and sync even after you close Buddy.",
                            "Stop syncing when you quit the desktop app.",
                            "Keep recordings and saves local to this device.",
                        ]) {
                            let enabled = mode != Mode::Standalone || self.unavailable.is_none();
                            let selected = self.choice == mode;
                            let suffix =
                                if recommended(cfg!(windows), self.unavailable.is_none()) == mode {
                                    "   ·   Recommended"
                                } else {
                                    ""
                                };
                            let button = egui::Button::new(
                                egui::RichText::new(format!("{}{suffix}\n{desc}", mode.label()))
                                    .size(15.),
                            )
                            .selected(selected)
                            .min_size(egui::vec2(ui.available_width(), 51.));
                            let response = ui.add_enabled(enabled, button);
                            if selected
                                && ctx.memory(|m| m.focused().is_none())
                                && response.enabled()
                            {
                                response.request_focus();
                            }
                            if response.clicked() {
                                self.choice = mode;
                            }
                            if response.has_focus() {
                                response.scroll_to_me(None);
                            }
                            ui.add_space(4.);
                        }
                        if let Some(reason) = &self.unavailable {
                            ui.weak(reason);
                        }
                        if self.current.is_some() && self.mode() != Mode::Disabled {
                            if !self.running {
                                ui.colored_label(ACCENT, "Waiting for networking. Apply to retry.");
                            }
                        }
                        if !self.warning.is_empty() {
                            ui.colored_label(ACCENT, &self.warning);
                        }
                        #[cfg(target_os = "macos")]
                        if service::approval() {
                            ui.colored_label(
                                ACCENT,
                                "Allow Buddy to run in the background, then apply again.",
                            );
                            if ui.button("Open Login Items & Extensions").clicked() {
                                service::open_settings();
                            }
                        }
                        ui.add_space(8.);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    self.choice != Mode::Standalone || self.unavailable.is_none(),
                                    egui::Button::new(if self.current.is_some() {
                                        "Apply"
                                    } else {
                                        "Continue"
                                    })
                                    .min_size(action_size),
                                )
                                .clicked()
                            {
                                let result = apply(root, self.choice);
                                self.refresh(root);
                                match result {
                                    Ok(()) => {
                                        self.open = false;
                                        self.warning.clear();
                                    }
                                    Err(e) => {
                                        self.warning = e.to_string();
                                        self.unavailable =
                                            availability().err().map(|e| e.to_string());
                                    }
                                }
                                ctx.request_repaint();
                            }
                            if let Some(m) = self.current
                                && ui
                                    .add_sized(action_size, egui::Button::new("Cancel"))
                                    .clicked()
                            {
                                self.choice = m;
                                self.open = false;
                                ctx.request_repaint();
                            }
                        });
                    });
                    super::follow_focus(ui);
                });
            });
        true
    }
}
#[test]
fn defaults_and_persistence() {
    assert_eq!(recommended(true, true), Mode::Embedded);
    assert_eq!(recommended(false, false), Mode::Embedded);
    assert_eq!(recommended(false, true), Mode::Standalone);
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert_eq!(read(root), None);
    for mode in [Mode::Embedded, Mode::Disabled] {
        apply(root, mode).unwrap();
        assert_eq!(read(root), Some(mode));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn updating_does_not_enable_background_networking() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for mode in [None, Some(Mode::Disabled), Some(Mode::Embedded)] {
        if let Some(value) = mode {
            atomic_json(&root.join(FILE), &value)?;
        }
        update_agent(root, false)?;
        update_agent(root, true)?;
        assert_eq!(read(root), mode);
        assert!(!root.join("network.lock").exists());
    }
    Ok(())
}
