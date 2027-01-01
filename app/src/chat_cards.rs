//! Fixed-height, width-bounded chat bubbles and game cards.
use super::{can_view, decode_icon, format_clock, is_build, nearest};
use crate::plugins::Installed;
use buddy_net::chat::{Direction, Message, Payload, ShareCard, ShareCell};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind,
    TextureHandle, Vec2,
};
use std::collections::BTreeMap;

const GAP: f32 = 4.;
const CARD_PAD: f32 = 7.;
const CARD_MAX: f32 = 355.;
const PLOT_H: f32 = 44.;

#[derive(Default)]
pub(super) struct MessageAction {
    pub view: bool,
    pub reply: bool,
    pub jump: Option<String>,
    pub rect: Option<Rect>,
}

fn color(ui: &egui::Ui) -> Color32 {
    ui.visuals().text_color()
}
fn weak(ui: &egui::Ui) -> Color32 {
    ui.visuals().weak_text_color()
}
fn accent(card: &ShareCard, ui: &egui::Ui) -> Color32 {
    card.accent
        .map(|a| Color32::from_rgb(a[0], a[1], a[2]))
        .unwrap_or(ui.visuals().selection.stroke.color)
}
fn stroke(ui: &egui::Ui) -> Stroke {
    Stroke::new(1.0_f32, ui.visuals().widgets.inactive.bg_stroke.color)
}

