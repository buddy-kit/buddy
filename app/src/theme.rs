use eframe::egui::{self, Color32, FontFamily, FontId, TextStyle};
use std::{io::Read, path::Path};

pub(crate) fn asset(path: &Path, limit: u64) -> Option<Vec<u8>> {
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
    footer: Option<Footer>,
    pub social: SocialStyle,
}
#[derive(Default, Clone, Copy)]
pub struct SocialStyle {
    pub background: Option<Color32>,
    pub header: Option<Color32>,
    pub edge: Option<Color32>,
    pub highlight: Option<Color32>,
    pub tab: Option<Color32>,
    pub focus: Option<Color32>,
    pub footer: Option<Color32>,
    pub dense: Option<bool>,
    pub avatar_radius: Option<u8>,
}

fn color(value: &str) -> Option<Color32> {
    let hex = value.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some(Color32::from_rgb(r, g, b))
}

fn social(css: &str) -> SocialStyle {
    let mut style = SocialStyle::default();
    let Some((_, body)) = css.split_once('{') else {
        return style;
    };
    for declaration in body.trim().trim_end_matches('}').split(';') {
        let Some((key, value)) = declaration.split_once(':') else {
            continue;
        };
        match key.trim() {
            "--buddy-social-density" => {
                style.dense = match value.trim() {
                    "compact" => Some(true),
                    "regular" => Some(false),
                    _ => None,
                }
            }
            "--buddy-social-background" => style.background = color(value),
            "--buddy-social-header" => style.header = color(value),
            "--buddy-social-edge" => style.edge = color(value),
            "--buddy-social-highlight" => style.highlight = color(value),
            "--buddy-social-tab" => style.tab = color(value),
            "--buddy-social-focus" => style.focus = color(value),
            "--buddy-social-footer" => style.footer = color(value),
            "--buddy-social-avatar-radius" => {
                style.avatar_radius = value
                    .trim()
                    .strip_suffix("px")
                    .and_then(|v| v.parse().ok())
                    .filter(|v| *v <= 19)
            }
            _ => {}
        }
    }
    style
}

#[derive(Clone, Copy)]
struct Footer {
    fill: Color32,
    size: f32,
}

// Older themes keep the platform footer. Separate parsing prevents bad
// optional declarations from invalidating the picker palette.
fn footer(css: &str) -> Option<Footer> {
    let (_, body) = css.split_once('{')?;
    let mut fill = None;
    let mut size = 13.;
    for decl in body.trim().strip_suffix('}')?.split(';') {
        let Some((key, value)) = decl.split_once(':') else {
            continue;
        };
        match key.trim() {
            "--buddy-footer-background" => {
                fill = Some(color(value)?);
            }
            "--buddy-footer-font-size" => {
                size = value.trim().strip_suffix("px")?.parse().ok()?;
                if !(11.0..=16.0).contains(&size) {
                    return None;
                }
            }
            _ => {}
        }
    }
    Some(Footer { fill: fill?, size })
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
        values[i] = Some(color(value)?);
    }
    values
        .into_iter()
        .collect::<Option<Vec<_>>>()?
        .try_into()
        .ok()
}
impl Theme {
    pub fn dense(&self) -> bool {
        self.social.dense.unwrap_or(self.palette.is_none())
    }
    pub fn load(ctx: &egui::Context, dir: &Path) -> Self {
        let css = asset(&dir.join("buddy-theme.css"), 8192);
        let css = css
            .as_deref()
            .and_then(|b| std::str::from_utf8(b).ok())
            .unwrap_or_default();
        let palette = parse(css);
        let footer = palette.and_then(|_| footer(css));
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
        Self {
            palette,
            heading,
            footer,
            social: social(css),
        }
    }
    pub fn footer_frame(&self, style: &egui::Style, embedded: bool) -> egui::Frame {
        let base = egui::Frame::side_top_panel(style);
        match self.footer {
            Some(f) => base
                .fill(f.fill)
                .inner_margin(egui::Margin::symmetric(8, 1)),
            None if embedded => base,
            None => self.frame(base, false),
        }
    }

    pub fn apply_footer(&self, ui: &mut egui::Ui, embedded: bool) {
        let Some(footer) = self.footer else {
            if !embedded {
                self.apply(ui);
            }
            return;
        };
        self.apply(ui);
        let style = ui.style_mut();
        for key in [TextStyle::Body, TextStyle::Button, TextStyle::Small] {
            style
                .text_styles
                .insert(key, FontId::proportional(footer.size));
        }
        style.spacing.interact_size.y = 18.;
        style.spacing.button_padding = egui::vec2(5., 1.);
        style.spacing.icon_width = 14.;
        style.visuals.widgets.noninteractive.bg_fill = footer.fill;
    }

