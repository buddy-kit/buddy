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
// An unbundled macOS developer build can explicitly use the installed login agent.
#[cfg(target_os = "macos")]
fn installed_controller() -> Option<&'static Path> {
    let binary = Path::new("/Applications/Buddy.app/Contents/MacOS/buddy");
    (std::env::var_os("BUDDY_USE_INSTALLED_AGENT").as_deref() == Some(std::ffi::OsStr::new("1"))
        && std::env::var_os("BUDDY_DATA_DIR").is_none()
        && std::env::current_exe().ok()?.parent()?.file_name()? != "MacOS"
        && binary.is_file()
        && binary
            .parent()?
            .parent()?
            .join("Library/LaunchAgents/io.dk2b.Buddy.network.plist")
            .is_file())
    .then_some(binary)
}

fn availability() -> Result<()> {
    #[cfg(target_os = "macos")]
    if installed_controller().is_some() {
        return Ok(());
    }
    ensure!(
        std::env::var_os("BUDDY_DATA_DIR").is_none(),
        "Portable profiles support desktop networking only."
    );
    service::available()
}
fn apply(root: &Path, next: Mode) -> Result<()> {
    let old = read(root);
    #[cfg(target_os = "macos")]
    if (next == Mode::Standalone || old == Some(Mode::Standalone))
        && let Some(host) = installed_controller()
    {
        let mode = match next {
            Mode::Standalone => "standalone",
            Mode::Embedded => "embedded",
            Mode::Disabled => "disabled",
        };
        let output = std::process::Command::new(host)
            .env_remove("BUDDY_USE_INSTALLED_AGENT")
            .args(["--network-mode", mode])
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return Ok(());
    }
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


/// A transient, advisory updater lock stops only the current profile's Buddy
/// network host. It never changes the user's selected networking mode. If the
/// helper crashes, its OS file lock is released.
#[cfg(not(target_os="macos"))]
pub(crate) fn pause_for_update(root: &Path) -> Result<Option<std::fs::File>> {
    if read(root) != Some(Mode::Standalone) { return Ok(None); }
    let path = root.join("platform-update-pause.lock");
    ensure!(!path.is_symlink(), "Linked network update pause file");
    let guard = std::fs::File::options().create(true).truncate(false).write(true).open(path)?;
    guard.try_lock()?;
    let start=Instant::now();
    loop {
        if host::lock(root)?.is_some() { return Ok(Some(guard)); }
        ensure!(start.elapsed()<Duration::from_secs(15),"Buddy network service did not pause");
        std::thread::sleep(Duration::from_millis(100));
    }
}
#[cfg(not(target_os="macos"))]
pub(super) fn update_paused(root:&Path)->bool {
    let path=root.join("platform-update-pause.lock");
    if path.is_symlink(){return false;}
    std::fs::File::options().write(true).open(path).is_ok_and(|f|matches!(f.try_lock(),Err(std::fs::TryLockError::WouldBlock)))
}
#[cfg(not(target_os="macos"))]
pub(crate) fn resume_after_update(root:&Path,exe:&Path)->Result<()> {
    if read(root)==Some(Mode::Standalone) {service::resume(exe)?;}
    Ok(())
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
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        theme: &theme::Theme,
        gamepad: bool,
    ) -> bool {
        if Instant::now() >= self.check {
            self.refresh(root);
        }
        ctx.request_repaint_after(Duration::from_secs(2));
        if !self.open {
            self.device_name = None;
            return false;
        }
        super::fit_host(ctx);
        if (ctx.input(|i| i.key_pressed(egui::Key::Escape)))
            && let Some(m) = self.current
        {
            self.choice = m;
            self.device_name = None;
            self.open = false;
            ctx.request_repaint();
            return true;
        }
        // The pad traverses the row. A keyboard keeps the text cursor.
        let horizontal = if gamepad {
            ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) as isize
                    - i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) as isize
            })
        } else {
            0
        };
        let entering = self.device_name.is_none();
        let mut rows = Vec::new();
        let mut initial = None;
        egui::CentralPanel::default()
            .frame(theme.frame(egui::Frame::central_panel(&ctx.style()), true))
            .show(ctx, |ui| {
                theme.apply_social(ui);
                let accent = ui.visuals().hyperlink_color;
                ui.spacing_mut().interact_size.y = 40.;
                for style in [egui::TextStyle::Button, egui::TextStyle::Body] {
                    ui.style_mut()
                        .text_styles
                        .insert(style, egui::FontId::proportional(17.));
                }
                egui::ScrollArea::vertical()
                    .id_salt("network-options")
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.set_max_width(550.);
                            let action_size = egui::vec2(122., 42.);
                            ui.add_space(
                                ((ctx.content_rect().height() - 455.) / 2.).clamp(0., 120.),
                            );
                            ui.heading(
                                egui::RichText::new(if self.current.is_none() {
                                    "Welcome to Buddy"
                                } else {
                                    "Networking"
                                })
                                .size(27.)
                                .color(accent),
                            );
                            ui.add_space(8.);
                            let device = buddy_net::replica::DeviceStore::at(root.join("devices"));
                            let name = self.device_name.get_or_insert_with(|| device.name());
                            ui.horizontal(|ui| {
                                ui.label("Device name");
                                let id=egui::Id::new("network-device-name");
                                let gate=buddy_widgets::keyboard::before_field(ui.ctx(),id,name,false);
                                let edit = ui.add_sized(
                                    [
                                        (ui.available_width()
                                            - action_size.x
                                            - ui.spacing().item_spacing.x)
                                            .max(72.),
                                        42.,
                                    ],
                                    egui::TextEdit::singleline(name).id(id)
                                        .vertical_align(egui::Align::Center)
                                        .char_limit(64),
                                );
                                let keyboard=buddy_widgets::keyboard::after_field(ui,&edit,name,buddy_widgets::keyboard::Config::name(64),gate);
                                let save = ui.add_sized(
                                    action_size,
                                    egui::Button::new("Save").corner_radius(6),
                                );
                                let clicked = !keyboard.active && (save.clicked()
                                    || (keyboard.outcome.is_none() && edit.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter))));
                                rows.push(vec![edit, save]);
                                if clicked {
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
                                let enabled =
                                    mode != Mode::Standalone || self.unavailable.is_none();
                                let selected = self.choice == mode;
                                let suffix =
                                    if recommended(cfg!(windows), self.unavailable.is_none())
                                        == mode
                                    {
                                        "   ·   Recommended"
                                    } else {
                                        ""
                                    };
                                let button = egui::Button::new(
                                    egui::RichText::new(format!(
                                        "{}{suffix}\n{desc}",
                                        mode.label()
                                    ))
                                    .size(17.),
                                )
                                .selected(selected)
                                .fill(if selected {
                                    ui.visuals().selection.bg_fill
                                } else {
                                    ui.visuals().widgets.inactive.weak_bg_fill
                                })
                                .corner_radius(7)
                                .min_size(egui::vec2(ui.available_width(), 60.));
                                let response = ui.add_enabled(enabled, button);
                                if response.enabled() {
                                    if selected {
                                        initial = Some(response.id);
                                    }
                                    if response.clicked() {
                                        self.choice = mode;
                                    }
                                    rows.push(vec![response]);
                                }
                                ui.add_space(4.);
                            }
                            if let Some(reason) = &self.unavailable {
                                ui.weak(reason);
                            }
                            if self.current.is_some() && self.mode() != Mode::Disabled {
                                if !self.running {
                                    ui.colored_label(
                                        ACCENT,
                                        "Waiting for networking. Apply to retry.",
                                    );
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
                                let settings = ui.button("Open Login Items & Extensions");
                                if settings.clicked() {
                                    service::open_settings();
                                }
                                rows.push(vec![settings]);
                            }
                            ui.add_space(8.);
                            ui.horizontal(|ui| {
                                let mut buttons = vec![];
                                let width = if self.current.is_some() {
                                    (ui.available_width() - ui.spacing().item_spacing.x) / 2.
                                } else {
                                    ui.available_width()
                                };
                                let button = |label: &'static str| {
                                    egui::Button::new(label)
                                        .corner_radius(6)
                                        .min_size(egui::vec2(width, 42.))
                                };
                                let apply_button = ui.add_enabled(
                                    self.choice != Mode::Standalone || self.unavailable.is_none(),
                                    button(if self.current.is_some() {
                                        "Apply"
                                    } else {
                                        "Continue"
                                    }),
                                );
                                if apply_button.clicked() {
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
                                if apply_button.enabled() {
                                    buttons.push(apply_button);
                                }
                                if let Some(m) = self.current {
                                    let cancel = ui.add(button("Cancel"));
                                    if cancel.clicked() {
                                        self.choice = m;
                                        self.open = false;
                                        ctx.request_repaint();
                                    }
                                    buttons.push(cancel);
                                }
                                if !buttons.is_empty() {
                                    rows.push(buttons);
                                }
                            });
                        });
                        if self.open {
                            if horizontal != 0 {
                                ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
                                for row in &rows {
                                    if let Some(col) =
                                        row.iter().position(egui::Response::has_focus)
                                    {
                                        let target = col
                                            .saturating_add_signed(horizontal)
                                            .min(row.len() - 1);
                                        row[target].request_focus();
                                        break;
                                    }
                                }
                            }
                            super::focus_rows(ui, &rows, initial, entering);
                        }
                    });
            });
        if !self.open {
            self.device_name = None;
        }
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

#[test]
fn down_advances_one_enabled_network_row_without_applying() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut settings = Settings::new(tmp.path());
    settings.unavailable = Some("Unavailable".into());
    settings.current = Some(Mode::Embedded);
    settings.choice = Mode::Embedded;
    settings.check = Instant::now() + Duration::from_secs(60);
    let mut frame = |key| {
        let mut raw = egui::RawInput::default();
        for pressed in [true, false] {
            raw.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Default::default(),
            });
        }
        let _ = ctx.run(raw, |ctx| {
            settings.show(ctx, tmp.path(), &theme::Theme::default(), false);
        });
        ctx.memory(|m| m.focused()).unwrap()
    };
    let a = frame(egui::Key::F12);
    let b = frame(egui::Key::ArrowDown);
    let c = frame(egui::Key::ArrowDown);
    assert_ne!(a, b);
    assert_ne!(b, c);
    assert_eq!(frame(egui::Key::ArrowUp), b);
    assert_eq!(frame(egui::Key::ArrowUp), a);
    assert_eq!(settings.choice, Mode::Embedded);
    assert!(read(tmp.path()).is_none());
}
