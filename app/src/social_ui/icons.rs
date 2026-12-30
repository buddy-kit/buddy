//! Vector controls stay legible without a plugin font or a game installation.
use super::Social;
use crate::pad::Device;
use eframe::egui::{self, Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, Ui, vec2};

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

pub(super) fn gear(p: &Painter, c: Pos2, color: Color32) {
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
    let stroke = Stroke::new(1.8_f32, color);
    p.add(egui::Shape::closed_line(
        teeth.map(|(x, y)| c + vec2(x, y)).to_vec(),
        stroke,
    ));
    p.circle_stroke(c, 3.5, stroke);
}

const RIM: Color32 = Color32::from_rgb(185, 151, 87);
const INK: Color32 = Color32::from_rgb(24, 22, 20);
const PAPER: Color32 = Color32::from_rgb(255, 238, 211);

pub(super) fn shoulder(ui: &mut Ui, pad: Option<Device>, right: bool) -> bool {
    let (r, response) = ui.allocate_exact_size(vec2(40., 40.), egui::Sense::click());
    let label = match pad {
        Some(Device::Xbox) => ["LB", "RB"],
        Some(Device::Switch) => ["L", "R"],
        Some(_) => ["L1", "R1"],
        None => ["PgUp", "PgDn"],
    }[right as usize];
    let mut rounding = egui::CornerRadius::same(2);
    if pad.is_some() {
        if right {
            rounding.ne = 16;
        } else {
            rounding.nw = 16;
        }
    }
    let p = ui.painter();
    p.rect(
        Rect::from_center_size(r.center(), vec2(37., 22.)),
        rounding,
        INK,
        Stroke::new(1.4_f32, if response.hovered() { PAPER } else { RIM }),
        egui::StrokeKind::Inside,
    );
    let font = if pad.is_some() {
        FontId::new(17., egui::TextStyle::Heading.resolve(ui.style()).family)
    } else {
        FontId::proportional(12.)
    };
    p.text(
        r.center()
            + vec2(
                if pad.is_none() {
                    0.
                } else if right {
                    -2.
                } else {
                    2.
                },
                0.,
            ),
        Align2::CENTER_CENTER,
        label,
        font,
        PAPER,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    response.clicked()
}

#[derive(Copy, Clone)]
enum Action {
    Open,
    Back,
    Options,
    Quick,
    Browse,
}
impl Action {
    fn paint(self, ui: &Ui, center: Pos2, pad: Option<Device>) {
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
                Self::Browse => unreachable!(),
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
    pub fn guide(&self, ui: &mut Ui) {
        use Action::*;
        let hints: &[(Action, &str)] = if self.chat_modal() && self.device.is_none() {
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
                (Options, "Options"),
                (Open, "Open"),
                (Back, "Close"),
            ]
        } else {
            &[(Open, "Select"), (Back, "Back")]
        };
        let key = if self.device.is_some() { 29. } else { 46. };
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
            let left = x - text.size().x - 7. - key;
            if left < ui.max_rect().left() {
                break;
            }
            action.paint(ui, egui::pos2(left + key / 2., y), self.device);
            p.galley(
                egui::pos2(x - text.size().x, y - text.size().y / 2.),
                text,
                ui.visuals().text_color(),
            );
            x = left - if space < 510. { 10. } else { 24. };
        }
    }
}
