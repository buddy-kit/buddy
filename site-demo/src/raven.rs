//! Anonymized historical gameplay from a user-authorized finalized recording.
//! The offline export allows only gameplay numbers and official game catalog
//! values. The bundled fixture contains no original recording, account, path,
//! real calendar date, chat, free-form mark, profile or network identifier.
use ravenswatch_buddy::plugin::ReportViewer;
use serde_json::Value;

const FIXTURE: &str = include_str!("../fixtures/ravenswatch.json");
pub struct RavenDemo {
    viewer: ReportViewer,
}
impl Default for RavenDemo {
    fn default() -> Self {
        let index: Value =
            serde_json::from_str(FIXTURE).expect("Valid anonymized Ravenswatch data");
        Self {
            viewer: ReportViewer::from_index(index)
                .expect("Original viewer accepts anonymized recording"),
        }
    }
}
impl RavenDemo {
    pub fn clock(&self) -> f64 {
        self.viewer.clock()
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
