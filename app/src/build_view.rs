//! Read-only host preview. Only game plugins interpret or activate a plan.
use super::*;
use buddy_plugin_api::build::Build;
use egui::Key;
use std::io::Write;

pub(super) struct Preview {
    plan: Build,
    page: usize,
    choice: usize,
    status: String,
}
impl Preview {
    pub(super) fn load(card: &ShareCard, path: &Path) -> Result<Self, String> {
        let plan = Build::read(path, &card.plugin_id)?;
        if plan.name != card.title {
            return Err("Build title mismatch".into());
        }
        Ok(Self {
            plan,
            page: 0,
            choice: 0,
            status: String::new(),
        })
    }
    fn save(&self) -> anyhow::Result<PathBuf> {
        let dir = directories::UserDirs::new()
            .and_then(|d| d.download_dir().map(Path::to_owned))
            .ok_or_else(|| anyhow::anyhow!("Downloads folder unavailable"))?;
        let mut f = tempfile::NamedTempFile::new_in(&dir)?;
        f.write_all(&serde_json::to_vec(&self.plan)?)?;
        f.flush()?;
        let path = dir.join(format!(
            "{}-{}.buddybuild",
            self.plan.plugin,
            chat::new_message_id()?
        ));
        f.persist_noclobber(&path)?;
        Ok(path)
    }
    pub(super) fn show(&mut self, ctx: &egui::Context, theme: &Theme) -> bool {
        let key = |k| ctx.input(|i| i.key_pressed(k));
        let mut close = key(Key::Escape);
        let mut rows = Vec::new();
        for (k, v) in self.plan.build.as_object().unwrap() {
            let line = |v: &serde_json::Value| {
                if let (Some(id), Some(n)) = (
                    v.get("id").and_then(|id| id.as_str()),
                    v.get("count").and_then(|n| n.as_u64()),
                ) {
                    return format!("{k}   ·   {id} ×{n}");
                }
                format!(
                    "{k}   ·   {}",
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string())
                )
            };
            if let Some(a) = v.as_array() {
                rows.extend(a.iter().map(line))
            } else {
                rows.push(line(v))
            }
        }
        let pages = rows.len().div_ceil(6).max(1);
        if key(Key::ArrowUp) {
            self.page = self.page.saturating_sub(1)
        }
        if key(Key::ArrowDown) {
            self.page = (self.page + 1).min(pages - 1)
        }
        if key(Key::ArrowLeft) {
            self.choice = self.choice.saturating_sub(1)
        }
        if key(Key::ArrowRight) {
            self.choice = (self.choice + 1).min(2)
        }
        let response =
            egui::Modal::new(egui::Id::new("buddy-build-preview")).show(ctx, |ui| {
                theme.apply_social(ui);
                ui.set_width((ctx.content_rect().width() - 60.).clamp(240., 430.));
                ui.heading(&self.plan.name);
                ui.weak(format!(
                    "{} · Build v{}",
                    self.plan.plugin, self.plan.build_version
                ));
                ui.separator();
                for line in rows.iter().skip(6 * self.page).take(6) {
                    ui.add(egui::Label::new(line).truncate())
                        .on_hover_text(line);
                }
                if pages > 1 {
                    ui.horizontal(|ui| {
                        if ui.button("Previous").clicked() {
                            self.page = self.page.saturating_sub(1)
                        }
                        ui.label(format!("{} / {pages}", self.page + 1));
                        if ui.button("Next").clicked() {
                            self.page = (self.page + 1).min(pages - 1)
                        }
                    });
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    for (i, label) in ["Save a copy", "Copy JSON", "Close"]
                        .into_iter()
                        .enumerate()
                    {
                        let hit = ui
                            .add(egui::Button::new(label).selected(self.choice == i).sense(
                                egui::Sense::click() - egui::Sense::focusable_noninteractive(),
                            ))
                            .clicked();
                        if hit || self.choice == i && key(Key::Enter) {
                            match i {
                                0 => {
                                    self.status = match self.save() {
                                        Ok(_) => "Saved to Downloads".into(),
                                        Err(e) => e.to_string(),
                                    }
                                }
                                1 => {
                                    ctx.copy_text(self.plan.build.to_string());
                                    self.status = "Copied game JSON".into()
                                }
                                _ => close = true,
                            }
                        }
                    }
                });
                if !self.status.is_empty() {
                    ui.label(&self.status);
                }
            });
        close || response.backdrop_response.clicked()
    }
}

pub(super) fn save_draft(path: &Path, id: &str) -> String {
    match Build::read(path, id).and_then(|plan| {
        Preview {
            plan,
            page: 0,
            choice: 0,
            status: String::new(),
        }
        .save()
        .map_err(|e| e.to_string())
    }) {
        Ok(_) => "Saved to Downloads".into(),
        Err(e) => e,
    }
}