pub(super) fn game_name(id: &str) -> &str {
    match id {
        "dota2" => "Dota 2",
        "ravenswatch" => "Ravenswatch",
        "hades2" | "hades-2" => "Hades II",
        _ => id,
    }
}
fn compact(text: &str, n: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut result: String = line.chars().take(n).collect();
    if line.chars().count() > n {
        result.push('…');
    }
    result
}
fn kind(card: &ShareCard) -> &'static str {
    if is_build(&card.format) {
        "Build"
    } else {
        "Replay"
    }
}
pub(super) fn quote(history: &[Message], id: &str) -> String {
    match history.iter().find(|m| m.id == id).map(|m| &m.payload) {
        Some(Payload::Share(card)) => format!(
            "{} · {} · {}",
            game_name(&card.plugin_id),
            kind(card),
            compact(&card.title, 30)
        ),
        Some(Payload::Text(text) | Payload::Reply { text, .. }) => compact(text, 30),
        None => "Message unavailable".into(),
    }
}
fn text(p: &egui::Painter, r: Rect, align: Align2, s: &str, size: f32, c: Color32) {
    if r.width() <= 0. || r.height() <= 0. {
        return;
    }
    let font = FontId::proportional(size);
    let mut label = s.to_owned();
    let mut galley = p.layout_no_wrap(label.clone(), font.clone(), c);
    // Clip only after fitting text, so narrow windows show ellipsis, not half letters.
    if galley.size().x > r.width() {
        let mut chars: Vec<_> = label.chars().collect();
        while !chars.is_empty() {
            chars.pop();
            label = chars.iter().collect::<String>() + "…";
            galley = p.layout_no_wrap(label.clone(), font.clone(), c);
            if galley.size().x <= r.width() {
                break;
            }
        }
    }
    let pos = align.anchor_size(r.center(), galley.size()).min;
    let x = if align == Align2::LEFT_CENTER {
        r.left()
    } else if align == Align2::RIGHT_CENTER {
        r.right() - galley.size().x
    } else {
        pos.x
    };
    p.with_clip_rect(r)
        .galley(Pos2::new(x, r.center().y - galley.size().y / 2.), galley, c);
}
fn slot_texture(
    ui: &egui::Ui,
    cache: &mut BTreeMap<String, TextureHandle>,
    cell: &ShareCell,
) -> Option<egui::TextureId> {
    let data = cell.icon_png_hex.as_ref()?;
    if !cache.contains_key(data) {
        if cache.len() >= 64 {
            cache.clear();
        }
        let img = decode_icon(data)?;
        let tex = ui.ctx().load_texture(
            format!("card-art-{}", cache.len()),
            img,
            egui::TextureOptions::LINEAR,
        );
        cache.insert(data.clone(), tex);
    }
    cache.get(data).map(|t| t.id())
}
/// Fit without changing the source aspect ratio; unused space remains the
/// slot background, rather than stretching the hero/item artwork.
pub(super) fn fit_art(rect: Rect, source: Vec2) -> Rect {
    let scale =
        (rect.width().max(0.) / source.x.max(1.)).min(rect.height().max(0.) / source.y.max(1.));
    Rect::from_center_size(rect.center(), source * scale)
}
fn image(p: &egui::Painter, rect: Rect, tex: egui::TextureId) {
    p.image(
        tex,
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
        Color32::WHITE,
    );
}
fn row(ui: &mut egui::Ui, width: f32, height: f32, outgoing: bool) -> (Rect, Rect) {
    let full = ui.available_width().max(1.);
    let (row, _) = ui.allocate_exact_size(Vec2::new(full, height + 2.), Sense::hover());
    let x = if outgoing {
        row.right() - width
    } else {
        row.left()
    };
    (
        row,
        Rect::from_min_size(Pos2::new(x, row.top()), Vec2::new(width, height)),
    )
}
fn reply_menu(ui: &mut egui::Ui, bubble: Rect, id: &str) -> bool {
    let response = ui.interact(bubble, ui.id().with(("reply", id)), Sense::click());
    let mut reply = false;
    response.context_menu(|ui| {
        if ui.button("Reply").clicked() {
            reply = true;
            ui.close();
        }
    });
    reply
}
fn delivery(ui: &mut egui::Ui, r: Rect, delivered: bool, id: &str) {
    let c = r.center();
    let p = ui.painter();
    let s = Stroke::new(
        1.2_f32,
        if delivered {
            Color32::from_rgb(74, 180, 118)
        } else {
            weak(ui)
        },
    );
    if delivered {
        p.line_segment([c + Vec2::new(-4., 0.), c + Vec2::new(-1., 3.)], s);
        p.line_segment([c + Vec2::new(-1., 3.), c + Vec2::new(5., -4.)], s);
    } else {
        p.circle_stroke(c, 4.5, s);
        p.line_segment([c, c + Vec2::new(0., -2.7)], s);
        p.line_segment([c, c + Vec2::new(2.4, 1.)], s);
    }
    ui.interact(r, ui.id().with(("delivery", id)), Sense::hover())
        .on_hover_text(if delivered {
            "Delivered"
        } else {
            "Waiting for delivery"
        });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Emoji {
    Up,
    Down,
    Heart,
    Happy,
    Sad,
}
fn emoji(ch: char) -> Option<Emoji> {
    Some(match ch {
        '\u{1f44d}' => Emoji::Up,
        '\u{1f44e}' => Emoji::Down,
        '\u{2764}' => Emoji::Heart,
        '\u{263a}' | '\u{1f642}' | '\u{1f600}' => Emoji::Happy,
        '\u{2639}' | '\u{1f641}' => Emoji::Sad,
        _ => return None,
    })
}
fn paint_emoji(p: &egui::Painter, r: Rect, kind: Emoji) {
    let center = r.center();
    let scale = r.width().min(r.height()) / 18.;
    let pt = |x: f32, y: f32| center + Vec2::new(x * scale, y * scale);
    let outline = Color32::from_rgb(215, 217, 224);
    let s = Stroke::new((1.45 * scale).max(0.9), outline);
    match kind {
        Emoji::Up | Emoji::Down => {
            let sign = if kind == Emoji::Up { 1. } else { -1. };
            let t = |x: f32, y: f32| pt(x, y * sign);
            let shape = [
                (-4., -1.),
                (-1., -5.),
                (0., -8.),
                (2., -7.),
                (3., -4.),
                (2., -1.),
                (7., -1.),
                (8., 1.),
                (6., 6.),
                (4., 7.),
                (-4., 7.),
            ];
            p.add(egui::Shape::closed_line(
                shape.iter().map(|(x, y)| t(*x, *y)).collect(),
                s,
            ));
            let cuff = Rect::from_two_pos(t(-8., -1.), t(-5., 7.));
            p.rect(cuff, 1., Color32::from_gray(83), s, StrokeKind::Inside);
        }
        Emoji::Heart => {
            let shape = [
                (0., 7.),
                (-7., 0.),
                (-8., -3.),
                (-6., -6.),
                (-3., -7.),
                (0., -4.),
                (3., -7.),
                (6., -6.),
                (8., -3.),
                (7., 0.),
            ];
            p.add(egui::Shape::closed_line(
                shape.iter().map(|(x, y)| pt(*x, *y)).collect(),
                Stroke::new((1.7 * scale).max(1.), Color32::from_rgb(231, 104, 121)),
            ));
        }
        Emoji::Happy | Emoji::Sad => {
            p.circle_stroke(center, 7.5 * scale, s);
            p.circle_filled(pt(-2.7, -2.1), 1.0 * scale, outline);
            p.circle_filled(pt(2.7, -2.1), 1.0 * scale, outline);
            let y = if kind == Emoji::Happy { 1. } else { -1. };
            p.add(egui::Shape::line(
                vec![
                    pt(-3.5, 2.),
                    pt(-1.6, 2. + 2. * y),
                    pt(1.6, 2. + 2. * y),
                    pt(3.5, 2.),
                ],
                s,
            ));
        }
    }
}
pub(super) fn emoji_button(ui: &mut egui::Ui, token: &str) -> bool {
    let (r, response) = ui.allocate_exact_size(Vec2::new(27., 27.), Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(r, 4., ui.visuals().widgets.hovered.bg_fill);
    }
    if let Some(kind) = token.chars().next().and_then(emoji) {
        paint_emoji(ui.painter(), r.shrink(4.), kind);
    }
    response
        .on_hover_text(match token.chars().next().and_then(emoji) {
            Some(Emoji::Up) => "Thumbs up",
            Some(Emoji::Down) => "Thumbs down",
            Some(Emoji::Heart) => "Heart",
            Some(Emoji::Happy) => "Happy",
            _ => "Sad",
        })
        .clicked()
}

fn bubble_text(
    ui: &egui::Ui,
    t: &str,
    max: f32,
) -> (std::sync::Arc<egui::Galley>, BTreeMap<usize, Emoji>) {
    let mut icons = BTreeMap::new();
    let mut visible = String::new();
    let mut i = 0;
    let mut after = false;
    for ch in t.chars() {
        if ch == '\u{fe0f}' && after {
            after = false;
            continue;
        }
        if let Some(e) = emoji(ch) {
            icons.insert(i, e);
            visible.push('\u{2003}');
            after = true;
        } else {
            visible.push(ch);
            after = false;
        }
        i += 1;
    }
    (
        ui.painter().layout(
            visible,
            FontId::proportional(if ui.available_width() >= 360. {
                17.
            } else {
                13.
            }),
            color(ui),
            max,
        ),
        icons,
    )
}
fn draw_bubble_text(
    p: &egui::Painter,
    pos: Pos2,
    galley: std::sync::Arc<egui::Galley>,
    icons: &BTreeMap<usize, Emoji>,
    c: Color32,
) {
    let mut i = 0;
    for row in &galley.rows {
        for glyph in &row.glyphs {
            if let Some(e) = icons.get(&i) {
                let center = pos
                    + row.pos.to_vec2()
                    + Vec2::new(glyph.pos.x + glyph.advance_width / 2., row.size.y / 2.);
                paint_emoji(p, Rect::from_center_size(center, Vec2::splat(13.)), *e);
            }
            i += 1;
        }
        if row.ends_with_newline {
            i += 1;
        }
    }
    p.galley(pos, galley, c);
}
// Chat text occupies at most 82% of the lane, even on the compact HUD.
// Keep a visible opposite-side gutter and never exceed the available width.
#[derive(Clone, Copy)]
struct TextBubbleLayout {
    maximum: f32,
    pad: f32,
    delivery_width: f32,
    delivery_footer: f32,
}

impl TextBubbleLayout {
    fn new(available: f32, outgoing: bool) -> Self {
        let available = available.max(1.);
        let maximum = (available * 0.82).min(CARD_MAX).max(available.min(45.));
        let pad = 10_f32.min(maximum / 5.);
        let delivery_width = if outgoing && maximum >= 60. { 15. } else { 0. };
        let delivery_footer = if outgoing && delivery_width == 0. {
            15.
        } else {
            0.
        };
        Self {
            maximum,
            pad,
            delivery_width,
            delivery_footer,
        }
    }

    fn text_width(self) -> f32 {
        (self.maximum - 2. * self.pad - self.delivery_width).max(1.)
    }

    fn width(self, text_width: f32, quote_width: f32) -> f32 {
        ((text_width + self.delivery_width).max(quote_width) + 2. * self.pad)
            .max(34_f32.min(self.maximum))
            .min(self.maximum)
    }
}

fn blend(a: Color32, b: Color32, amount: f32) -> Color32 {
    let channel = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * amount).round() as u8;
    Color32::from_rgb(
        channel(a.r(), b.r()),
        channel(a.g(), b.g()),
        channel(a.b(), b.b()),
    )
}

