//! Interactive, offline-only demonstration of both original game review renderers.
mod dota;
mod raven;

use egui::{Align, Color32, Layout, RichText};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Game {
    Dota,
    Ravenswatch,
}
struct Demo {
    game: Game,
    dota: dota::DotaDemo,
    raven: raven::RavenDemo,
    #[cfg(target_arch = "wasm32")]
    surface: Option<web_sys::HtmlCanvasElement>,
}
impl Demo {
    fn new(ctx: &egui::Context, initial: &str) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        dota_review::theme::add_display_font(&mut fonts);
        dota_review::phosphor::install(&mut fonts);
        ravenswatch_buddy::plugin::add_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(19, 19, 25);
        visuals.window_fill = visuals.panel_fill;
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(36, 35, 42);
        ctx.set_visuals(visuals);
        Self {
            game: if initial == "ravenswatch" {
                Game::Ravenswatch
            } else {
                Game::Dota
            },
            dota: Default::default(),
            raven: Default::default(),
            #[cfg(target_arch = "wasm32")]
            surface: None,
        }
    }
}
impl eframe::App for Demo {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("demo-host-header").frame(egui::Frame::new().fill(Color32::from_rgb(31,30,37)).inner_margin(8.)).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("BUDDY  /  DEMO").strong().color(Color32::from_rgb(234,187,110)));
                ui.separator();
                ui.selectable_value(&mut self.game, Game::Dota, "Dota 2");
                ui.selectable_value(&mut self.game, Game::Ravenswatch, "Ravenswatch");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Reset").on_hover_text("Reset the game review to its default time").clicked() {
                        match self.game { Game::Dota => self.dota=Default::default(), Game::Ravenswatch => self.raven=Default::default() }
                    }
                    let (label, hint)=match self.game {
                        Game::Dota if self.dota.is_anonymized() => ("Anonymized completed match · local only", "Real historical gameplay sampled with original identities removed. The map and icons are illustrative."),
                        Game::Dota => ("Illustrative data · local only", "Synthetic game data rendered by original Dota plugin. No accounts, AI, or server connection."),
                        Game::Ravenswatch => ("Anonymized completed run · local only", "Real historical gameplay, stripped of identity and original calendar date. No raw archive, accounts, AI or server connection."),
                    };
                    ui.label(RichText::new(label).small().color(Color32::from_rgb(145,204,182))).on_hover_text(hint);
                });
            });
        });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(match self.game {
                        Game::Dota => dota_review::theme::CANVAS,
                        Game::Ravenswatch => Color32::from_rgb(19, 19, 25),
                    })
                    .inner_margin(8.),
            )
            .show(ctx, |ui| {
                ui.set_min_size(ui.available_size());
                match self.game {
                    Game::Dota => ui.scope(|ui| {
                        dota_review::theme::theme(ui.style_mut());
                        self.dota.draw(ui);
                    }),
                    Game::Ravenswatch => ui.scope(|ui| {
                        self.raven.draw(ui);
                    }),
                };
            });
        #[cfg(target_arch = "wasm32")]
        if let Some(canvas) = &self.surface {
            let (game, clock) = match self.game {
                Game::Dota => ("dota2", self.dota.clock()),
                Game::Ravenswatch => ("ravenswatch", self.raven.clock()),
            };
            let clock = format!("{clock:.3}");
            if canvas.get_attribute("data-clock").as_deref() != Some(&clock) {
                let _ = canvas.set_attribute("data-clock", &clock);
            }
            if canvas.get_attribute("data-game").as_deref() != Some(game) {
                let _ = canvas.set_attribute("data-game", game);
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub async fn start(canvas: web_sys::HtmlCanvasElement, game: String) -> Result<(), JsValue> {
    let surface = canvas.clone();
    eframe::WebRunner::new()
        .start(
            canvas,
            Default::default(),
            Box::new(move |cc| {
                let mut demo = Demo::new(&cc.egui_ctx, &game);
                demo.surface = Some(surface);
                Ok(Box::new(demo))
            }),
        )
        .await
}
