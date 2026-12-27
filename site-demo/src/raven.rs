//! Only allowlisted gameplay data from the two anonymized victories is bundled.
use egui::{Color32, RichText};
use flate2::read::GzDecoder;
use ravenswatch_buddy::plugin::ReportViewer;
use serde_json::Value;

const RUNS: [(&str, &[u8]); 2] = [
    (
        "Sun Wukong",
        include_bytes!(concat!(env!("OUT_DIR"), "/ravenswatch-sun-wukong.json.gz")),
    ),
    (
        "The Snow Queen",
        include_bytes!(concat!(env!("OUT_DIR"), "/ravenswatch-snow-queen.json.gz")),
    ),
];

// Keep only the HUD fields alongside the viewer's copy of the timeline.
struct Hud {
    ms: u64,
    level: u64,
    hp: f32,
    max_hp: f32,
    damage: u64,
    shards: f64,
}

pub struct RavenDemo {
    selected: usize,
    viewer: ReportViewer,
    frames: Vec<Hud>,
}

impl Default for RavenDemo {
    fn default() -> Self {
        Self::load(0)
    }
}

impl RavenDemo {
    fn load(selected: usize) -> Self {
        let index: Value = serde_json::from_reader(GzDecoder::new(RUNS[selected].1))
            .expect("Valid anonymized Ravenswatch data");
        let frames = index["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| {
                let p = &frame["party"][0];
                Hud {
                    ms: frame["ms"].as_u64().unwrap(),
                    level: p["level"].as_u64().unwrap_or_default(),
                    hp: p["hp"].as_f64().unwrap_or_default() as f32,
                    max_hp: p["max_hp"].as_f64().unwrap_or_default() as f32,
                    // The review panel truncates fractional damage for display.
                    damage: p["damage"].as_f64().unwrap_or_default() as u64,
                    shards: p["shards"].as_f64().unwrap_or_default(),
                }
            })
            .collect();
        Self {
            selected,
            frames,
            viewer: ReportViewer::from_index(index)
                .expect("Original viewer accepts anonymized recording"),
        }
    }

    pub fn reset(&mut self) {
        *self = Self::load(self.selected);
    }

    pub fn picker(&mut self, ui: &mut egui::Ui) {
        ui.weak("Run History");
        for (i, &(hero, _)) in RUNS.iter().enumerate() {
            let active = self.selected == i;
            let mut button = egui::Button::new(RichText::new(hero).strong()).selected(active);
            if active {
                button = button
                    .fill(Color32::from_rgb(81, 56, 39))
                    .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(247, 187, 97)));
            }
            if ui.add(button).clicked() && !active {
                *self = Self::load(i);
            }
        }
    }

    pub fn clock(&self) -> f64 {
        self.viewer.clock()
    }

    fn current(&self) -> &Hud {
        let cursor = (self.clock() * 1000.).round() as u64;
        let idx = self
            .frames
            .partition_point(|f| f.ms <= cursor)
            .saturating_sub(1);
        &self.frames[idx]
    }

    pub fn overlay(&self, ui: &mut egui::Ui) {
        let hud = self.current();
        ui.label(
            RichText::new("LIVE HUD PREVIEW")
                .small()
                .strong()
                .color(Color32::from_rgb(145, 204, 182)),
        );
        ui.label(
            RichText::new(format!(
                "{:02}:{:02}",
                self.clock() as u64 / 60,
                self.clock() as u64 % 60
            ))
            .monospace()
            .small(),
        );
        egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(35, 29, 29, 205))
            .corner_radius(6.)
            .inner_margin(8.)
            .show(ui, |ui| {
                ui.heading(RUNS[self.selected].0);
                ui.label(format!("Level {}", hud.level));
                ui.add(
                    egui::ProgressBar::new((hud.hp / hud.max_hp.max(1.)).clamp(0., 1.))
                        .fill(Color32::from_rgb(107, 182, 135))
                        .text(format!("HP {:.0}/{:.0}", hud.hp, hud.max_hp)),
                );
                ui.label(format!(
                    "Damage {}  •  Shards {:.0}",
                    hud.damage, hud.shards
                ));
            });
    }

    pub fn draw(&mut self, ui: &mut egui::Ui) {
        ui.push_id(self.selected, |ui| self.viewer.draw(ui));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_victories_load_and_reset_to_their_own_final_frame() {
        for (i, (hero, end, damage)) in [
            ("Sun Wukong", 5_249_873, 703_736),
            ("The Snow Queen", 3_690_195, 650_648),
        ]
        .into_iter()
        .enumerate()
        {
            let data: Value = serde_json::from_reader(GzDecoder::new(RUNS[i].1)).unwrap();
            assert_eq!(data["result"], "Victory");
            let frames = data["frames"].as_array().unwrap();
            assert_eq!(frames.last().unwrap()["party"][0]["hero_name"], hero);
            assert!(
                frames
                    .iter()
                    .all(|f| f["party"].as_array().unwrap().len() == 1
                        && f["advice"] == ""
                        && f["offers"] == "")
            );
            let mut demo = RavenDemo::load(i);
            demo.reset();
            assert_eq!(RUNS[demo.selected].0, hero);
            assert_eq!(demo.current().ms, end);
            assert_eq!(demo.current().damage, damage);
        }
    }
}
