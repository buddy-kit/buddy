//! Native adapters from buddy-kit/mod-ravenswatch. Only the visible owner handles input.
use eframe::egui::{self, Key};
use std::time::{Duration, Instant};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::Controller;
#[cfg(windows)]
mod xinput;
#[cfg(windows)]
use xinput::Controller;
#[cfg(not(any(windows, target_os = "macos")))]
mod sdl;
#[cfg(not(any(windows, target_os = "macos")))]
use sdl::Controller;

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum Device {
    Xbox,
    PlayStation,
    DualSense,
    Switch,
}
impl Device {
    pub fn menu(self) -> &'static str {
        match self {
            Self::Xbox => "Menu",
            Self::Switch => "+",
            _ => "Options",
        }
    }
    pub fn bumpers(self) -> [&'static str; 2] {
        match self {
            Self::Xbox => ["LB", "RB"],
            Self::Switch => ["L", "R"],
            _ => ["L1", "R1"],
        }
    }
    pub fn triggers(self) -> &'static str {
        match self {
            Self::Xbox => "LT / RT",
            Self::Switch => "ZL / ZR",
            _ => "L2 / R2",
        }
    }
}
struct Sample {
    keys: [bool; 15],
    x: i16,
    y: i16,
    right_y: i16,
    triggers: [i16; 2],
    family: Device,
}
#[derive(Default)]
pub struct Pad {
    controller: Option<Controller>,
    initialized: bool,
    previous: Option<[bool; 15]>,
    repeat: Option<Instant>,
    next_poll: Option<Duration>,
    pub back: bool,
    pub held: bool,
    pub keyboard: bool,
    pub mouse: bool,
    touch:bool,
    pub osk:bool,
    pointer: Option<egui::Pos2>,
    pub switch: bool,
    pub footer: bool,
    pub help: bool,
    pub tab: bool,
    triggers: [bool; 2],
    pub social: bool,
    pub chat: bool,
    pub roster: bool,
    pub invite: bool,
    pub row_navigation: bool,
    pub device: Option<Device>,
    pub family: Option<&'static str>,
}
impl Pad {
    pub fn keyboard_input(&self)->buddy_widgets::keyboard::Input {
        use buddy_widgets::keyboard::{Input,Mode,Hints};
        let hints=match self.device {
            Some(Device::PlayStation|Device::DualSense)=>Hints{select:"×",back:"○",erase:"□",shift:"△"},
            Some(Device::Switch)=>Hints{select:"B",back:"A",erase:"Y",shift:"X"},
            _=>Hints::default(),
        };
        let mode=if !self.keyboard && self.device.is_some(){Mode::Gamepad}
            else if self.touch {Mode::Touch}else if self.mouse{Mode::Pointer}else{Mode::Keyboard};
        Input{mode,hints}
    }
    // egui resets repaint deadlines after raw_input_hook, at the start of each pass.
    pub fn schedule_poll(&self, ctx: &egui::Context) {
        if let Some(delay) = self.next_poll {
            ctx.request_repaint_after(delay);
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput, owned: bool) {
        self.next_poll = None;
        self.back = false;
        self.social = false;
        self.switch = false;
        self.tab = false;
        self.help = false;
        if !raw.focused {
            self.held = false;
            self.previous = None;
            return;
        }
        // Observe physical input before injecting navigation keys.
        let touch_input=raw.events.iter().any(|e|matches!(e,egui::Event::Touch{..}));
        for event in &raw.events {
            match event {
                egui::Event::PointerMoved(pos) => {
                    // Accumulate slow movement while ignoring stationary pointer jitter.
                    let anchor = self.pointer.get_or_insert(*pos);
                    if anchor.distance(*pos) > 2. {
                        self.keyboard = true;
                        self.mouse = true;
                        self.touch=false;
                    }
                    if self.mouse {
                        *anchor = *pos;
                    }
                }
                egui::Event::Key { pressed: true, .. }
                | egui::Event::Paste(_)
                | egui::Event::Text(_) => {
                    self.keyboard = true;
                    self.mouse = false;
                    self.touch=false;
                }
                egui::Event::PointerButton { pressed: true, .. }
                | egui::Event::MouseWheel { .. } => {
                    self.keyboard = true;
                    self.mouse = true;
                    self.touch=false;
                }
                _ => {}
            }
        }
        if touch_input{self.touch=true;self.keyboard=true;self.mouse=false;}
        if !self.initialized {
            self.controller = Controller::new();
            self.initialized = true;
        }
        let Some(controller) = self.controller.as_mut() else {
            return;
        };
        let Some(sample) = controller.sample() else {
            self.previous = None;
            self.held = false;
            self.family = None;
            self.device = None;
            self.next_poll = Some(Duration::from_millis(400));
            return;
        };
        self.family = Some(match sample.family {
            Device::PlayStation | Device::DualSense => "×  Select     ○  Back",
            Device::Switch => "B  Select     A  Back",
            Device::Xbox => "A  Select     B  Back",
        });
        self.device = Some(sample.family);
        let start = raw.events.len();
        self.route(raw, sample, owned);
        if !owned {
            return;
        }
        let code = ctx
            .data_mut(|d| d.remove_temp::<bool>(egui::Id::new("buddy-code-input")))
            .unwrap_or_default();
        if !self.row_navigation
            && !self.osk
            && !self.roster
            && !self.chat
            && !code
            && !ctx.wants_keyboard_input()
        {
            for event in &mut raw.events[start..] {
                if let egui::Event::Key { key, modifiers, .. } = event
                    && matches!(
                        key,
                        Key::ArrowDown | Key::ArrowUp | Key::ArrowLeft | Key::ArrowRight
                    )
                {
                    modifiers.shift = matches!(*key, Key::ArrowUp | Key::ArrowLeft);
                    raw.modifiers = *modifiers;
                    *key = Key::Tab;
                }
            }
        }
    }
    fn route(&mut self, raw: &mut egui::RawInput, sample: Sample, owned: bool) {
        // egui subtracts one predicted frame from nonzero delays.
        self.next_poll = Some(Duration::from_millis(if owned || self.held {
            33
        } else {
            50
        }));
        let edge = |i: usize| self.previous.is_some_and(|p| sample.keys[i] && !p[i]);
        self.social = edge(6);
        self.help = edge(8);
        self.switch = self.footer && (edge(9) || edge(10));
        let triggers = std::array::from_fn(|i| {
            sample.triggers[i] > if self.triggers[i] { 8000 } else { 16000 }
        });
        self.tab = self.previous.is_some() && (0..2).any(|i| triggers[i] && !self.triggers[i]);
        self.triggers = triggers;
        let active = sample.keys.iter().any(|k| *k)
            || sample.x.unsigned_abs() > 16000
            || sample.y.unsigned_abs() > 16000
            || sample.right_y.unsigned_abs() > 11000
            || triggers.contains(&true);
        self.held = (owned || self.held || self.social) && active;
        if active {
            self.keyboard = false;
            self.mouse = false;
            self.touch=false;
        }
        if !owned {
            self.previous = Some(sample.keys);
            return;
        }
        self.translate(raw, sample);
    }
    fn translate(&mut self, raw: &mut egui::RawInput, s: Sample) {
        let mut keys = s.keys;
        keys[11] |= s.y < -16000;
        keys[12] |= s.y > 16000;
        keys[13] |= s.x < -16000;
        keys[14] |= s.x > 16000;

        let Some(old) = self.previous.replace(keys) else {
            return;
        };
        if self.tab && (self.roster || self.invite || self.chat) {
            let key = if self.invite {
                Key::Tab
            } else if self.triggers[0] {
                Key::PageUp
            } else {
                Key::PageDown
            };
            emit(raw, key, false);
            return;
        }
        if s.right_y.unsigned_abs() > 11000 {
            raw.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., -f32::from(s.right_y) / 1900.),
                modifiers: Default::default(),
            });
        }
        let now = Instant::now();
        for (i, key) in [
            (1, Key::Escape),
            (0, Key::Enter),
            (2, Key::F8),
            (3, Key::F9),
            (9, Key::Tab),
            (10, Key::Tab),
            (11, Key::ArrowUp),
            (12, Key::ArrowDown),
            (13, Key::ArrowLeft),
            (14, Key::ArrowRight),
        ] {
            if self.footer && matches!(i, 9 | 10) {
                continue;
            }
            if (i == 2 || i == 3) && !self.chat && !self.roster && !self.osk && !(i == 2 && self.invite) {
                continue;
            }
            if !keys[i] || (old[i] && (i < 9 || self.repeat.is_none_or(|t| t > now))) {
                continue;
            }
            self.repeat = Some(now + Duration::from_millis(if old[i] { 110 } else { 350 }));
            self.back = i == 1;
            emit(raw, key, i == 9);
            break;
        }
    }
}

