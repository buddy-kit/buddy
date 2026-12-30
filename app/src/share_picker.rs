//! Keep selection by peer ID, even when presence changes.
use super::*;
use buddy_net::social::Snapshot;
use egui::{Button, Key, RichText, Sense, vec2};

fn step(ids: &[&String], current: Option<&String>, down: bool) -> Option<String> {
    if ids.is_empty() {
        return None;
    }
    let at = ids.iter().position(|id| Some(*id) == current);
    let next = match (at, down) {
        (None, true) => 0,
        (None, false) => ids.len() - 1,
        (Some(i), true) => (i + 1) % ids.len(),
        (Some(i), false) => (i + ids.len() - 1) % ids.len(),
    };
    Some(ids[next].clone())
}

#[derive(Default)]
pub(super) struct Picker {
    target: Option<String>,
    save: bool,
    seen: bool,
    preview: BTreeMap<usize, egui::TextureHandle>,
}
pub(super) enum Action {
    Send(String),
    Cancel,
    Save,
    Wait,
}
impl Picker {
    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        theme: &Theme,
        s: &Snapshot,
        draft: &Draft,
        status: &str,
    ) -> Action {
        let build = is_build(&draft.format);
        let mut ids: Vec<_> = s.friends.keys().collect();
        ids.sort_by_cached_key(|id| s.friends[*id].name.to_lowercase());
        if !self.seen && s.authoritative {
            self.target = ids.first().map(|id| (*id).clone());
        }
        let key = |k| self.seen && ctx.input(|i| i.key_pressed(k));
        let down = key(Key::ArrowDown);
        let moving = down || key(Key::ArrowUp);
        if moving {
            self.target = step(&ids, self.target.as_ref(), down);
            self.save = false;
        }
        if build && (key(Key::ArrowLeft) || key(Key::ArrowRight)) {
            self.save = !self.save;
        }
        let accept = !moving
            && ctx.input(|i| {
                i.key_pressed(Key::Enter)
                    && !i.key_down(Key::Escape)
                    && self.seen
                    && i.events.iter().any(|e| {
                        matches!(
                            e,
                            egui::Event::Key {
                                key: Key::Enter,
                                pressed: true,
                                repeat: false,
                                ..
                            }
                        )
                    })
            });
        let back = ctx.input(|i| i.key_pressed(Key::Escape));
        self.seen = true;
        let mut action = Action::Wait;
        let frame = theme
            .social_frame(&ctx.style())
            .inner_margin(18)
            .corner_radius(10);
        let modal = egui::Modal::new(egui::Id::new("share-picker"))
            .frame(frame)
            .show(ctx, |ui| {
                theme.apply_social(ui);
                let width = (ctx.content_rect().width() - 60.).clamp(280., 450.);
                ui.set_width(width);
                ui.spacing_mut().item_spacing = vec2(8., 7.);
                let accent = ui.visuals().selection.stroke.color;
                ui.heading(if build { "Share build" } else { "Share replay" });
                ui.add(
                    egui::Label::new(RichText::new(&draft.title).size(20.).color(accent))
                        .truncate(),
                );
                let stats = draft
                    .stats
                    .iter()
                    .filter(|(key, _)| !key.starts_with('@'))
                    .take(3)
                    .map(|(k, v)| format!("{k} {v}"))
                    .collect::<Vec<_>>()
                    .join("   ·   ");
                if !stats.is_empty() {
                    ui.add(egui::Label::new(stats).truncate());
                }
                if build {
                    let goals = draft
                        .cells
                        .iter()
                        .take(2)
                        .map(|c| c.value.as_str())
                        .collect::<Vec<_>>()
                        .join("   ·   ");
                    ui.add(egui::Label::new(goals).truncate());
                }
                if let Some(count) = draft
                    .stats
                    .iter()
                    .find(|(k, _)| k == "@slots")
                    .and_then(|(_, v)| v.parse::<usize>().ok())
                    .filter(|n| (1..=6).contains(n))
                {
                    let lead = draft
                        .stats
                        .iter()
                        .find(|(k, _)| k == "@lead")
                        .map(|(_, v)| v.as_str())
                        .unwrap_or("Hero");
                    let mut slots = vec![None; count];
                    let hero = draft
                        .cells
                        .iter()
                        .position(|c| c.label.eq_ignore_ascii_case(lead));
                    for (i, cell) in draft
                        .cells
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| Some(*i) != hero)
                    {
                        let slot = cell
                            .tooltip
                            .rsplit_once("Slot ")
                            .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                            .and_then(|v| v.checked_sub(1))
                            .filter(|x| *x < count)
                            .or_else(|| slots.iter().position(Option::is_none));
                        if let Some(slot) = slot {
                            slots[slot] = Some(i);
                        }
                    }
                    let tile = |ui: &mut egui::Ui,
                                cache: &mut BTreeMap<usize, egui::TextureHandle>,
                                i: Option<usize>,
                                size: egui::Vec2| {
                        let (rect, r) = ui.allocate_exact_size(size, Sense::hover());
                        ui.painter()
                            .rect_filled(rect, 3., ui.visuals().extreme_bg_color);
                        let Some(i) = i else {
                            return;
                        };
                        let cell = &draft.cells[i];
                        if !cache.contains_key(&i) {
                            if let Some(bytes) = cell.icon_png.as_ref().filter(|b| b.len() <= 1024)
                            {
                                if let Some(img) = super::decode_png(bytes, 32) {
                                    cache.insert(
                                        i,
                                        ui.ctx().load_texture(
                                            format!("share-preview-{i}"),
                                            img,
                                            egui::TextureOptions::LINEAR,
                                        ),
                                    );
                                }
                            }
                        }
                        if let Some(texture) = cache.get(&i) {
                            let fitted =
                                super::cards::fit_art(rect.shrink(1.), texture.size_vec2());
                            ui.painter().image(
                                texture.id(),
                                fitted,
                                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                                egui::Color32::WHITE,
                            );
                        } else {
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                cell.value.chars().take(3).collect::<String>(),
                                egui::FontId::proportional(10.),
                                ui.visuals().text_color(),
                            );
                        }
                        r.on_hover_text(if cell.tooltip.is_empty() {
                            &cell.value
                        } else {
                            &cell.tooltip
                        });
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.;
                        if hero.is_some() {
                            tile(ui, &mut self.preview, hero, vec2(45., 29.));
                        }
                        let size = ((ui.available_width() - (count.saturating_sub(1)) as f32 * 3.)
                            / count as f32)
                            .clamp(1., 29.);
                        for i in slots {
                            tile(ui, &mut self.preview, i, vec2(size, size));
                        }
                    });
                }
                ui.separator();
                let button = |label: String, selected| {
                    Button::new(label)
                        .selected(selected)
                        .truncate()
                        .sense(Sense::click() - Sense::focusable_noninteractive())
                };
                if ids.is_empty() {
                    ui.label(if s.authoritative {
                        "Add a friend in Social to share."
                    } else {
                        "Waiting for friends."
                    });
                } else {
                    ui.strong("Send to");
                    egui::ScrollArea::vertical()
                        .max_height((ctx.content_rect().height() - 320.).clamp(48., 200.))
                        .show(ui, |ui| {
                            for id in ids {
                                let selected = !self.save && self.target.as_ref() == Some(id);
                                ui.horizontal(|ui| {
                                    let state = if s.online.contains(id) {
                                        "Online"
                                    } else {
                                        "Offline"
                                    };
                                    let row = ui
                                        .add_enabled_ui(s.authoritative, |ui| {
                                            ui.add_sized(
                                                [(ui.available_width() - 67.).max(70.), 36.],
                                                button(
                                                    format!("Send to {}", s.friends[id].name),
                                                    selected,
                                                ),
                                            )
                                        })
                                        .inner;
                                    ui.add(
                                        egui::Label::new(RichText::new(state).weak())
                                            .sense(Sense::hover()),
                                    );
                                    if selected && moving {
                                        row.scroll_to_me(None);
                                    }
                                    // Clicking an explicitly labelled send action or pressing
                                    // a fresh Enter is confirmation; hover and arrows never send.
                                    if s.authoritative && (row.clicked() || selected && accept) {
                                        action = Action::Send(id.clone());
                                    }
                                });
                            }
                        });
                }
                if build
                    && (ui
                        .add_sized([width, 42.], button("Save a copy".into(), self.save))
                        .clicked()
                        || accept && self.save)
                {
                    action = Action::Save;
                }
                if ui
                    .add_sized([width, 34.], button("Cancel".into(), false))
                    .clicked()
                {
                    action = Action::Cancel;
                }
                if !status.is_empty() {
                    ui.weak(status);
                }
            });
        if back || modal.backdrop_response.clicked() {
            Action::Cancel
        } else {
            action
        }
    }
}

