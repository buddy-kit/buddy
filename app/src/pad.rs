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
    pub back: bool,
    pub held: bool,
    pub keyboard: bool,
    pub mouse: bool,
    pointer: Option<egui::Pos2>,
    pub switch: bool,
    chord: bool,
    stick: bool,
    blocked: bool,
    pub social: bool,
    pub chat: bool,
    pub roster: bool,
    pub invite: bool,
    pub row_navigation: bool,
    pub device: Option<Device>,
    pub family: Option<&'static str>,
}
impl Pad {
    pub fn poll(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput, owned: bool) {
        self.back = false;
        self.social = false;
        self.switch = false;
        if !raw.focused {
            self.held = false;
            self.chord = false;
            self.stick = false;
            self.previous = None;
            return;
        }
        // Observe physical input before injecting navigation keys.
        for event in &raw.events {
            match event {
                egui::Event::PointerMoved(pos) => {
                    if self.pointer.is_some_and(|p| p.distance(*pos) > 2.) {
                        self.keyboard = true;
                        self.mouse = true;
                    }
                    self.pointer = Some(*pos);
                }
                egui::Event::Key { pressed: true, .. }
                | egui::Event::Paste(_)
                | egui::Event::Text(_) => {
                    self.keyboard = true;
                    self.mouse = false;
                }
                egui::Event::PointerButton { pressed: true, .. }
                | egui::Event::MouseWheel { .. } => {
                    self.keyboard = true;
                    self.mouse = true;
                }
                _ => {}
            }
        }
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
            self.stick = false;
            self.device = None;
            ctx.request_repaint_after(Duration::from_millis(400));
            return;
        };
        ctx.request_repaint_after(Duration::from_millis(if owned || self.held {
            16
        } else {
            60
        }));
        self.family = Some(match sample.family {
            Device::PlayStation | Device::DualSense => "×  Select     ○  Back",
            Device::Switch => "B  Select     A  Back",
            Device::Xbox => "A  Select     B  Back",
        });
        self.device = Some(sample.family);
        let chord = sample.keys[7] && sample.keys[8];
        // Wait for release so L3 + R3 still switches games.
        self.social = self.stick && !sample.keys[8] && !sample.keys[7] && !self.chord;
        self.stick = sample.keys[8] && !sample.keys[7] && !self.chord && !self.blocked;
        self.blocked = chord || self.blocked && sample.keys[8];
        self.switch = chord && !self.chord && !owned;
        self.chord = chord;
        self.held = (owned || self.held)
            && (sample.keys.iter().any(|k| *k)
                || sample.x.unsigned_abs() > 16000
                || sample.y.unsigned_abs() > 16000
                || sample.triggers.iter().any(|v| *v > 16000));
        if self.social || self.held || sample.right_y.unsigned_abs() > 11000 {
            self.keyboard = false;
            self.mouse = false;
        }
        if !owned {
            // Capture a baseline on release, before the drawer takes focus.
            self.previous = self.social.then_some(sample.keys);
            return;
        }
        let start = raw.events.len();
        self.translate(raw, sample);
        let code = ctx
            .data_mut(|d| d.remove_temp::<bool>(egui::Id::new("buddy-code-input")))
            .unwrap_or_default();
        if !self.row_navigation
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
    fn translate(&mut self, raw: &mut egui::RawInput, s: Sample) {
        let mut keys = s.keys;
        keys[11] |= s.y < -16000;
        keys[12] |= s.y > 16000;
        keys[13] |= s.x < -16000;
        keys[14] |= s.x > 16000;
        keys[9] |= s.triggers[0] > 16000;
        keys[10] |= s.triggers[1] > 16000;
        let Some(old) = self.previous.replace(keys) else {
            return;
        };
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
            (9, if self.roster { Key::PageUp } else { Key::Tab }),
            (10, if self.roster { Key::PageDown } else { Key::Tab }),
            (11, Key::ArrowUp),
            (12, Key::ArrowDown),
            (13, Key::ArrowLeft),
            (14, Key::ArrowRight),
        ] {
            if (i == 2 || i == 3) && !self.chat && !self.roster && !(i == 2 && self.invite) {
                continue;
            }
            if !keys[i]
                || (old[i]
                    && (i < 9 || (self.roster && i <= 10) || self.repeat.is_none_or(|t| t > now)))
            {
                continue;
            }
            self.repeat = Some(now + Duration::from_millis(if old[i] { 110 } else { 350 }));
            self.back = i == 1;
            raw.modifiers = egui::Modifiers {
                shift: i == 9 && !self.roster,
                ..Default::default()
            };
            let modifiers = egui::Modifiers {
                shift: i == 9 && !self.roster,
                ..Default::default()
            };
            for pressed in [true, false] {
                raw.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                });
            }
            break;
        }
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