fn emit(raw: &mut egui::RawInput, key: Key, shift: bool) {
    raw.modifiers = egui::Modifiers {
        shift,
        ..Default::default()
    };
    for pressed in [true, false] {
        raw.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: raw.modifiers,
        });
    }
}

#[test]
fn footer_controls_are_distinct_and_edge_triggered() {
    for family in [
        Device::Xbox,
        Device::PlayStation,
        Device::DualSense,
        Device::Switch,
    ] {
        let mut pad = Pad::default();
        let mut step = |down: &[usize], triggers: [i16; 2], footer: bool| {
            let mut raw = egui::RawInput::default();
            pad.footer = footer;
            pad.roster = footer;
            pad.route(
                &mut raw,
                Sample {
                    keys: std::array::from_fn(|i| down.contains(&i)),
                    triggers,
                    family,
                    x: 0,
                    y: 0,
                    right_y: 0,
                },
                footer,
            );
            let key = raw.events.iter().find_map(|e| match e {
                egui::Event::Key {
                    key, pressed: true, ..
                } => Some(*key),
                _ => None,
            });
            (pad.social, pad.switch, pad.help, key)
        };
        let idle = (false, false, false, None);
        assert_eq!(step(&[], [0; 2], false), idle);
        assert_eq!(step(&[6], [0; 2], false), (true, false, false, None));
        assert_eq!(step(&[6], [0; 2], true), idle);
        for button in [9, 10] {
            assert_eq!(step(&[button], [0; 2], true), (false, true, false, None));
            assert_eq!(step(&[button], [0; 2], true), idle);
        }
        assert_eq!(step(&[], [20000, 0], true).3, Some(Key::PageUp));
        for v in [14000, 20000, 0] {
            assert_eq!(step(&[], [v, 0], true), idle);
        }
        assert_eq!(step(&[], [0, 20000], true).3, Some(Key::PageDown));
        assert_eq!(step(&[2], [0; 2], true).3, Some(Key::F8));
        assert_eq!(step(&[0], [0; 2], true).3, Some(Key::Enter));
        assert_eq!(step(&[8], [0; 2], true), (false, false, true, None));
        assert_eq!(step(&[8], [0; 2], true), idle);
    }
}