fn luminance(c: Color32) -> f32 {
    let linear = |channel: u8| {
        let s = channel as f32 / 255.;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
}

fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn readable_fill(fill: Color32, text: Color32) -> Color32 {
    if contrast(fill, text) >= 4.5 {
        return fill;
    }
    let opposite = if contrast(Color32::BLACK, text) >= contrast(Color32::WHITE, text) {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    // A themed accent may be too close to its text color. Choose the smallest
    // opaque shade adjustment that keeps normal message text readable.
    for step in 1..=10 {
        let candidate = blend(fill, opposite, step as f32 / 10.);
        if contrast(candidate, text) >= 4.5 {
            return candidate;
        }
    }
    opposite
}

fn bubble_paint(
    visuals: &egui::Visuals,
    outgoing: bool,
    highlight: bool,
) -> (Color32, Stroke, CornerRadius) {
    let base = visuals.window_fill;
    let ink = visuals.text_color();
    let accent = visuals.selection.stroke.color;
    let candidate = if outgoing {
        blend(blend(base, visuals.selection.bg_fill, 0.75), accent, 0.18)
    } else {
        blend(base, ink, 0.12)
    };
    let fill = readable_fill(candidate, ink);
    let edge = if highlight {
        Stroke::new(1.7_f32, accent)
    } else if outgoing {
        Stroke::new(1_f32, blend(fill, accent, 0.40))
    } else {
        Stroke::new(1_f32, blend(fill, ink, 0.20))
    };
    let radius = CornerRadius {
        nw: 12,
        ne: 12,
        sw: if outgoing { 12 } else { 4 },
        se: if outgoing { 4 } else { 12 },
    };
    (fill, edge, radius)
}

pub(super) fn draw_text(
    ui: &mut egui::Ui,
    m: &Message,
    t: &str,
    to: Option<&str>,
    history: &[Message],
    highlight: bool,
) -> MessageAction {
    let outgoing = m.direction == Direction::Outgoing;
    let layout = TextBubbleLayout::new(ui.available_width(), outgoing);
    let (galley, icons) = bubble_text(ui, t, layout.text_width());
    let quoted = to.map(|id| format!("Reply · {}", quote(history, id)));
    let quote_height = if quoted.is_some() { 20. } else { 0. };
    let quote_width = quoted.as_ref().map_or(0., |label| {
        ui.painter()
            .layout_no_wrap(label.clone(), FontId::proportional(10.), weak(ui))
            .size()
            .x
            + 13.
    });
    let width = layout.width(galley.size().x, quote_width);
    let height = galley.size().y + 2. * layout.pad + quote_height + layout.delivery_footer;
    let (r, b) = row(ui, width, height, outgoing);
    let mut action = MessageAction {
        rect: Some(r),
        ..Default::default()
    };
    if !ui.is_rect_visible(r) {
        return action;
    }
    action.reply = reply_menu(ui, b, &m.id);
    let p = ui.painter().with_clip_rect(r);
    let (fill, edge, radius) = bubble_paint(ui.visuals(), outgoing, highlight);
    p.rect(b, radius, fill, edge, StrokeKind::Inside);
    let mut pos = b.min + Vec2::splat(layout.pad);
    if let Some(id) = to {
        let q = Rect::from_min_size(pos, Vec2::new((b.width() - 2. * layout.pad).max(1.), 17.));
        p.rect_filled(q, 3., ui.visuals().extreme_bg_color.gamma_multiply(0.6));
        p.rect_filled(
            Rect::from_min_size(q.min, Vec2::new(2., q.height())),
            1.,
            ui.visuals().selection.stroke.color,
        );
        text(
            &p,
            q.shrink2(Vec2::new(5., 0.)),
            Align2::LEFT_CENTER,
            quoted.as_deref().unwrap_or(""),
            10.,
            weak(ui),
        );
        let readable = history.iter().any(|target| target.id == id);
        let response = ui
            .interact(
                q,
                ui.id().with(("quote", &m.id)),
                if readable {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            )
            .on_hover_text(if readable {
                "Jump to message"
            } else {
                "Original message unavailable"
            });
        if response.clicked() {
            action.jump = Some(id.to_owned());
        }
        pos.y += quote_height;
    }
    let content = Rect::from_min_size(
        pos,
        Vec2::new(
            (b.width() - 2. * layout.pad - layout.delivery_width).max(1.),
            galley.size().y,
        ),
    );
    draw_bubble_text(&p.with_clip_rect(content), pos, galley, &icons, color(ui));
    if outgoing && b.width() >= 20. {
        delivery(
            ui,
            Rect::from_min_size(b.right_bottom() - Vec2::new(17., 17.), Vec2::splat(13.)),
            m.delivered,
            &m.id,
        );
    }

    action
}
fn number_short(s: &str) -> String {
    if let Ok(v) = s.parse::<f64>() {
        if v.abs() >= 10000. {
            return format!("{:.1}k", v / 1000.);
        }
    }
    s.to_owned()
}
fn stats(card: &ShareCard) -> Vec<String> {
    super::layout::metrics(card)
        .map(|(key, value)| match key.to_ascii_lowercase().as_str() {
            "k/d/a" | "kda" | "time" | "duration" => value.clone(),
            "chapter" => format!("Ch{value}"),
            "level" => format!("Lv{value}"),
            "damage" => format!("{} dmg", number_short(value)),
            "gpm" => format!("{value} GPM"),
            "xpm" => format!("{value} XPM"),
            _ => format!("{key} {value}"),
        })
        .collect()
}
fn paint_cell(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    r: Rect,
    cache: &mut BTreeMap<String, TextureHandle>,
    cell: Option<&ShareCell>,
    id: &str,
    index: usize,
) {
    p.rect(
        r,
        3.,
        ui.visuals().extreme_bg_color,
        stroke(ui),
        StrokeKind::Inside,
    );
    let hint = if let Some(cell) = cell {
        if let Some(tex) = slot_texture(ui, cache, cell) {
            let size = cell
                .icon_png_hex
                .as_ref()
                .and_then(|key| cache.get(key))
                .map(|texture| texture.size_vec2())
                .unwrap_or(r.size());
            image(p, fit_art(r.shrink(1.), size), tex);
        } else {
            text(
                p,
                r.shrink(2.),
                Align2::CENTER_CENTER,
                &cell.value,
                if r.width() > 45. { 11. } else { 9. },
                weak(ui),
            );
        }
        cell.tooltip.as_deref().unwrap_or(&cell.value)
    } else {
        "Empty or unobserved slot"
    };
    ui.interact(r, ui.id().with(("cell", id, index)), Sense::hover())
        .on_hover_text(hint);
}
pub(super) fn card_height(has_series: bool, has_strip: bool) -> f32 {
    5. + 29. + 32. + if has_strip { 27. } else { 0. } + if has_series { PLOT_H } else { 0. } + 4.
}
pub(super) fn draw_card(
    ui: &mut egui::Ui,
    m: &Message,
    card: &ShareCard,
    installed: &[Installed],
    cache: &mut BTreeMap<String, TextureHandle>,
    selected: &mut u32,
    downloading: bool,
    progress:Option<u8>,
    failed:bool,
    highlight: bool,
) -> MessageAction {
    let outgoing = m.direction == Direction::Outgoing;
    let width = (ui.available_width() - 23.).clamp(55., CARD_MAX);
    let lead = super::layout::hint(card, "@lead").unwrap_or("Hero");
    let positions = super::layout::slots(card);
    let dynamic = card.inventory.as_ref();
    let strip = dynamic.is_some()
        || positions.is_some()
        || card
            .cells
            .iter()
            .any(|c| !c.label.eq_ignore_ascii_case(lead));
    let labeled_slots = positions.is_some()
        && card.cells.iter().any(|cell| {
            !cell.label.eq_ignore_ascii_case(lead) && slot_texture(ui, cache, cell).is_none()
        });
    let extra = if dynamic.is_some() || (labeled_slots && positions.is_some_and(|n| n > 3)) {
        27.
    } else {
        0.
    };
    let height = card_height(!card.series.is_empty(), strip) + extra;
    let (row, b) = row(ui, width, height, outgoing);
    let mut action = MessageAction {
        rect: Some(row),
        ..Default::default()
    };
    if !ui.is_rect_visible(row) {
        return action;
    }
    action.reply = reply_menu(ui, b, &m.id);
    let p = ui.painter().with_clip_rect(row);
    let a = accent(card, ui);
    let fill = if outgoing {
        ui.visuals().selection.bg_fill.gamma_multiply(0.45)
    } else {
        ui.visuals().widgets.noninteractive.bg_fill
    };
    let edge = if highlight {
        Stroke::new(1.7_f32, a)
    } else {
        stroke(ui)
    };
    p.rect(b, CornerRadius::same(5), fill, edge, StrokeKind::Inside);
    let left = b.left() + CARD_PAD;
    let right = b.right() - CARD_PAD;
    let top = b.top() + 5.;
    let logo = crate::game_icon(
        ui.ctx(),
        &card.plugin_id,
        installed.iter().find(|x| x.manifest.id == card.plugin_id),
    );
    image(
        &p,
        Rect::from_min_size(Pos2::new(left, top + 2.), Vec2::splat(21.)),
        logo.id(),
    );
    let button = Rect::from_min_size(Pos2::new(right - 77., top + 1.), Vec2::new(77., 23.));
    let name = installed
        .iter()
        .find(|p| p.manifest.id == card.plugin_id)
        .map(|p| p.manifest.name.as_str())
        .unwrap_or_else(|| game_name(&card.plugin_id));
    let size = if card.size_bytes < 1024 {
        format!("{} B", card.size_bytes)
    } else if card.size_bytes < 1048576 {
        format!("{:.1} KB", card.size_bytes as f64 / 1024.)
    } else {
        format!("{:.1} MB", card.size_bytes as f64 / 1048576.)
    };
    let name_area = Rect::from_min_max(
        Pos2::new(left + 26., top),
        Pos2::new(button.left() - 4., top + 14.),
    );
    text(&p, name_area, Align2::LEFT_CENTER, name, 13., color(ui));
    text(
        &p,
        Rect::from_min_max(
            Pos2::new(left + 26., top + 13.),
            Pos2::new(button.left() - 4., top + 25.),
        ),
        Align2::LEFT_CENTER,
        &format!("Full {}: {size}", kind(card).to_lowercase()),
        10.,
        weak(ui),
    );
    let enabled = can_view(installed, m.direction, card, downloading);
    let response = ui.interact(
        button,
        ui.id().with(("view", &card.recording_ref)),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let percent;
    let (label, hint) = if outgoing {
        (if m.delivered { "Sent" } else { "Queued" }, "Shared by you")
    } else if let Some(n)=progress {
        percent=if n==0{"Connecting".to_owned()}else{format!("{n}%")};
        (percent.as_str(),"Downloading recording")
    } else if downloading {
        ("Busy","Another download is in progress")
    } else if enabled && failed {
        ("Retry","Download failed. Try again.")
    } else if enabled {
        ("View replay ›", "Open with the game plugin")
    } else {
        (
            "Preview only",
            "A compatible game plugin is required to open the full file",
        )
    };
    let tint = if enabled { a } else { weak(ui) };
    p.rect(
        button,
        4.,
        tint.gamma_multiply(if response.hovered() && enabled {
            0.40
        } else {
            0.20
        }),
        Stroke::new(1.0_f32, tint.gamma_multiply(0.7)),
        StrokeKind::Inside,
    );
    text(
        &p,
        button.shrink(2.),
        Align2::CENTER_CENTER,
        label,
        11.,
        if enabled { color(ui) } else { weak(ui) },
    );
    action.view = response.on_hover_text(hint).clicked() && enabled;
    let hero_y = top + 29.;
    let hero = card
        .cells
        .iter()
        .find(|c| c.label.eq_ignore_ascii_case(lead));
    let hero_width = if positions.is_some() { 44. } else { 30. };
    let hero_rect = Rect::from_min_size(Pos2::new(left, hero_y), Vec2::new(hero_width, 27.));
    let portrait = hero.filter(|cell| slot_texture(ui, cache, cell).is_some());
    if let Some(hero) = portrait {
        paint_cell(
            ui,
            &p,
            hero_rect,
            cache,
            Some(hero),
            &card.recording_ref,
            90,
        );
    }
    let hero_name = hero.map(|c| c.value.as_str()).unwrap_or(&card.title);
    let hero_left = if portrait.is_some() {
        left + hero_width + 4.
    } else {
        left
    };
    let mut metrics = stats(card);
    let all = metrics.join(" · ");
    let available = (right - hero_left).max(0.);
    let measured = p
        .layout_no_wrap(all.clone(), FontId::proportional(11.), weak(ui))
        .size()
        .x;
    let metric_width = measured
        .ceil()
        .min((available * 0.56).max(68.))
        .min(available);
    let split = right - metric_width;
    let hero_end = (split - 4.).max(hero_left);
    text(
        &p,
        Rect::from_min_max(
            Pos2::new(hero_left, hero_y),
            Pos2::new(hero_end, hero_y + 15.),
        ),
        Align2::LEFT_CENTER,
        hero_name,
        13.,
        color(ui),
    );
    let suffix = card
        .title
        .strip_prefix(hero_name)
        .map(|s| s.trim_matches(|c: char| c.is_whitespace() || c == '·' || c == '-' || c == '—'))
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    text(
        &p,
        Rect::from_min_max(
            Pos2::new(hero_left, hero_y + 15.),
            Pos2::new(hero_end, hero_y + 28.),
        ),
        Align2::LEFT_CENTER,
        suffix,
        10.,
        weak(ui),
    );
    if measured <= metric_width {
        text(
            &p,
            Rect::from_min_max(Pos2::new(split, hero_y), Pos2::new(right, hero_y + 27.)),
            Align2::RIGHT_CENTER,
            &all,
            11.,
            color(ui),
        );
    } else {
        let rest = metrics.split_off(metrics.len().div_ceil(2));
        text(
            &p,
            Rect::from_min_max(Pos2::new(split, hero_y), Pos2::new(right, hero_y + 14.)),
            Align2::RIGHT_CENTER,
            &metrics.join(" · "),
            10.5,
            color(ui),
        );
        text(
            &p,
            Rect::from_min_max(
                Pos2::new(split, hero_y + 14.),
                Pos2::new(right, hero_y + 28.),
            ),
            Align2::RIGHT_CENTER,
            &rest.join(" · "),
            10.5,
            weak(ui),
        );
    }
    ui.interact(
        Rect::from_min_max(Pos2::new(hero_left, hero_y), Pos2::new(right, hero_y + 28.)),
        ui.id().with(("summary", &card.recording_ref)),
        Sense::hover(),
    )
    .on_hover_text(format!(
        "{}\n{}",
        card.title,
        super::layout::metrics(card)
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join(" | ")
    ));
    let y = hero_y + 32.;
    // Evaluate chart interaction first so the inventory and numeric values use
    // the same cursor in this frame, including transient hover.
    let cursor = if !card.series.is_empty() {
        plots(
            ui,
            &p,
            card,
            selected,
            Rect::from_min_size(
                Pos2::new(left, y + if strip { 27. + extra } else { 0. }),
                Vec2::new(right - left, PLOT_H),
            ),
            a,
        )
    } else {
        *selected
    };
    if let Some(inventory) = dynamic {
        let width = ((right - left - 6.) / 3.).max(1.);
        for (i, index) in inventory.at(cursor).into_iter().enumerate() {
            let cell = index.and_then(|index| {
                inventory
                    .items
                    .get(usize::from(index))
                    .map(|name| ShareCell {
                        label: "Item".into(),
                        value: name.clone(),
                        tooltip: Some(name.clone()),
                        icon_key: None,
                        icon_png_hex: inventory.icons.get(&index).cloned().or_else(|| {
                            card.cells
                                .iter()
                                .find(|c| c.value == *name && !c.label.eq_ignore_ascii_case(lead))
                                .and_then(|c| c.icon_png_hex.clone())
                        }),
                    })
            });
            let pos = Pos2::new(
                left + (i % 3) as f32 * (width + 3.),
                y + (i / 3) as f32 * 27.,
            );
            let w = if cell.as_ref().is_some_and(|c| c.icon_png_hex.is_some()) {
                width.min(34.)
            } else {
                width
            };
            paint_cell(
                ui,
                &p,
                Rect::from_min_size(pos + Vec2::new((width - w) / 2., 0.), Vec2::new(w, 25.)),
                cache,
                cell.as_ref(),
                &card.recording_ref,
                i,
            );
        }
    } else if strip {
        let others: Vec<_> = card
            .cells
            .iter()
            .filter(|c| !c.label.eq_ignore_ascii_case(lead))
            .collect();
        let size = ((right - left - 5. * 3.) / 6.).clamp(1., 25.);
        if let Some(count) = positions {
            let mut slots = vec![None; count];
            for cell in others {
                let slot = cell
                    .tooltip
                    .as_deref()
                    .and_then(|t| t.rsplit_once("Slot "))
                    .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                    .and_then(|v| v.checked_sub(1))
                    .filter(|n| *n < count);
                if let Some(index) = slot {
                    slots[index] = Some(cell);
                } else if let Some(index) = slots.iter().position(|v| v.is_none()) {
                    slots[index] = Some(cell);
                }
            }
            let columns = if labeled_slots { 3 } else { 6 };
            let slot_width = if labeled_slots {
                ((right - left - 6.) / 3.).max(1.)
            } else {
                size
            };
            for (i, cell) in slots.into_iter().enumerate() {
                let x = left + (i % columns) as f32 * (slot_width + 3.);
                let top = y + (i / columns) as f32 * 27.;
                let w = if cell.is_some_and(|c| slot_texture(ui, cache, c).is_some()) {
                    size
                } else {
                    slot_width
                };
                paint_cell(
                    ui,
                    &p,
                    Rect::from_min_size(
                        Pos2::new(x + (slot_width - w) / 2., top),
                        Vec2::new(w, size),
                    ),
                    cache,
                    cell,
                    &card.recording_ref,
                    i,
                );
            }
        } else {
            for (i, cell) in others.into_iter().take(6).enumerate() {
                paint_cell(
                    ui,
                    &p,
                    Rect::from_min_size(
                        Pos2::new(left + i as f32 * (size + 3.), y),
                        Vec2::splat(size),
                    ),
                    cache,
                    Some(cell),
                    &card.recording_ref,
                    i,
                );
            }
        }
    }
    if outgoing {
        delivery(
            ui,
            Rect::from_min_size(b.right_bottom() - Vec2::new(15., 15.), Vec2::splat(12.)),
            m.delivered,
            &m.id,
        );
    }

    action
}

fn plots(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    card: &ShareCard,
    selected: &mut u32,
    area: Rect,
    accent: Color32,
) -> u32 {
    let series = &card.series;
    let Some(start) = series
        .iter()
        .filter_map(|s| s.points.first().map(|x| x.0))
        .min()
    else {
        return *selected;
    };
    let start = card
        .inventory
        .as_ref()
        .and_then(|i| i.changes.first())
        .map_or(start, |e| start.min(e.0));
    let end = series
        .iter()
        .filter_map(|s| s.points.last().map(|x| x.0))
        .chain(
            card.inventory
                .as_ref()
                .and_then(|i| i.changes.last())
                .map(|e| e.0),
        )
        .max()
        .unwrap_or(start);
    if end <= start {
        return *selected;
    }
    let width =
        (area.width() - GAP * (series.len().saturating_sub(1) as f32)) / series.len() as f32;
    let mut hover = None;
    let mut rs = Vec::new();
    for (i, _) in series.iter().enumerate() {
        let r = Rect::from_min_size(
            area.min + Vec2::new(i as f32 * (width + GAP), 0.),
            Vec2::new(width, area.height()),
        );
        let resp = ui.interact(
            r,
            ui.id().with(("plot", &card.recording_ref, i)),
            Sense::click_and_drag(),
        );
        if let Some(pos) = resp
            .interact_pointer_pos()
            .filter(|_| resp.hovered() || resp.dragged())
        {
            let time = start
                + (((pos.x - r.left()) / r.width()).clamp(0., 1.) * (end - start) as f32).round()
                    as u32;
            hover = Some(time);
            if resp.clicked() || resp.dragged() {
                *selected = time;
            }
        }
        rs.push((r, resp));
    }
    let time = hover.unwrap_or(*selected);
    for (i, (s, (r, resp))) in series.iter().zip(rs).enumerate() {
        p.rect(
            r,
            4.,
            ui.visuals().extreme_bg_color,
            Stroke::new(
                1.0_f32,
                ui.visuals()
                    .widgets
                    .inactive
                    .bg_stroke
                    .color
                    .gamma_multiply(1.35),
            ),
            StrokeKind::Inside,
        );
        let plot = Rect::from_min_max(r.min + Vec2::new(3., 14.), r.max - Vec2::new(3., 3.));
        let lo = s.points.iter().map(|p| p.1).min().unwrap_or(0) as f64;
        let hi = s.points.iter().map(|p| p.1).max().unwrap_or(0) as f64;
        let x = |t: u32| {
            plot.left()
                + plot.width()
                    * ((t.saturating_sub(start) as f64 / (end - start) as f64) as f32).clamp(0., 1.)
        };
        let y = |v: i32| {
            plot.bottom()
                - plot.height() * (((v as f64 - lo) / (hi - lo).max(1.)) as f32).clamp(0., 1.)
        };
        let pts = s
            .points
            .iter()
            .map(|&(t, v)| Pos2::new(x(t), y(v)))
            .collect::<Vec<_>>();
        let tint = if i == 1 {
            Color32::from_rgb(105, 174, 225)
        } else {
            accent
        };
        if pts.len() > 1 {
            p.add(egui::Shape::line(pts, Stroke::new(1.3_f32, tint)));
        }
        p.line_segment(
            [
                Pos2::new(x(time), plot.top()),
                Pos2::new(x(time), plot.bottom()),
            ],
            Stroke::new(
                0.9_f32,
                ui.visuals().strong_text_color().gamma_multiply(0.7),
            ),
        );
        let sample = nearest(s, time);
        let label = sample
            .map(|(_, v)| format!("{} {}", s.label, number_short(&v.to_string())))
            .unwrap_or_else(|| format!("{} —", s.label));
        let head = Rect::from_min_max(
            r.min + Vec2::new(4., 1.),
            Pos2::new(r.right() - 4., r.top() + 14.),
        );
        text(p, head, Align2::RIGHT_CENTER, &label, 10., tint);
        if i == 0 {
            text(
                p,
                Rect::from_min_max(head.min, Pos2::new(head.left() + 35., head.bottom())),
                Align2::LEFT_CENTER,
                &format_clock(time),
                9.,
                weak(ui),
            );
        }
        if let Some((_, v)) = sample {
            resp.on_hover_text(format!(
                "{} · {} {} {}",
                format_clock(time),
                s.label,
                v,
                s.unit
            ));
        }
    }
    time
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn card_height_never_depends_on_available_window_height() {
        assert!(card_height(true, true) <= 142.);
        assert!(card_height(false, false) < 80.);
    }
    #[test]
    fn text_bubble_metrics_keep_a_gutter_and_never_overflow() {
        for available in [12., 40., 80., 160., 280., 440., 1200.] {
            for outgoing in [false, true] {
                let layout = TextBubbleLayout::new(available, outgoing);
                assert!(layout.maximum <= available);
                assert!(layout.text_width() > 0.);
                let short = layout.width(15., 0.);
                let long = layout.width(2000., 2000.);
                assert!(short <= long && long <= available);
                if available >= 80. {
                    assert!(long <= available * 0.82 + 0.01);
                }
            }
        }
    }

    #[test]
    fn bubble_paint_is_directional_and_readable_in_light_dark_and_custom_themes() {
        let mut custom = egui::Visuals::dark();
        custom.selection.bg_fill = Color32::WHITE;
        custom.selection.stroke.color = Color32::GOLD;
        for visuals in [egui::Visuals::dark(), egui::Visuals::light(), custom] {
            let (incoming, _, left) = bubble_paint(&visuals, false, false);
            let (outgoing, _, right) = bubble_paint(&visuals, true, false);
            assert_ne!(incoming, outgoing);
            assert_eq!((left.sw, left.se), (4, 12));
            assert_eq!((right.sw, right.se), (12, 4));
            assert_eq!(incoming.a(), 255);
            assert_eq!(outgoing.a(), 255);
            assert!(contrast(incoming, visuals.text_color()) >= 4.5);
            assert!(contrast(outgoing, visuals.text_color()) >= 4.5);
            let (_, selected, _) = bubble_paint(&visuals, true, true);
            assert_eq!(selected.color, visuals.selection.stroke.color);
            assert!(selected.width > 1.);
        }
    }

    #[test]
    fn rendered_text_and_reply_are_distinct_left_right_bubbles() {
        let incoming: Message = serde_json::from_value(serde_json::json!({
            "id":"a".repeat(32), "peer":"b", "direction":"Incoming", "created":1,
            "payload":{"Text":"A longer received message with emoji 👍 that wraps at a compact width."},
            "delivered":true
        })).unwrap();
        let outgoing: Message = serde_json::from_value(serde_json::json!({
            "id":"c".repeat(32), "peer":"b", "direction":"Outgoing", "created":2,
            "payload":{"Reply":{"to":incoming.id, "text":"Thanks for the reply 👍"}},
            "delivered":false
        }))
        .unwrap();
        for width in [160., 280., 640.] {
            let ctx = egui::Context::default();
            let mut rows = Vec::new();
            let mut fills = Vec::new();
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 500.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let history = [incoming.clone(), outgoing.clone()];
                        for message in &history {
                            let out = message.direction == Direction::Outgoing;
                            fills.push(bubble_paint(ui.visuals(), out, false).0);
                            let (content, to) = match &message.payload {
                                Payload::Text(t) => (t.as_str(), None),
                                Payload::Reply { to, text } => (text.as_str(), Some(to.as_str())),
                                _ => unreachable!(),
                            };
                            let action = ui
                                .push_id(&message.id, |ui| {
                                    draw_text(ui, message, content, to, &history, false)
                                })
                                .inner;
                            assert!(!action.view && !action.reply && action.jump.is_none());
                            rows.push(action.rect.unwrap());
                        }
                    });
                },
            );
            for (i, fill) in fills.iter().enumerate() {
                let rect = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Rect(r) if r.fill == *fill => Some(r.rect),
                        _ => None,
                    })
                    .expect("visible opaque directional bubble");
                assert!(rows[i].contains_rect(rect));
                assert!(rect.width() <= rows[i].width() * 0.82 + 0.1);
                if i == 0 {
                    assert!((rect.left() - rows[i].left()).abs() < 0.1);
                } else {
                    assert!((rect.right() - rows[i].right()).abs() < 0.1);
                }
            }
            assert!(output.shapes.iter().any(
                |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().starts_with("Reply"))
            ));
        }
    }

    #[test]
    fn quote_shortens_and_emojis_are_fixed() {
        assert_eq!(compact("a".repeat(34).as_str(), 30).chars().count(), 31);
        for &s in buddy_net::chat::MAX_EMOJI {
            assert!(s.chars().next().and_then(emoji).is_some());
        }
    }
}

