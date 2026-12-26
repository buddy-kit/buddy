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
enum Device {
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
    pub family: Option<&'static str>,
}
impl Pad {
    pub fn poll(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput, owned: bool) {
        self.back = false;
        if !owned || !raw.focused {
            self.previous = None;
            return;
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
            self.family = None;
            ctx.request_repaint_after(Duration::from_millis(400));
            return;
        };
        ctx.request_repaint_after(Duration::from_millis(16));
        self.family = Some(match sample.family {
            Device::PlayStation | Device::DualSense => "×  Select     ○  Back",
            Device::Switch => "B  Select     A  Back",
            Device::Xbox => "A  Select     B  Back",
        });
        let start = raw.events.len();
        self.translate(raw, sample);
        if !ctx.wants_keyboard_input() {
            for event in &mut raw.events[start..] {
                if let egui::Event::Key { key, .. } = event
                    && matches!(
                        key,
                        Key::ArrowDown | Key::ArrowUp | Key::ArrowLeft | Key::ArrowRight
                    )
                {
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
            (9, Key::Tab),
            (10, Key::Tab),
            (11, Key::ArrowUp),
            (12, Key::ArrowDown),
            (13, Key::ArrowLeft),
            (14, Key::ArrowRight),
        ] {
            if !keys[i] || (old[i] && (i < 9 || self.repeat.is_none_or(|t| t > now))) {
                continue;
            }
            self.repeat = Some(now + Duration::from_millis(if old[i] { 110 } else { 350 }));
            self.back = i == 1;
            raw.modifiers = egui::Modifiers {
                shift: i == 9,
                ..Default::default()
            };
            let modifiers = egui::Modifiers {
                shift: i == 9,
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