#[test]
fn direction_selects_a_recipient_without_retargeting_by_index() {
    let a = "a".to_string();
    let b = "b".to_string();
    assert_eq!(step(&[], None, true), None);
    assert_eq!(step(&[&a, &b], None, true), Some(a.clone()));
    assert_eq!(step(&[&a, &b], Some(&a), false), Some(b.clone()));
    assert_eq!(step(&[&b], Some(&a), true), Some(b.clone()));
}

#[test]
fn preview_requires_a_fresh_confirm_and_never_sends_after_removal() {
    let mut snapshot = Snapshot {
        authoritative: true,
        ..Default::default()
    };
    snapshot.friends.insert(
        "one".into(),
        buddy_net::social::Friend {
            name: "Friend".into(),
            game_peers: Default::default(),
            avatar_digest: None,
            avatar_version: None,
        },
    );
    let draft = Draft {
        title: "Plan".into(),
        stats: vec![],
        cells: vec![],
        series: vec![],
        accent: None,
        format: "buddybuild-v1".into(),
        path: Default::default(),
    };
    let ctx = egui::Context::default();
    let mut picker = Picker::default();
    let mut press = |key, s: &Snapshot| {
        let mut input = egui::RawInput::default();
        for pressed in [true, false] {
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Default::default(),
            });
        }
        let mut result = Action::Wait;
        let _ = ctx.run(input, |ctx| {
            result = picker.show(ctx, &Theme::default(), s, &draft, "");
        });
        result
    };
    assert!(matches!(press(Key::Enter, &snapshot), Action::Wait));
    assert!(matches!(press(Key::Escape, &snapshot), Action::Cancel));
    assert!(matches!(press(Key::ArrowRight, &snapshot), Action::Wait));
    assert!(matches!(press(Key::Enter, &snapshot), Action::Save));
    assert!(matches!(press(Key::ArrowLeft, &snapshot), Action::Wait));
    assert!(matches!(press(Key::Enter,&snapshot),Action::Send(id) if id=="one"));
    snapshot.friends.clear();
    assert!(matches!(press(Key::Enter, &snapshot), Action::Wait));
}
