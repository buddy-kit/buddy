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
    dota_icon: egui::TextureHandle,
    raven_icon: egui::TextureHandle,
    show_overlay: bool,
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
        let load = |name, bytes: &[u8]| {
            let im=image::load_from_memory(bytes).expect("game plugin icon").thumbnail(24,24).to_rgba8();
            ctx.load_texture(name, egui::ColorImage::from_rgba_unmultiplied([im.width() as usize,im.height() as usize],im.as_raw()),egui::TextureOptions::LINEAR)
        };
        Self {
            dota_icon: load("Dota plugin icon",include_bytes!("../../../mod-dota/packaging/assets/dk2b-32.png")),
            raven_icon: load("Ravenswatch plugin icon",include_bytes!("../../../mod-ravenswatch/data/app-icon.png")),
            show_overlay:true,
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
                if self.game == Game::Ravenswatch {
                    self.raven.picker(ui);
                } else {
                    ui.label(egui::RichText::new("Anonymized replay | AI & social examples | local only").small().color(Color32::from_rgb(145,204,182)));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for (game,title,icon) in [(Game::Ravenswatch,"Ravenswatch",&self.raven_icon),(Game::Dota,"Dota 2",&self.dota_icon)] {
                        if ui.add(egui::Button::image_and_text(egui::Image::new(icon).fit_to_exact_size(egui::vec2(22.,22.)),title).selected(self.game==game)).clicked() { self.game=game; }
                    }
                    if ui.small_button("Reset").on_hover_text("Reset the review to its default time").clicked() {
                        match self.game { Game::Dota => self.dota=Default::default(), Game::Ravenswatch => self.raven.reset() }
                    }
                    ui.toggle_value(&mut self.show_overlay,"HUD").on_hover_text("Show the live overlay preview");
                });
            });
        });
        // A genuine egui simulation of the desktop contact footer; no network writes.
        egui::TopBottomPanel::bottom("party_footer").exact_height(30.).frame(egui::Frame::new().fill(Color32::from_rgb(29,24,24)).inner_margin(egui::Margin::symmetric(8,2))).show(ctx,|ui| {
            ui.horizontal_centered(|ui| {
                let mint=Color32::from_rgb(143,224,188);
                let button=ui.add(egui::Button::new(RichText::new(format!("{}  Friends",dota_review::phosphor::glyph("users"))).strong().color(mint)).frame(false));
                ui.weak("1/3");
                egui::Popup::from_toggle_button_response(&button).width(260.).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                    ui.strong("Friends"); ui.separator();
                    for (name,online,activity) in [("Mira",true,"Playing Ravenswatch"),("Atlas",false,"Offline"),("Rune",false,"Offline")] {
                        ui.horizontal(|ui| { let c=if online{mint}else{Color32::GRAY};ui.colored_label(c,"●");ui.strong(name);ui.with_layout(Layout::right_to_left(Align::Center),|ui|{ui.weak(activity);}); });
                    }

                });
                ui.separator();
                let devices=ui.add(egui::Button::new(format!("{} My devices",dota_review::phosphor::glyph("desktop"))).frame(false)); ui.weak("1/2");
                egui::Popup::from_toggle_button_response(&devices).width(240.).show(|ui| { ui.strong("My devices");ui.separator();ui.colored_label(mint,"● Desktop | online");ui.weak("● Steam Deck | offline"); });
                ui.with_layout(Layout::right_to_left(Align::Center),|ui| {
                    let live=ui.add(egui::Button::new(format!("{} Live matches",dota_review::phosphor::glyph("game-controller"))).frame(false));
                    egui::Popup::from_toggle_button_response(&live).width(240.).show(|ui| {ui.strong("Live matches");ui.colored_label(mint,"Mira | Ravenswatch");ui.weak("Chapter 1");});
                });
            });
        });
        let overlay_clock = if self.show_overlay && ctx.content_rect().width() >= 1050. {
            let clock=match self.game { Game::Dota=>self.dota.clock(), Game::Ravenswatch=>self.raven.clock() };
            egui::SidePanel::right("demo-hud").resizable(false).exact_width(244.).frame(egui::Frame::new().fill(Color32::from_rgb(24,25,29)).inner_margin(8.)).show(ctx,|ui| {
                ui.vertical_centered_justified(|ui| {ui.add_space(12.); match self.game {Game::Dota => self.dota.overlay(ui), Game::Ravenswatch => self.raven.overlay(ui)} });
            });
            Some(clock)
        } else {None};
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
        #[cfg(not(target_arch = "wasm32"))]
        let _ = overlay_clock;
        #[cfg(target_arch = "wasm32")]
        if let Some(canvas) = &self.surface {
            let (game, clock) = match self.game {
                Game::Dota => ("dota2", self.dota.clock()),
                Game::Ravenswatch => ("ravenswatch", self.raven.clock()),
            };
            let clock = format!("{clock:.3}");
            if let Some(t)=overlay_clock {let _=canvas.set_attribute("data-overlay-clock",&format!("{t:.3}"));} else { let _=canvas.remove_attribute("data-overlay-clock"); }
            if self.game==Game::Dota {let _=canvas.set_attribute("data-kda",&self.dota.kda());} else { let _=canvas.remove_attribute("data-kda"); }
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