#[cfg(test)]
#[test]
fn card_render_has_exact_height_at_narrow_and_wide_sizes() {
    let card = ShareCard {
        inventory: None,
        plugin_id: "dota2".into(),
        format: "dota-match-v1".into(),
        title: "Sniper · Win".into(),
        stats: vec![
            ("K/D/A".into(), "9/2/5".into()),
            ("GPM".into(), "602".into()),
            ("Time".into(), "28:00".into()),
        ],
        recording_ref: "test-card".into(),
        size_bytes: 2048,
        blake3: "0".repeat(64),
        cells: [
            ("Hero", "Sniper"),
            ("Item", "Wind Waker"),
            ("Item", "Glimmer Cape"),
            ("Item", "Sphere"),
            ("Item", "Travel Boots"),
            ("Item", "Arcane Blink"),
        ]
        .map(|(label, value)| ShareCell {
            label: label.into(),
            value: value.into(),
            tooltip: None,
            icon_key: None,
            icon_png_hex: None,
        })
        .to_vec(),
        accent: Some([239, 197, 105]),
        series: vec![
            buddy_net::chat::ShareSeries {
                label: "GPM".into(),
                unit: "gold/min".into(),
                points: vec![(0, 100), (30000, 200)],
            },
            buddy_net::chat::ShareSeries {
                label: "XPM".into(),
                unit: "xp/min".into(),
                points: vec![(0, 200), (30000, 400)],
            },
        ],
    };
    let msg:Message=serde_json::from_value(serde_json::json!({"id":"a".repeat(32),"peer":"b","direction":"Incoming","created":1,"payload":{"Share":card.clone()},"delivered":true})).unwrap();
    for size in [[280., 240.], [1000., 850.]] {
        let ctx = egui::Context::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(size[0], size[1]))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let mut at = 30000;
                        let mut icons = BTreeMap::new();
                        let before = ui.cursor().min.y;
                        let action =
                            draw_card(ui, &msg, &card, &[], &mut icons, &mut at, false, None,false,false);
                        let allocated = action.rect.unwrap();
                        assert!(
                            (allocated.height() - (card_height(true, true) + 27. + 2.)).abs() < 0.1
                        );
                        assert!(
                            ui.cursor().min.y - before < 177.,
                            "card unexpectedly expanded with viewport"
                        );
                    });
                });
            },
        );
        if size[0] > 300. {
            for cell in &card.cells {
                assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == cell.value)), "missing {}", cell.value);
            }
        }
    }
}

