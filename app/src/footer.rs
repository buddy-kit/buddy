//! Host navigation. The drawer and picker share one input owner.
use super::{
    game_button, game_icon,
    pad::Device,
    plugins::Installed,
    social_ui::{Social, drawer, icons},
    theme::Theme,
};
use eframe::egui::{self, Context, Key};

pub fn picker(
    ctx: &Context,
    state: &mut Social,
    theme: &Theme,
    games: &[Installed],
) -> Option<usize> {
    let mut at = state.picker?.min(games.len());
    let pressed = |key| ctx.input(|i| i.key_pressed(key));
    let delta = pressed(Key::ArrowDown) as isize - pressed(Key::ArrowUp) as isize;
    at = at.saturating_add_signed(delta).min(games.len());
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
    let mut choice = pressed(Key::Enter).then_some(at);
    let outside = drawer::panel(
        ctx,
        theme,
        "buddy-plugin-picker",
        state.device.is_some(),
        |ui| {
            theme.apply_switcher(ui);
            ui.add_space(12.);
            ui.heading("Plugins");
            ui.add_space(6.);
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 162.).max(60.))
                .show(ui, |ui| {
                    for index in 0..=games.len() {
                        let icon;
                        let button = if let Some(game) = games.get(index) {
                            icon = game_icon(ctx, &game.manifest.id, Some(game));
                            game_button(&icon, &game.manifest.name)
                        } else {
                            ui.separator();
                            egui::Button::new("Plugin Manager")
                        };
                        let response =
                            ui.add_sized([ui.available_width(), 44.], button.selected(at == index));
                        if at == index
                            && (delta != 0
                                || !state.mouse && !ui.clip_rect().contains_rect(response.rect))
                        {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            choice = Some(index);
                        }
                    }
                });
        },
    );
    if outside || pressed(Key::Escape) {
        choice = None;
    }
    if outside || pressed(Key::Escape) || choice.is_some() {
        state.dismiss();
        ctx.request_repaint();
    } else {
        state.picker = Some(at);
    }
    choice
}

enum Shortcut {
    Button(icons::Action),
    Menu,
    Help,
    Bumpers,
    Tabs,
}

impl Shortcut {
    fn paint(self, ui: &mut egui::Ui, state: &Social) {
        use Shortcut::*;
        if matches!(self, Bumpers) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                state.bumper(ui, false);
                state.bumper(ui, true);
            });
            return;
        }
        let (r, _) = ui.allocate_exact_size(egui::vec2(80., 34.), egui::Sense::hover());
        if let Button(action) = self {
            action.paint(ui, r.center(), state.device, state.glyphs);
        } else if let Some(texture) = state.extra {
            let slots: &[usize] = match self {
                Menu => &[2],
                Help => &[3],
                _ => &[0, 1],
            };
            for (i, &slot) in slots.iter().enumerate() {
                let x = (i as f32 - (slots.len() - 1) as f32 / 2.) * 34.;
                let rect = egui::Rect::from_center_size(
                    r.center() + egui::vec2(x, 0.),
                    egui::Vec2::splat(34.),
                );
                icons::extra_glyph(ui.painter(), texture, rect, slot);
            }
        } else {
            let label = match self {
                Menu => state.device.map_or("F7", Device::menu),
                Help if state.device.is_some() => "R3",
                Help => "F1",
                Tabs if state.invite_active() && state.device.is_none() => "Tab",
                _ => state.device.map_or("PgUp / PgDn", Device::triggers),
            };
            ui.painter().text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(14.),
                ui.visuals().hyperlink_color,
            );
        }
    }
}

pub fn controls(ctx: &Context, state: &Social, theme: &Theme) {
    use Shortcut::*;
    use icons::Action::*;
    egui::Area::new(egui::Id::new("buddy-host-controls"))
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-10., 10.))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .show(ctx, |ui| {
            theme
                .social_frame(ui.style())
                .inner_margin(14)
                .show(ui, |ui| {
                    theme.apply_social(ui);
                    ui.heading(format!("Controls · {}", state.help_title()));
                    ui.separator();
                    egui::Grid::new("buddy-shortcuts")
                        .spacing([14., 4.])
                        .show(ui, |ui| {
                            let mut row = |shortcut: Shortcut, action: &str| {
                                shortcut.paint(ui, state);
                                ui.label(action);
                                ui.end_row();
                            };
                            row(Menu, "Toggle Social");
                            if state.expanded() && state.device.is_some() {
                                row(Bumpers, "Social / Plugins");
                            }
                            if state.picker.is_some() {
                                row(Button(Browse), "Browse plugins");
                            } else if state.chat_typing() && state.device.is_some() {
                                row(Button(Browse), "Move between keys");
                                row(Button(Options), "Erase");
                                row(Button(Quick), "Shift");
                            } else if state.chat_modal() {
                                row(Button(Browse), "Messages and responses");
                                row(Tabs, "Friend details");
                                row(Button(Options), "Reply");
                                row(Button(Quick), "Quick replies");
                            } else if state.invite_active() {
                                row(Button(Browse), "Change letter");
                                row(Button(Next), "Next letter");
                                row(Button(Delete), "Delete letter");
                                row(Tabs, "Code / Copy or Retry");
                                row(Button(Options), "Copy code");
                            } else if state.roster_active() {
                                row(Tabs, "Friends / Devices");
                                row(Button(Browse), "Browse list");
                                row(Button(Options), "Social settings");
                            } else {
                                if !state.expanded() {
                                    row(Tabs, "Games / Settings");
                                }
                                row(Button(Browse), "Navigate");
                            }
                            row(Button(Open), "Select");
                            row(Button(Back), "Back");
                            row(Help, "Toggle controls");
                        });
                });
        });
}

#[test]
fn switching_sections_keeps_social_and_closing_releases_input() {
    let mut social = Social::default();
    social.toggle();
    assert!(social.roster_active());
    social.change_section(2);
    assert_eq!(social.picker, Some(2));
    social.change_section(2);
    assert!(social.roster_active() && social.picker.is_none());
    social.change_section(0);
    let ctx = Context::default();
    let mut step = |key| {
        let mut raw = egui::RawInput::default();
        for pressed in [true, false] {
            raw.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Default::default(),
            });
        }
        let mut picked = None;
        let _ = ctx.run(raw, |ctx| {
            picked = picker(ctx, &mut social, &Theme::default(), &[]);
        });
        (picked, social.expanded())
    };
    assert_eq!(step(Key::ArrowDown), (None, true));
    assert_eq!(step(Key::Enter), (Some(0), false));
    social.change_section(0);
    social.change_section(0);
    assert!(social.roster_active());
    social.dismiss();
    assert!(!social.expanded());
}
