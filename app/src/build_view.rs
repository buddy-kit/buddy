//! Verified game plans. Import stores a private copy and never changes the active build.
use super::*;
use buddy_plugin_api::build::Build;
use egui::{Key, RichText};
use std::io::Write;

fn save(plan: &Build) -> anyhow::Result<PathBuf> {
    let dir = directories::UserDirs::new()
        .and_then(|d| d.download_dir().map(Path::to_owned))
        .ok_or_else(|| anyhow::anyhow!("Downloads folder unavailable"))?;
    let mut f = tempfile::NamedTempFile::new_in(&dir)?;
    f.write_all(&serde_json::to_vec(plan)?)?;
    f.flush()?;
    let path = dir.join(format!(
        "{}-{}.buddybuild",
        plan.plugin,
        chat::new_message_id()?
    ));
    f.persist_noclobber(&path)?;
    Ok(path)
}

pub(super) fn save_draft(path: &Path, id: &str) -> String {
    match Build::read(path, id).and_then(|b| save(&b).map_err(|e| e.to_string())) {
        Ok(_) => "Saved to Downloads".into(),
        Err(e) => e,
    }
}
#[derive(Clone, Default)]
pub(super) struct Details {
    pub groups: Vec<(String, Vec<ShareCell>)>,
    pub summary: String,
    pub art_dir: PathBuf,
}
fn words(id: &str) -> String {
    let mut label = String::new();
    let mut lower = false;
    for c in id.chars().take(128) {
        if lower && c.is_uppercase() {
            label.push(' ');
        }
        lower = c.is_lowercase();
        label.push(if c == '_' { ' ' } else { c });
    }
    label
}
impl Details {
    fn new(root: &Path, plan: &Build, card: &ShareCard) -> Self {
        let path = root.join("build-art").join(format!("{}.json", plan.plugin));
        let local: BTreeMap<String, (String, String)> = path
            .symlink_metadata()
            .ok()
            .filter(|m| m.is_file() && m.len() <= 4 * 1024 * 1024)
            .and_then(|_| std::fs::read(path).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut out = Self {
            art_dir: root.join("build-art").join(&plan.plugin),
            ..Default::default()
        };
        let mut stats = vec![];
        if let Some(aspect) = plan.build["aspect"].as_str() {
            let name = card
                .stats
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("aspect"))
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| words(aspect));
            stats.push(format!("Aspect of {name}"));
        }
        let hero = plan.build["hero"].as_str().unwrap_or_default();
        let mut fields: Vec<_> = plan.build.as_object().unwrap().iter().collect();
        fields.sort_by_key(|(k, _)| match k.as_str() {
            "talents" | "boons" => 0,
            "items" | "hammers" => 1,
            _ => 2,
        });
        for (k, v) in fields {
            if k == "name" && v == &plan.name
                || k == "aspect" && v.is_string()
                || k == "hero" && !hero.is_empty() && plan.name.starts_with(hero)
            {
                continue;
            }
            let values = v
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(v));
            if values.is_empty() {
                continue;
            }
            let label = match k.as_str() {
                "items" if plan.plugin == "ravenswatch" => "Magical objects".into(),
                _ => words(k),
            };
            let mut title = label.clone();
            if let Some(s) = title.get_mut(0..1) {
                s.make_ascii_uppercase();
            }
            if v.is_array() {
                let lower = title.to_lowercase();
                stats.push(format!(
                    "{} {}",
                    values.len(),
                    if values.len() == 1 {
                        lower.trim_end_matches('s')
                    } else {
                        &lower
                    }
                ));
            }
            let entries = values
                .iter()
                .map(|value| {
                    let raw = value
                        .as_str()
                        .or_else(|| value["id"].as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| value.to_string());
                    use sha2::{Digest, Sha256};
                    let lookup = local
                        .get_key_value(&format!("{hero}/{raw}"))
                        .or_else(|| local.get_key_value(&raw));
                    let icon_key =
                        lookup.map(|(key, _)| format!("{:x}", Sha256::digest(key.as_bytes())));
                    let lookup = lookup.map(|(_, entry)| entry);
                    let name = lookup.map(|x| x.0.clone()).unwrap_or_else(|| words(&raw));
                    let thumb = card
                        .cells
                        .iter()
                        .find(|c| c.value.split(" ×").next() == Some(&name));
                    let mut display = name;
                    if let Some(n) = value["count"].as_u64().filter(|n| *n > 1) {
                        display.push_str(&format!(" ×{n}"));
                    }
                    ShareCell {
                        label: title.clone(),
                        value: display,
                        tooltip: None,
                        icon_key,
                        icon_png_hex: lookup
                            .filter(|x| !x.1.is_empty())
                            .map(|x| x.1.clone())
                            .or_else(|| thumb.and_then(|c| c.icon_png_hex.clone())),
                    }
                })
                .collect();
            out.groups.push((title, entries));
        }
        out.summary = stats.join("  ·  ");
        out
    }
}
#[derive(Clone)]
pub(super) struct Preview {
    plan: std::sync::Arc<Build>,
    pub details: Details,
    pub status: String,
    first: bool,
    cancel: bool,
}
impl Preview {
    pub(super) fn load(root: &Path, card: &ShareCard, path: &Path) -> Result<Self, String> {
        let plan = Build::read(path, &card.plugin_id)?;
        if plan.name != card.title {
            return Err("Build title mismatch".into());
        }
        let goals: usize = plan
            .build
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_array().map_or(1, |a| a.len().max(1)))
            .sum();
        if goals > 256 {
            return Err("Too many build goals to display".into());
        }
        let details = Details::new(root, &plan, card);
        Ok(Self {
            plan: plan.into(),
            details,
            status: String::new(),
            first: true,
            cancel: false,
        })
    }
    fn import(&self, root: &Path) -> anyhow::Result<()> {
        use sha2::{Digest, Sha256};
        anyhow::ensure!(self.plan.build_version == 1, "Unsupported build version");
        let body = serde_json::to_vec(self.plan.as_ref())?;
        Build::parse(&body, &self.plan.plugin).map_err(anyhow::Error::msg)?;
        let dir = root.join("builds").join(&self.plan.plugin);
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{:x}.buddybuild", Sha256::digest(&body)));
        if file.try_exists()? {
            anyhow::ensure!(
                std::fs::read(file)? == body,
                "Build already exists with different content"
            );
            return Ok(());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        tmp.write_all(&body)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(file)?;
        Ok(())
    }
    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        theme: &Theme,
        root: &Path,
        prompts: (Option<crate::pad::Device>, Option<egui::TextureId>),
        installed: &[Installed],
        cache: &mut BTreeMap<String, egui::TextureHandle>,
    ) -> bool {
        use crate::social_ui::icons::Action;
        let key = |k| !self.first && ctx.input(|i| i.key_pressed(k));
        if key(Key::Escape) {
            self.status.clear();
            return true;
        }
        if key(Key::ArrowLeft) {
            self.cancel = false
        }
        if key(Key::ArrowRight) {
            self.cancel = true
        }
        let dy = key(Key::ArrowDown) as i32 - key(Key::ArrowUp) as i32;
        let mut chosen = key(Key::Enter).then_some(self.cancel);
        let id = &self.plan.plugin;
        let plugin = installed.iter().find(|p| p.manifest.id == *id);
        let game = plugin
            .map(|p| p.manifest.name.as_str())
            .unwrap_or_else(|| cards::game_name(id));
        let logo = crate::game_icon(ctx, id, plugin);
        let area = ctx.content_rect().size();
        let response = egui::Modal::new(egui::Id::new("buddy-build-preview"))
            .frame(theme.social_frame(&ctx.style()).inner_margin(15))
            .show(ctx, |ui| {
                theme.apply_social(ui);
                let accent = ui.visuals().hyperlink_color;
                ui.set_width((area.x - 60.).clamp(195., 458.));
                ui.horizontal(|ui| {
                    ui.image((logo.id(), egui::Vec2::splat(25.)));
                    ui.heading(RichText::new(format!("{game}  ·  Build")).color(accent));
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt(("build", &self.plan.name))
                    .max_height((area.y - 190.).clamp(64., 495.))
                    .show(ui, |ui| {
                        if dy != 0 {
                            ui.scroll_with_delta(egui::vec2(0., -90. * dy as f32));
                        }
                        ui.add(egui::Label::new(RichText::new(&self.plan.name).heading()).wrap());
                        if !self.details.summary.is_empty() {
                            ui.weak(&self.details.summary);
                        }
                        for (title, cells) in &self.details.groups {
                            ui.add_space(6.);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(title).heading().size(19.).color(accent));
                                let r = ui.available_rect_before_wrap();
                                ui.painter().hline(
                                    r.x_range(),
                                    ui.cursor().top() + 12.,
                                    ui.visuals().widgets.inactive.bg_stroke,
                                );
                            });
                            let cols = if ui.available_width() >= 375. { 2 } else { 1 };
                            for row in cells.chunks(cols) {
                                ui.columns(cols, |columns| {
                                    for (col, cell) in columns.iter_mut().zip(row) {
                                        col.horizontal(|ui| {
                                            let (r, _) = ui.allocate_exact_size(
                                                egui::Vec2::splat(36.),
                                                egui::Sense::hover(),
                                            );
                                            cards::tile(
                                                ui,
                                                r,
                                                cell,
                                                cache,
                                                accent,
                                                Some(&self.details.art_dir),
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(
                                                        cell.value.split(" ×").next().unwrap(),
                                                    )
                                                    .size(14.),
                                                )
                                                .wrap(),
                                            );
                                        });
                                    }
                                });
                            }
                        }
                    });
                ui.separator();
                ui.columns(2, |cols| {
                    for (i, col) in cols.iter_mut().enumerate() {
                        let selected = self.cancel == (i == 1);
                        let (label, action) = if i == 0 {
                            ("Import", Action::Open)
                        } else {
                            ("Cancel", Action::Back)
                        };
                        let (rect, response) = col.allocate_exact_size(
                            egui::vec2(col.available_width(), 45.),
                            egui::Sense::click() - egui::Sense::focusable_noninteractive(),
                        );
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
                        });
                        let style = col.style().interact_selectable(&response, selected);
                        col.painter().rect(
                            rect,
                            6.,
                            style.bg_fill,
                            if selected {
                                egui::Stroke::new(2_f32, accent)
                            } else {
                                style.bg_stroke
                            },
                            egui::StrokeKind::Inside,
                        );
                        let center = rect.center();
                        if prompts.0.is_some() {
                            action.paint(col, center - egui::vec2(34., 0.), prompts.0, prompts.1);
                        }
                        let x = if prompts.0.is_some() { 17. } else { 0. };
                        col.painter().text(
                            center + egui::vec2(x, 0.),
                            egui::Align2::CENTER_CENTER,
                            label,
                            egui::FontId::proportional(17.),
                            if selected {
                                accent
                            } else {
                                col.visuals().text_color()
                            },
                        );
                        if response.clicked() {
                            chosen = Some(i == 1)
                        }
                    }
                });
                if !self.status.is_empty() {
                    ui.label(&self.status);
                }
            });
        self.first = false;
        if response.backdrop_response.clicked() || chosen == Some(true) {
            self.status.clear();
            return true;
        }
        if chosen == Some(false) {
            match self.import(root) {
                Ok(()) => {
                    self.status = "Imported to Buddy · Builds".into();
                    return true;
                }
                Err(e) => self.status = e.to_string(),
            }
        }
        false
    }
}