    pub fn status_frame(&self, style: &egui::Style, embedded: bool, expanded: bool) -> egui::Frame {
        let mut frame = self.footer_frame(style, embedded);
        frame.inner_margin = egui::Margin {
            left: 15,
            right: 22,
            top: 0,
            bottom: 0,
        };
        if expanded {
            frame.fill = self.social.footer.unwrap_or(frame.fill);
        }
        frame
    }
    pub fn status_style(&self, ui: &mut egui::Ui, embedded: bool, height: f32) {
        self.apply_footer(ui, embedded);
        let style = ui.style_mut();
        let size = if height > 36. {
            18.
        } else {
            self.footer
                .map_or(if self.dense() { 13. } else { 16. }, |f| f.size)
        };
        for key in [TextStyle::Button, TextStyle::Body] {
            style.text_styles.insert(key, FontId::proportional(size));
        }
        style.spacing.interact_size.y = height;
        style.spacing.item_spacing.x = if height == crate::social_ui::drawer::DESKTOP_FOOTER {
            9.
        } else {
            14.
        };
        style.spacing.button_padding = egui::vec2(0., 0.);
    }
    /// Apply the plugin palette and typography inside Social.
    pub fn social_frame(&self, style: &egui::Style) -> egui::Frame {
        let frame = egui::Frame::popup(style).inner_margin(egui::Margin::same(6));
        if let Some(p) = self.palette {
            frame
                .fill(self.social.background.unwrap_or(p[1]))
                .stroke(egui::Stroke::new(1.0_f32, self.social.edge.unwrap_or(p[2])))
        } else {
            frame
        }
    }
    pub fn apply_switcher(&self, ui: &mut egui::Ui) {
        self.apply(ui);
        let style = ui.style_mut();
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(17.));
        style.spacing.interact_size.y = 32.;
    }

    pub fn apply_social(&self, ui: &mut egui::Ui) {
        self.apply(ui);
        let style = ui.style_mut();
        if self.palette.is_none() && style.visuals.dark_mode {
            style.visuals.override_text_color = Some(Color32::from_rgb(227, 230, 235));
            style.visuals.weak_text_color = Some(Color32::from_rgb(177, 181, 190));
            style.visuals.selection.bg_fill = Color32::from_rgb(26, 54, 75);
            style.visuals.hyperlink_color = Color32::from_rgb(131, 200, 255);
        }
        if let Some(focus) = self.social.focus {
            style.visuals.selection.bg_fill = focus;
        }
        for (key, size) in [
            (TextStyle::Heading, 24.),
            (TextStyle::Button, 18.),
            (TextStyle::Body, 16.),
            (TextStyle::Small, 14.),
        ] {
            let family = style
                .text_styles
                .get(&key)
                .map(|f| f.family.clone())
                .unwrap_or(FontFamily::Proportional);
            style.text_styles.insert(key, FontId::new(size, family));
        }
        style.spacing.interact_size.y = 32.;
        style.spacing.button_padding = egui::vec2(8., 4.);
        style.spacing.item_spacing = egui::vec2(6., 5.);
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

#[test]
fn footer_is_opt_in_and_keeps_body_type_and_compact_controls() {
    assert!(footer(":root{}").is_none());
    let css = ":root{--buddy-footer-background:#211d21;--buddy-footer-font-size:13px;}";
    for bad in ["20px", "-1px", "NaNpx", "1em"] {
        assert!(footer(&css.replace("13px", bad)).is_none());
    }
    assert!(footer(&css.replace("#211d21", "url(remote)")).is_none());
    let theme = Theme {
        palette: Some([Color32::GOLD; 7]),
        footer: footer(css),
        heading: None,
        social: Default::default(),
    };
    let ctx = egui::Context::default();
    let _ = ctx.run(Default::default(), |ctx| {
        for embedded in [false, true] {
            let frame = theme.footer_frame(&ctx.style(), embedded);
            assert_eq!(frame.fill, Color32::from_rgb(33, 29, 33));
            egui::TopBottomPanel::bottom(egui::Id::new(embedded))
                .frame(frame)
                .show(ctx, |ui| {
                    theme.apply_footer(ui, embedded);
                    assert_eq!(
                        ui.style().text_styles[&TextStyle::Button],
                        FontId::proportional(13.)
                    );
                    assert_eq!(
                        ui.style().text_styles[&TextStyle::Body],
                        FontId::proportional(13.)
                    );
                    assert!(ui.button("Ravenswatch").rect.height() <= 20.);
                });
        }
    });
}

#[test]
fn social_layout_is_constant_across_themes() {
    let theme = Theme {
        palette: Some([Color32::GOLD; 7]),
        heading: None,
        social: Default::default(),
        footer: None,
    };
    let ctx = egui::Context::default();
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            theme.apply_social(ui);
            let themed = (
                ui.spacing().interact_size.y,
                ui.spacing().button_padding,
                ui.spacing().item_spacing,
            );
            assert_eq!(theme.social_frame(ui.style()).fill, Color32::GOLD);
            Theme::default().apply_social(ui);
            assert_eq!(
                themed,
                (
                    ui.spacing().interact_size.y,
                    ui.spacing().button_padding,
                    ui.spacing().item_spacing
                )
            );
        });
    });
}

#[test]
fn social_tokens_are_optional_and_bounded() {
    let css = ":root{--buddy-social-tab:#513c2e;--buddy-social-header:url(remote);--buddy-social-avatar-radius:10px;}";
    let t = social(css);
    assert_eq!(t.tab, Some(Color32::from_rgb(81, 60, 46)));
    assert_eq!(t.header, None);
    assert_eq!(t.avatar_radius, Some(10));
    assert_eq!(social(&css.replace("10px", "20px")).avatar_radius, None);
}

#[test]
fn desktop_density_follows_theme_override() {
    let mut theme = Theme::default();
    assert!(theme.dense());
    theme.social = social(":root{--buddy-social-density:regular;}");
    assert!(!theme.dense());
    theme.palette = Some([Color32::GOLD; 7]);
    theme.social = social(":root{--buddy-social-density:compact;}");
    assert!(theme.dense());
    theme.social = social(":root{--buddy-social-density:invalid;}");
    assert!(!theme.dense());
}