#[test]
fn inventory_card_only_draws_items_at_selected_chart_time() {
    let card = ShareCard {
        inventory: Some(buddy_net::chat::InventoryTimeline {
            items: vec!["Boots".into(), "Blink".into()],
            icons: BTreeMap::new(),
            changes: vec![(0, 0, Some(0)), (1000, 0, None), (1000, 1, Some(1))],
        }),
        plugin_id: "dota2".into(),
        format: "dota-match-v1".into(),
        title: "Sniper".into(),
        stats: vec![],
        cells: vec![],
        accent: None,
        series: vec![buddy_net::chat::ShareSeries {
            label: "GPM".into(),
            unit: "gold/min".into(),
            points: vec![(0, 100), (2000, 200)],
        }],
        recording_ref: "inventory-test".into(),
        size_bytes: 2048,
        blake3: "0".repeat(64),
    };
    let msg:Message=serde_json::from_value(serde_json::json!({"id":"a".repeat(32),"peer":"b","direction":"Incoming","created":1,"payload":{"Share":card.clone()},"delivered":true})).unwrap();
    for (time, shown, hidden) in [(999, "Boots", "Blink"), (1000, "Blink", "Boots")] {
        let ctx = egui::Context::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700., 500.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut selected = time;
                    let mut cache = BTreeMap::new();
                    let action = draw_card(
                        ui,
                        &msg,
                        &card,
                        &[],
                        &mut cache,
                        &mut selected,
                        false,None,false,
                        false,
                    );
                    assert!(
                        (action.rect.unwrap().height() - (card_height(true, true) + 29.)).abs()
                            < 0.1
                    );
                });
            },
        );
        let has = |value| {
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==value))
        };
        assert!(has(shown));
        assert!(!has(hidden));
    }
}

