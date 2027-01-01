//! Vector controls stay legible without a plugin font or a game installation.
use super::Social;
use crate::pad::Device;
use eframe::egui::{self, Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, Ui, vec2};

/// A preview owns its temporary artwork, including late arrivals from paired devices.
pub(crate) struct Prompts {
    dir: Option<tempfile::TempDir>,
    rows: [Option<egui::TextureHandle>; 10],
    retry: [std::time::Instant; 10],
}

impl Prompts {
    pub fn new(command: &mut std::process::Command) -> Self {
        let dir = tempfile::tempdir().ok();
        if let Some(dir) = &dir {
            command.env("BUDDY_PROMPTS_V1", dir.path());
        }
        Self {
            dir,
            rows: Default::default(),
            retry: [std::time::Instant::now(); 10],
        }
    }

    pub fn texture(
        &mut self,
        ctx: &egui::Context,
        device: Option<Device>,
    ) -> Option<egui::TextureId> {
        self.load(ctx, device, false)
    }
    pub fn load(
        &mut self,
        ctx: &egui::Context,
        device: Option<Device>,
        extra: bool,
    ) -> Option<egui::TextureId> {
        if extra && device.is_none() {
            return None;
        }
        let i = match device {
            None => 0,
            Some(Device::PlayStation) => 1,
            Some(Device::DualSense) => 2,
            Some(Device::Xbox) => 3,
            Some(Device::Switch) => 4,
        };
        let (width, suffix) = if extra { (256, ".extra") } else { (640, "") };
        let path = self.dir.as_ref()?.path().join(format!("{i}{suffix}.rgba"));
        let i = if extra { i + 5 } else { i };
        if let Some(t) = &self.rows[i] {
            return Some(t.id());
        }
        let now = std::time::Instant::now();
        if now < self.retry[i] {
            return None;
        }
        self.retry[i] = now + std::time::Duration::from_secs(2);
        let data = crate::theme::asset(&path, (width * 64 * 4) as u64)?;
        if data.len() != width * 64 * 4 {
            return None;
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([width, 64], &data);
        let texture = ctx.load_texture(
            format!("social-controls-{i}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        let id = texture.id();
        self.rows[i] = Some(texture);
        Some(id)
    }
}

fn glyph(p: &Painter, t: egui::TextureId, center: Pos2, index: usize, size: f32) {
    let uv = Rect::from_min_size(egui::pos2(index as f32 * 0.1, 0.), vec2(0.1, 1.)).shrink(0.0007);
    p.image(
        t,
        Rect::from_center_size(center, vec2(size, size)),
        uv,
        Color32::WHITE,
    );
}

pub(super) fn people(p: &Painter, c: Pos2, color: Color32, size: f32) {
    let k = size / 24.;
    let pt = |x: f32, y: f32| c + vec2(x - 12., y - 12.) * k;
    let stroke = Stroke::new(1.8 * k, color);
    p.circle_stroke(pt(9., 8.), 4. * k, stroke);
    let arc = |x: f32, y: f32, rx: f32, ry: f32, start: f32| {
        p.add(egui::Shape::line(
            (0..=16)
                .map(|i| {
                    let a = start + i as f32 * std::f32::consts::PI / 16.;
                    pt(x + a.cos() * rx, y + a.sin() * ry)
                })
                .collect(),
            stroke,
        ));
    };
    arc(9., 20., 7., 6., std::f32::consts::PI);
    arc(16., 8., 4., 4., -std::f32::consts::FRAC_PI_2);
    p.add(egui::epaint::QuadraticBezierShape::from_points_stroke(
        [pt(18., 15.), pt(22., 16.), pt(22., 20.)],
        false,
        Color32::TRANSPARENT,
        stroke,
    ));
}

pub(super) fn gear(p: &Painter, c: Pos2, color: Color32, scale: f32) {
    let teeth = [
        (-2., -10.2),
        (2., -10.2),
        (3., -7.),
        (5., -6.),
        (8., -6.8),
        (10., -3.2),
        (8., -1.2),
        (8., 1.2),
        (10., 3.2),
        (8., 6.8),
        (5., 6.),
        (3., 7.),
        (2., 10.2),
        (-2., 10.2),
        (-3., 7.),
        (-5., 6.),
        (-8., 6.8),
        (-10., 3.2),
        (-8., 1.2),
        (-8., -1.2),
        (-10., -3.2),
        (-8., -6.8),
        (-5., -6.),
        (-3., -7.),
    ];
    let stroke = Stroke::new(1.8_f32 * scale, color);
    p.add(egui::Shape::closed_line(
        teeth.map(|(x, y)| c + vec2(x, y) * scale).to_vec(),
        stroke,
    ));
    p.circle_stroke(c, 3.5 * scale, stroke);
}

const RIM: Color32 = Color32::from_rgb(185, 151, 87);
const INK: Color32 = Color32::from_rgb(24, 22, 20);
const PAPER: Color32 = Color32::from_rgb(255, 238, 211);

pub(crate) fn extra_glyph(p: &Painter, t: egui::TextureId, r: Rect, slot: usize) {
    let uv = Rect::from_min_size(egui::pos2(slot as f32 * 0.25, 0.), vec2(0.25, 1.)).shrink(0.0007);
    p.image(t, r, uv, Color32::WHITE);
}

pub(super) fn trigger(
    ui: &mut Ui,
    texture: Option<egui::TextureId>,
    pad: Device,
    right: bool,
) -> bool {
    let (r, response) = ui.allocate_exact_size(vec2(40., 40.), egui::Sense::click());
    let label = match pad {
        Device::Xbox => ["LT", "RT"],
        Device::Switch => ["ZL", "ZR"],
        _ => ["L2", "R2"],
    }[right as usize];
    if let Some(t) = texture {
        extra_glyph(ui.painter(), t, r, right as usize);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        return response.clicked();
    }
    let mut rounding = egui::CornerRadius::same(2);
    if right {
        rounding.ne = 16;
    } else {
        rounding.nw = 16;
    }
    let p = ui.painter();
    p.rect(
        Rect::from_center_size(r.center(), vec2(37., 22.)),
        rounding,
        INK,
        Stroke::new(1.4_f32, if response.hovered() { PAPER } else { RIM }),
        egui::StrokeKind::Inside,
    );
    let font = FontId::new(17., egui::TextStyle::Heading.resolve(ui.style()).family);
    p.text(
        r.center() + vec2(if right { -2. } else { 2. }, 0.),
        Align2::CENTER_CENTER,
        label,
        font,
        PAPER,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    response.clicked()
}

#[derive(Copy, Clone)]
pub(crate) enum Action {
    Open,
    Back,
    Options,
    Quick,
    Browse,
    Next,
    Delete,
}
impl Action {
    pub(crate) fn paint(
        self,
        ui: &Ui,
        center: Pos2,
        pad: Option<Device>,
        texture: Option<egui::TextureId>,
    ) {
        if let Some(t) = texture {
            let p = ui.painter();
            if matches!(self, Self::Browse) {
                for i in 0..2 {
                    glyph(p, t, center + vec2(i as f32 * 28. - 14., 0.), 4 + i, 30.);
                }
            } else {
                let col = match self {
                    Self::Next => 7,
                    Self::Delete => 6,
                    _ => self as usize,
                };
                glyph(p, t, center, col, 35.);
                if pad.is_none() && (1..=3).contains(&col) {
                    let text = ["", "Esc", "F8", "F9"][col];
                    p.text(
                        center,
                        Align2::CENTER_CENTER,
                        text,
                        FontId::proportional(12.),
                        PAPER,
                    );
                }
            }
            return;
        }
        if matches!(self, Self::Next | Self::Delete) {
            let d = if matches!(self, Self::Next) { 1. } else { -1. };
            ui.painter().add(egui::Shape::line(
                vec![
                    center + vec2(-5. * d, -7.),
                    center + vec2(4. * d, 0.),
                    center + vec2(-5. * d, 7.),
                ],
                Stroke::new(2_f32, PAPER),
            ));
            return;
        }
        let p = ui.painter();
        let Some(pad) = pad else {
            p.rect(
                Rect::from_center_size(center, vec2(46., 26.)),
                5.,
                INK,
                Stroke::new(1_f32, RIM),
                egui::StrokeKind::Inside,
            );
            let key = match self {
                Self::Open => "Enter",
                Self::Back => "Esc",
                Self::Options => "F8",
                Self::Quick => "F9",
                Self::Next | Self::Delete => unreachable!(),
                Self::Browse => {
                    let stroke = Stroke::new(1.6_f32, PAPER);
                    for sign in [-1., 1.] {
                        let head = center + vec2(8., 6.) * sign;
                        p.line_segment([head, head - vec2(0., 12.) * sign], stroke);
                        for x in [-4., 4.] {
                            p.line_segment([head, head - vec2(x, 4.) * sign], stroke);
                        }
                    }
                    return;
                }
            };
            p.text(
                center,
                Align2::CENTER_CENTER,
                key,
                FontId::proportional(14.),
                PAPER,
            );
            return;
        };
        let stroke = Stroke::new(2_f32, PAPER);
        let pt = |x, y| center + vec2(x, y);
        if matches!(self, Self::Browse) {
            let path = [
                (-4., -12.),
                (4., -12.),
                (4., -4.),
                (12., -4.),
                (12., 4.),
                (4., 4.),
                (4., 12.),
                (-4., 12.),
                (-4., 4.),
                (-12., 4.),
                (-12., -4.),
                (-4., -4.),
            ];
            p.rect_filled(Rect::from_center_size(center, vec2(8., 24.)), 1., INK);
            p.rect_filled(Rect::from_center_size(center, vec2(24., 8.)), 1., INK);
            p.add(egui::Shape::closed_line(
                path.map(|(x, y)| pt(x, y)).to_vec(),
                Stroke::new(1.3_f32, RIM),
            ));
            for d in [-1., 1.] {
                p.add(egui::Shape::line(
                    vec![pt(-2., d * 6.), pt(0., d * 9.), pt(2., d * 6.)],
                    Stroke::new(1.2_f32, PAPER),
                ));
            }
            return;
        }
        p.circle(center, 12.7, INK, Stroke::new(1.4_f32, RIM));
        if matches!(pad, Device::DualSense | Device::PlayStation) {
            match self {
                Self::Open => {
                    for x in [-5., 5.] {
                        p.line_segment([pt(x, -5.), pt(-x, 5.)], stroke);
                    }
                }
                Self::Back => {
                    p.circle_stroke(center, 6., stroke);
                }
                Self::Options => {
                    p.rect_stroke(
                        Rect::from_center_size(center, vec2(11., 11.)),
                        1.,
                        stroke,
                        egui::StrokeKind::Middle,
                    );
                }
                Self::Quick => {
                    p.add(egui::Shape::closed_line(
                        vec![pt(0., -7.), pt(-6., 5.), pt(6., 5.)],
                        stroke,
                    ));
                }
                Self::Browse | Self::Next | Self::Delete => unreachable!(),
            }
        } else {
            let letters = if matches!(pad, Device::Switch) {
                ["B", "A", "Y", "X"]
            } else {
                ["A", "B", "X", "Y"]
            };
            p.text(
                center,
                Align2::CENTER_CENTER,
                letters[self as usize],
                FontId::new(18., egui::TextStyle::Heading.resolve(ui.style()).family),
                PAPER,
            );
        }
    }
}

impl Social {
    pub fn bumper(&self, ui: &mut Ui, right: bool) {
        let Some(pad) = self.device else { return };
        if let Some(t) = self.glyphs {
            let (r, _) = ui.allocate_exact_size(vec2(34., 34.), egui::Sense::hover());
            glyph(ui.painter(), t, r.center(), 8 + right as usize, 34.);
        } else {
            ui.label(pad.bumpers()[right as usize]);
        }
    }

    pub fn menu_hint(&self, ui: &mut Ui) {
        let Some(pad) = self.device else { return };
        if let Some(t) = self.extra {
            let (r, _) = ui.allocate_exact_size(vec2(30., 30.), egui::Sense::hover());
            extra_glyph(ui.painter(), t, r, 2);
        } else {
            ui.label(pad.menu());
        }
    }

    pub fn guide(&self, ui: &mut Ui) {
        use Action::*;
        if self.mouse {
            return;
        }
        let hints: &[(Action, &str)] = if self.picker.is_some() {
            &[(Browse, "Browse"), (Open, "Open"), (Back, "Close")]
        } else if self.invite_active() && self.device.is_some() {
            &[
                (Browse, "Letter"),
                (Next, "Next"),
                (Delete, "Delete"),
                (Options, "Copy"),
                (Open, "Pair"),
                (Back, "Back"),
            ]
        } else if self.chat_typing() && self.device.is_some() {
            &[
                (Options, "Erase"),
                (Quick, "Shift"),
                (Open, "Type"),
                (Back, "Back"),
            ]
        } else if self.chat_typing() {
            &[(Open, "Review"), (Back, "Back")]
        } else if self.chat_modal() && self.device.is_none() {
            &[(Open, "Send"), (Back, "Back")]
        } else if self.chat_modal() {
            &[
                (Options, "Reply"),
                (Quick, "Replies"),
                (Open, "Select"),
                (Back, "Back"),
            ]
        } else if self.roster_active() {
            &[
                (Browse, "Browse"),
                (Options, "Settings"),
                (Open, "Open"),
                (Back, "Close"),
            ]
        } else {
            &[(Open, "Select"), (Back, "Back")]
        };

        let space = ui.available_width();
        let p = ui.painter();
        let mut x = ui.max_rect().right();
        let y = ui.max_rect().center().y;
        let size = if space < 510. { 15. } else { 18. };
        for &(action, label) in hints.iter().rev() {
            let text = p.layout_no_wrap(
                label.into(),
                FontId::proportional(size),
                ui.visuals().text_color(),
            );
            let key = if matches!(action, Browse) && self.glyphs.is_some() {
                58.
            } else if self.device.is_some() || self.glyphs.is_some() {
                35.
            } else {
                46.
            };
            let left = x - text.size().x - 7. - key;
            if left < ui.max_rect().left() {
                break;
            }
            action.paint(ui, egui::pos2(left + key / 2., y), self.device, self.glyphs);
            p.galley(
                egui::pos2(x - text.size().x, y - text.size().y / 2.),
                text,
                ui.visuals().text_color(),
            );
            x = left - if space < 510. { 10. } else { 24. };
        }
    }
}

#[test]
fn prompt_families_require_a_complete_strip() {
    let ctx = egui::Context::default();
    let mut prompts = Prompts::new(&mut std::process::Command::new("fixture"));
    let dir = prompts.dir.as_ref().unwrap().path().to_owned();
    for (i, pad) in [
        None,
        Some(Device::PlayStation),
        Some(Device::DualSense),
        Some(Device::Xbox),
        Some(Device::Switch),
    ]
    .into_iter()
    .enumerate()
    {
        let path = dir.join(format!("{i}.rgba"));
        std::fs::write(&path, [0; 4]).unwrap();
        assert!(prompts.texture(&ctx, pad).is_none());
        std::fs::write(&path, vec![255; 640 * 64 * 4]).unwrap();
        prompts.retry[i] = std::time::Instant::now();
        let texture = prompts.texture(&ctx, pad).unwrap();
        assert_eq!(prompts.rows[i].as_ref().unwrap().id(), texture);
        let path = dir.join(format!("{i}.extra.rgba"));
        std::fs::write(&path, vec![255; 256 * 64 * 4]).unwrap();
        assert_eq!(prompts.load(&ctx, pad, true).is_some(), pad.is_some());
    }
}
