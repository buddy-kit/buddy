use eframe::egui::{self, Color32, FontFamily, FontId, TextStyle};
use std::{io::Read, path::Path};

fn asset(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

#[derive(Default)]
pub struct Theme {
    palette: Option<[Color32; 7]>,
    heading: Option<FontFamily>,
}
fn parse(css: &str) -> Option<[Color32; 7]> {
    let body = css
        .trim()
        .strip_prefix(":root")?
        .trim()
        .strip_prefix('{')?
        .strip_suffix('}')?;
    let mut values = [None; 7];
    for decl in body.split(';').filter(|v| !v.trim().is_empty()) {
        let (key, value) = decl.split_once(':')?;
        let Some(i) = [
            "background",
            "panel",
            "border",
            "text",
            "muted",
            "accent",
            "hover",
        ]
        .iter()
        .position(|k| Some(*k) == key.trim().strip_prefix("--buddy-")) else {
            continue;
        };
        let hex = value.trim().strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
        values[i] = Some(Color32::from_rgb(r, g, b));
    }
    values
        .into_iter()
        .collect::<Option<Vec<_>>>()?
        .try_into()
        .ok()
}
impl Theme {
    pub fn load(ctx: &egui::Context, dir: &Path) -> Self {
        let palette = asset(&dir.join("buddy-theme.css"), 8192)
            .and_then(|b| parse(std::str::from_utf8(&b).ok()?));
        let mut fonts = egui::FontDefinitions::default();
        let mut heading = None;
        if palette.is_some()
            && let Some(data) = asset(&dir.join("buddy-heading.ttf"), 1024 * 1024)
            && ab_glyph::FontRef::try_from_slice(&data).is_ok()
        {
            let name = "BuddyHeading";
            let family = FontFamily::Name(name.into());
            fonts
                .font_data
                .insert(name.into(), egui::FontData::from_owned(data).into());
            let mut list = fonts.families[&FontFamily::Proportional].clone();
            list.insert(0, name.into());
            fonts.families.insert(family.clone(), list);
            heading = Some(family);
        }
        ctx.set_fonts(fonts);
        Self { palette, heading }
    }
    pub fn frame(&self, base: egui::Frame, center: bool) -> egui::Frame {
        match self.palette {
            Some(p) => {
                base.fill(p[usize::from(!center)])
                    .inner_margin(if center { 20 } else { 10 })
            }
            None => base,
        }
    }
    pub fn apply(&self, ui: &mut egui::Ui) {
        let Some([bg, panel, border, text, muted, gold, hover]) = self.palette else {
            return;
        };
        let family = self
            .heading
            .clone()
            .filter(|f| ui.ctx().fonts(|fonts| fonts.families().contains(f)))
            .unwrap_or(FontFamily::Proportional);
        let style = ui.style_mut();
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::new(23., family.clone()));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::new(18., family));
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(15.));
        style.spacing.button_padding = egui::vec2(12., 6.);
        style.spacing.interact_size.y = 34.;
        let v = &mut style.visuals;
        v.override_text_color = Some(text);
        v.weak_text_color = Some(muted);
        v.hyperlink_color = gold;
        v.selection.bg_fill = hover;
        v.selection.stroke.color = gold;
        v.window_fill = panel;
        v.panel_fill = bg;
        v.extreme_bg_color = bg;
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = panel;
        w.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, border);
        w.inactive.weak_bg_fill = bg;
        w.inactive.bg_fill = bg;
        w.inactive.bg_stroke = egui::Stroke::new(1.0_f32, border);
        w.inactive.fg_stroke.color = gold;
        for state in [&mut w.hovered, &mut w.active, &mut w.open] {
            state.bg_stroke = egui::Stroke::new(2.0_f32, gold);
            state.fg_stroke.color = gold;
            state.bg_fill = hover;
            state.weak_bg_fill = hover;
        }
    }
}
#[test]
fn palette_is_atomic() {
    let css = ":root {--buddy-background:#000000;--buddy-panel:#111111;--buddy-border:#222222;--buddy-text:#ffffff;--buddy-muted:#aaaaaa;--buddy-accent:#ffaa00;--buddy-hover:#996633;}";
    assert_eq!(parse(css).unwrap()[5], Color32::from_rgb(255, 170, 0));
    assert!(parse(&css.replace("#ffaa00", "url(example)")).is_none());
    assert!(parse(":root {}").is_none());
}
