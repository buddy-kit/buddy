//! Anonymized historical gameplay from a user-authorized finalized recording.
//! The offline export allows only gameplay numbers and official game catalog
//! values. The bundled fixture contains no original recording, account, path,
//! real calendar date, chat, free-form mark, profile or network identifier.
use ravenswatch_buddy::plugin::ReportViewer;
use serde_json::Value;

const FIXTURE: &str = include_str!("../fixtures/ravenswatch.json");
pub struct RavenDemo {
    viewer: ReportViewer,
    frames: Vec<Value>,
}
impl Default for RavenDemo {
    fn default() -> Self {
        let index: Value =
            serde_json::from_str(FIXTURE).expect("Valid anonymized Ravenswatch data");
        let frames=index["frames"].as_array().cloned().unwrap_or_default();
        Self {
            frames,
            viewer: ReportViewer::from_index(index)
                .expect("Original viewer accepts anonymized recording"),
        }
    }
}
impl RavenDemo {
    pub fn clock(&self) -> f64 {
        self.viewer.clock()
    }
    pub fn overlay(&self, ui: &mut egui::Ui) {
        let cursor = self.clock()*1000.;
        let idx=self.frames.partition_point(|f| f["ms"].as_f64().unwrap_or(0.)<=cursor).saturating_sub(1);
        let Some(p)=self.frames.get(idx).and_then(|f| f["party"].as_array()?.first()) else {return;};
        ui.label(egui::RichText::new("LIVE HUD PREVIEW").small().strong().color(egui::Color32::from_rgb(145,204,182)));
        ui.label(egui::RichText::new(format!("{:02}:{:02}",self.clock() as u64/60,self.clock() as u64%60)).monospace().small());
        egui::Frame::new().fill(egui::Color32::from_rgba_unmultiplied(35,29,29,205)).corner_radius(6.).inner_margin(8.).show(ui,|ui| {
            ui.heading(p["hero_name"].as_str().unwrap_or("Hero"));
            ui.label(format!("Level {}",p["level"]));
            let hp=p["hp"].as_f64().unwrap_or(0.); let max=p["max_hp"].as_f64().unwrap_or(0.);
            ui.add(egui::ProgressBar::new((hp/max.max(1.)).clamp(0.,1.) as f32).fill(egui::Color32::from_rgb(107,182,135)).text(format!("HP {hp:.0}/{max:.0}")));
            ui.label(format!("Damage {:.0}  •  Shards {:.0}",p["damage"].as_f64().unwrap_or(0.),p["shards"].as_f64().unwrap_or(0.)));
        });

    }
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        self.viewer.draw(ui);
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn anonymized_run_loads_in_original_viewer() {
        let viewer = super::RavenDemo::default();
        assert!(viewer.viewer.clock() > 60.);
    }
}