#[test]
fn held_confirm_does_not_cross_views() {
    let mut pad = Pad::default();
    let mut raw = egui::RawInput::default();
    for down in [true, true, false, true] {
        let mut keys = [false; 15];
        keys[0] = down;
        pad.translate(
            &mut raw,
            Sample {
                keys,
                x: 0,
                y: 0,
                right_y: 0,
                triggers: [0; 2],
                family: Device::Xbox,
            },
        );
    }
    assert_eq!(raw.events.len(), 2);
}

#[test]
fn shoulder_then_confirm_activates_a_native_button() {
    let ctx = egui::Context::default();
    let mut pad = Pad::default();
    let mut clicks = 0;
    for button in [None, Some(10), None, Some(0), Some(0), None] {
        let mut raw = egui::RawInput::default();
        let mut keys = [false; 15];
        if let Some(b) = button {
            keys[b] = true;
        }
        pad.translate(
            &mut raw,
            Sample {
                keys,
                x: 0,
                y: 0,
                right_y: 0,
                triggers: [0; 2],
                family: Device::Xbox,
            },
        );
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if ui.button("Open").clicked() {
                    clicks += 1;
                }
            });
        });
    }
    assert_eq!(clicks, 1);
}

#[test]
fn chat_preserves_reply_quick_and_direction_buttons() {
    let mut pad = Pad {
        chat: true,
        ..Default::default()
    };
    let mut input = egui::RawInput::default();
    for button in [
        None,
        Some(2),
        Some(2),
        None,
        Some(3),
        None,
        Some(13),
        None,
        Some(14),
        None,
        Some(1),
    ] {
        let mut keys = [false; 15];
        if let Some(i) = button {
            keys[i] = true;
        }
        pad.translate(
            &mut input,
            Sample {
                keys,
                x: 0,
                y: 0,
                right_y: 0,
                triggers: [0; 2],
                family: Device::Xbox,
            },
        );
    }
    let pressed: Vec<_> = input
        .events
        .iter()
        .filter_map(|e| match e {
            egui::Event::Key {
                key, pressed: true, ..
            } => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(
        pressed,
        [
            Key::F8,
            Key::F9,
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::Escape
        ]
    );
}

#[test]
fn networking_pad_moves_one_control_at_a_time_and_cancels() {
    use buddy_plugin_api::NetworkMode;
    let tmp = tempfile::tempdir().unwrap();
    let policy = tmp.path().join("network-v1.json");
    crate::atomic_json(&policy, &NetworkMode::Disabled).unwrap();
    let original = std::fs::read(&policy).unwrap();
    let mut screen = crate::network::Settings::new(tmp.path());
    screen.open = true;
    let ctx = egui::Context::default();
    let mut pad = Pad {
        row_navigation: true,
        device: Some(Device::PlayStation),
        ..Default::default()
    };
    let mut frame = |button: Option<usize>, y: i16| {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280., 800.),
            )),
            ..Default::default()
        };
        let sample = Sample {
            keys: std::array::from_fn(|i| Some(i) == button),
            x: 0,
            y,
            right_y: 0,
            triggers: [0; 2],
            family: Device::PlayStation,
        };
        pad.route(&mut raw, sample, true);
        let output = ctx.run(raw, |ctx| {
            pad.schedule_poll(ctx);
            screen.show(ctx, tmp.path(), &crate::theme::Theme::default(), true);
        });
        let focused = ctx
            .memory(|m| m.focused())
            .and_then(|id| ctx.read_response(id))
            .map(|r| r.rect.center());
        (
            focused,
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        )
    };
    for _ in 0..6 {
        frame(None, 0);
    }
    let (mode, delay) = frame(None, 0);
    let mode = mode.unwrap();
    let enabled = frame(Some(11), 0).0.unwrap();
    assert!(enabled.y < mode.y);
    assert_eq!(frame(Some(11), 0).0.unwrap(), enabled);
    frame(None, 0);
    // The top row may follow one or two enabled networking choices.
    let mut name = enabled;
    for _ in 0..3 {
        name = frame(Some(11), 0).0.unwrap();
        frame(None, 0);
    }
    assert!(name.y < enabled.y);
    let save = frame(Some(14), 0).0.unwrap();
    assert!(
        save.x > name.x && save.y == name.y,
        "Name {name:?}, Save {save:?}"
    );
    frame(None, 0);
    assert_eq!(frame(Some(13), 0).0.unwrap(), name);
    frame(None, 0);
    for _ in 0..2 {
        let next = frame(Some(12), 0).0.unwrap();
        frame(None, 0);
        if next == enabled {
            break;
        }
    }
    assert_eq!(frame(None, 0).0.unwrap(), enabled);
    frame(Some(0), 0);
    frame(None, 0);
    assert_eq!(frame(None, 25000).0.unwrap(), mode);
    frame(None, 0);
    let apply = frame(Some(12), 0).0.unwrap();
    assert!(apply.y > mode.y);
    frame(None, 0);
    let cancel = frame(Some(14), 0).0.unwrap();
    assert!(cancel.x > apply.x && cancel.y == apply.y);
    frame(None, 0);
    assert_eq!(frame(Some(13), 0).0.unwrap(), apply);
    frame(None, 0);
    frame(Some(1), 0);
    assert!(!screen.open);
    assert_eq!(std::fs::read(policy).unwrap(), original);
    assert!(
        delay <= Duration::from_millis(33),
        "Idle controller poll delay {delay:?}"
    );
}

#[test]
fn slow_pointer_motion_takes_over_from_navigation() {
    let mut pad = Pad {
        initialized: true,
        ..Default::default()
    };
    let ctx = egui::Context::default();
    for x in 0..=3 {
        let mut raw = egui::RawInput {
            focused: true,
            events: vec![egui::Event::PointerMoved(egui::pos2(x as f32, 0.))],
            ..Default::default()
        };
        pad.poll(&ctx, &mut raw, true);
        assert_eq!(pad.mouse, x == 3);
    }
}