// Only resolved local plans supply the directory and hashed catalog key.
fn local_icon(dir: &std::path::Path, key: &str) -> Option<egui::ColorImage> {
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let path = dir.join(format!("{key}.png"));
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 64 * 1024 {
        return None;
    }
    super::decode_png(&std::fs::read(path).ok()?, 96)
}

fn local_texture(
    ui: &egui::Ui,
    cache: &mut BTreeMap<String, TextureHandle>,
    dir: &std::path::Path,
    key: &str,
) -> Option<egui::TextureId> {
    let id = format!("{}:{key}", dir.display());
    if let Some(texture) = cache.get(&id) {
        return Some(texture.id());
    }
    let img = local_icon(dir, key)?;
    let texture = ui
        .ctx()
        .load_texture(&id, img, egui::TextureOptions::LINEAR);
    let tex = texture.id();
    if cache.len() >= 128 {
        cache.clear();
    }
    cache.insert(id, texture);
    Some(tex)
}

#[test]
fn local_build_art_has_separate_limits_from_chat_thumbnails() {
    let dir = tempfile::tempdir().unwrap();
    let key = "a".repeat(64);
    let path = dir.path().join(format!("{key}.png"));
    image::RgbaImage::new(96, 96).save(&path).unwrap();
    assert_eq!(local_icon(dir.path(), &key).unwrap().size, [96, 96]);
    assert!(super::decode_png(&std::fs::read(&path).unwrap(), 32).is_none());
    image::RgbaImage::new(97, 97).save(&path).unwrap();
    assert!(local_icon(dir.path(), &key).is_none());
}