#[test]
fn build_preview_does_not_import_on_open_or_cancel() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let path = root.join("plan");
    std::fs::write(
        &path,
        r#"{"format":"buddy.build","version":1,"plugin":"example","build_version":1,"name":"Guard","build":{"talents":["Shield"],"items":[{"id":"Potion","count":3}]}}"#,
    )?;
    let mut card = ShareCard {
        plugin_id: "example".into(),
        format: buddy_plugin_api::build::FORMAT.into(),
        title: "Guard".into(),
        recording_ref: "test".into(),
        blake3: "1".repeat(64),
        size_bytes: 123,
        stats: vec![],
        cells: vec![],
        accent: None,
        series: vec![],
    };
    let mut preview = Preview::load(root, &card, &path).unwrap();
    assert_eq!(preview.details.groups[1].1[0].value, "Potion ×3");
    let ctx = egui::Context::default();
    let mut step = |key| {
        let mut close = false;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640., 400.),
                )),
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }],
                ..Default::default()
            },
            |ctx| {
                close = preview.show(
                    ctx,
                    &Theme::default(),
                    root,
                    (Some(crate::pad::Device::PlayStation), None),
                    &[],
                    &mut Default::default(),
                )
            },
        );
        close
    };
    assert!(!step(Key::Enter));
    assert!(step(Key::Escape));
    assert!(!root.join("builds").exists());
    assert!(step(Key::Enter));
    preview.import(root)?;
    assert_eq!(std::fs::read_dir(root.join("builds/example"))?.count(), 1);
    card.plugin_id = "other".into();
    assert!(Preview::load(root, &card, &path).is_err());
    Ok(())
}