pub(super) fn tile(
    ui: &egui::Ui,
    r: Rect,
    cell: &ShareCell,
    cache: &mut BTreeMap<String, TextureHandle>,
    accent: Color32,
    art_dir: Option<&std::path::Path>,
) {
    let p = ui.painter();
    let (label, stack) = cell
        .value
        .rsplit_once(" ×")
        .map_or((cell.value.as_str(), None), |(s, n)| {
            (s, n.parse::<u64>().ok())
        });
    p.rect_filled(r, 6., Color32::from_rgb(24, 22, 32));
    let texture = art_dir
        .and_then(|dir| local_texture(ui, cache, dir, cell.icon_key.as_deref()?))
        .or_else(|| slot_texture(ui, cache, cell));
    if let Some(id) = texture {
        let source = cache
            .values()
            .find(|texture| texture.id() == id)
            .map(|texture| texture.size_vec2())
            .unwrap_or(r.size());
        egui::Image::from_texture((id, source))
            .corner_radius(6)
            .paint_at(ui, fit_art(r, source));
    } else {
        let initials: String = label
            .split_whitespace()
            .filter_map(|s| s.chars().next())
            .take(2)
            .collect();
        text(p, r, Align2::CENTER_CENTER, &initials, 14., accent);
    }
    p.rect_stroke(
        r,
        6.,
        Stroke::new(1.0_f32, accent.gamma_multiply(0.75)),
        StrokeKind::Inside,
    );
    if let Some(n) = stack {
        let badge = Rect::from_min_size(r.max - egui::vec2(18., 12.), egui::vec2(20., 14.));
        p.rect_filled(badge, 3., Color32::BLACK);
        text(
            p,
            badge,
            Align2::CENTER_CENTER,
            &format!("×{n}"),
            11.,
            Color32::WHITE,
        );
    }
}

const TILE_GAP: f32 = 6.;

fn build_strip(width: f32, available: usize, total: usize) -> (f32, usize, bool) {
    // Fit as many legible tiles as possible. Reserve the last one only for overflow.
    let capacity = (((width + TILE_GAP) / (30. + TILE_GAP)).floor() as usize).max(1);
    let more = total > available.min(capacity);
    let shown = available.min(capacity - usize::from(more));
    let slots = (shown + usize::from(more)).max(1);
    let size = ((width + TILE_GAP) / slots as f32 - TILE_GAP).min(44.);
    (size, shown, more)
}

#[test]
fn build_strip_only_uses_ellipsis_for_hidden_goals() {
    assert_eq!(build_strip(398., 3, 3), (44., 3, false));
    assert_eq!(build_strip(282., 8, 8), (30., 8, false));
    assert_eq!(build_strip(282., 9, 9), (30., 7, true));
    assert_eq!(build_strip(398., 7, 10), (44., 7, true));
    assert_eq!(build_strip(398., 0, 0), (44., 0, false));
}

pub(super) fn build_card(
    ui: &mut egui::Ui,
    m: &Message,
    card: &ShareCard,
    installed: &[Installed],
    cache: &mut BTreeMap<String, TextureHandle>,
    details: Option<&super::build_view::Details>,
    downloading: bool,
    highlight: bool,
) -> MessageAction {
    let width = (ui.available_width() - 10.).clamp(55., 420.);
    let available = details.map_or(card.cells.len(), |d| {
        d.groups.iter().map(|(_, cells)| cells.len()).sum()
    });
    let layout = super::layout::Layout::from_card(card);
    let total = if details.is_some() {
        available
    } else {
        layout.total(card).max(available)
    };
    let (side, shown, more) = build_strip(width - 22., available, total);
    let (row, b) = row(ui, width, side + 105., m.direction == Direction::Outgoing);
    let mut action = MessageAction {
        rect: Some(row),
        ..Default::default()
    };
    if !ui.is_rect_visible(row) {
        return action;
    }
    let enabled = can_view(installed, m.direction, card, downloading);
    let response = ui.interact(b, ui.id().with("build"), Sense::click());
    action.view = enabled && response.clicked();
    let p = ui.painter().with_clip_rect(row);
    let a = accent(card, ui);
    let bg = ui
        .visuals()
        .widgets
        .noninteractive
        .bg_fill
        .lerp_to_gamma(a, 0.075);
    let focused = highlight || response.hovered();
    p.rect(
        b,
        10.,
        bg,
        if focused {
            Stroke::new(2.0_f32, a)
        } else {
            stroke(ui)
        },
        StrokeKind::Inside,
    );
    let inner = b.shrink(11.);
    let pos = inner.min;
    let plugin = installed.iter().find(|x| x.manifest.id == card.plugin_id);
    let game = plugin
        .map(|x| x.manifest.name.as_str())
        .unwrap_or_else(|| game_name(&card.plugin_id));
    let logo = crate::game_icon(ui.ctx(), &card.plugin_id, plugin);
    image(&p, Rect::from_min_size(pos, Vec2::splat(21.)), logo.id());
    let line =
        |x, y, h| Rect::from_min_size(pos + egui::vec2(x, y), egui::vec2(inner.width() - x, h));
    text(
        &p,
        line(27., 0., 21.),
        Align2::LEFT_CENTER,
        &format!("{game}  ·  Build"),
        14.,
        a,
    );
    let title = line(0., 23., 26.);
    p.with_clip_rect(title).text(
        title.left_center(),
        Align2::LEFT_CENTER,
        &card.title,
        egui::TextStyle::Heading.resolve(ui.style()),
        Color32::from_rgb(255, 235, 207),
    );
    let summary = details
        .map(|d| d.summary.clone())
        .unwrap_or_else(|| layout.summary(card));
    text(
        &p,
        line(0., 49., 18.),
        Align2::LEFT_CENTER,
        &summary,
        13.,
        Color32::from_rgb(204, 193, 189),
    );
    p.hline(inner.x_range(), pos.y + 73., stroke(ui));
    let cells: Vec<_> = if let Some(d) = details {
        let rest = d
            .groups
            .iter()
            .skip(1)
            .flat_map(|(_, v)| v)
            .take(shown)
            .collect::<Vec<_>>();
        let mut first = d
            .groups
            .first()
            .into_iter()
            .flat_map(|(_, v)| v)
            .take(shown - rest.len().min(shown / 2))
            .collect::<Vec<_>>();
        first.extend(rest.into_iter().take(shown - first.len()));
        first
    } else {
        card.cells.iter().take(shown).collect()
    };
    let mut hint = if enabled {
        ""
    } else if downloading {
        "Loading…"
    } else {
        "Shared by you"
    }
    .to_owned();
    for i in 0..(cells.len() + usize::from(more)) {
        let offset = i as f32 * (side + TILE_GAP);
        let r = Rect::from_min_size(pos + egui::vec2(offset, 82.), Vec2::splat(side));
        if let Some(cell) = cells.get(i) {
            tile(ui, r, cell, cache, a, details.map(|d| d.art_dir.as_path()));
            if ui.rect_contains_pointer(r) {
                hint = cell.value.clone();
            }
        } else {
            p.rect(
                r,
                6.,
                Color32::from_black_alpha(65),
                stroke(ui),
                StrokeKind::Inside,
            );
            for j in -1..=1 {
                p.circle_filled(
                    r.center() + egui::vec2(j as f32 * side * 0.18, 0.),
                    side * 0.05,
                    a,
                );
            }
        }
    }
    if enabled {
        response
            .clone()
            .on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    if !hint.is_empty() {
        egui::Tooltip::for_enabled(&response)
            .at_pointer()
            .show(|ui| {
                ui.label(hint);
            });
    }
    action
}

#[test]
fn hero_and_inventory_art_fit_without_stretch_or_overflow() {
    for slot in [Vec2::new(44., 27.), Vec2::splat(25.), Vec2::new(7., 9.)] {
        for source in [Vec2::new(32., 18.), Vec2::new(18., 32.), Vec2::splat(32.)] {
            let r = Rect::from_min_size(Pos2::ZERO, slot);
            let fit = fit_art(r, source);
            assert!(r.contains_rect(fit));
            assert!((fit.width() / fit.height() - source.x / source.y).abs() < 0.0001);
        }
    }
}
