//! Single-window conversations use the existing cards, chat queue and verified downloads.
use super::*;
use egui::Key;
#[derive(Default)]
pub(super) struct Panel {
    pub(super) selected: Option<String>,
    mode: Mode,
    cursor: usize,
    pub(super) open_card: bool,
    just_opened: bool,
}
#[derive(Default, PartialEq, Eq)]
enum Mode {
    #[default]
    History,
    Quick,
    Type,
    Confirm,
}
pub(super) fn phrases(card: bool, reply: bool) -> &'static [&'static str] {
    if card {
        &[
            "Nice run!",
            "What build did you use?",
            "How did you get past that fight?",
            "Let's try this together.",
        ]
    } else if reply {
        &[
            "I'm ready!",
            "After this run.",
            "Give me five minutes.",
            "Maybe next time.",
        ]
    } else {
        &[
            "Ready to play?",
            "I'm in a run.",
            "One more run?",
            "Thanks for playing!",
        ]
    }
}
const KEYS: &[char] = &[
    'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's',
    't', 'u', 'v', 'w', 'x', 'y', 'z', '.', ',', '?', '!', ' ', '⌫',
];
fn navigate(at: usize, cols: usize, len: usize, dx: isize, dy: isize) -> usize {
    at.saturating_add_signed(dx + dy * cols as isize)
        .min(len.saturating_sub(1))
}
impl ChatUi {
    pub(super) fn reserve(&self) -> f32 {
        if !self.inline {
            return 48.;
        }
        match self.panel.mode {
            Mode::Quick => 150.,
            Mode::Type => 204.,
            _ => 94.,
        }
    }
    pub fn modal(&self) -> bool {
        self.inline && self.peer.is_some()
    }
    pub fn offering(&self) -> bool {
        self.offer.is_some()
    }
    fn mode(&mut self, mode: Mode) {
        self.panel.just_opened = true;
        self.panel.mode = mode;
        self.panel.cursor = 0;
    }
    pub(super) fn conversation(
        &mut self,
        ctx: &egui::Context,
        c: &Controller,
        peer: &str,
        name: &str,
        theme: &Theme,
        installed: &[Installed],
    ) {
        let press = |key| ctx.input(|i| i.key_pressed(key));
        let dy = press(Key::ArrowDown) as isize - press(Key::ArrowUp) as isize;
        let dx = press(Key::ArrowRight) as isize - press(Key::ArrowLeft) as isize;
        let accept = press(Key::Enter);
        let mut close = false;
        self.panel.open_card = false;
        if press(Key::Escape) {
            match self.panel.mode {
                Mode::History if self.reply_target.is_some() => self.reply_target = None,
                Mode::History => close = true,
                Mode::Confirm => self.mode(Mode::Type),
                _ => self.mode(Mode::History),
            }
        } else if self.panel.mode == Mode::History {
            let at = self
                .history
                .iter()
                .position(|m| Some(&m.id) == self.panel.selected.as_ref())
                .unwrap_or(self.history.len().saturating_sub(1));
            if let Some(m) = self.history.get(navigate(at, 1, self.history.len(), 0, dy)) {
                if dy != 0 {
                    self.jump_target = Some(m.id.clone());
                }
                self.panel.selected = Some(m.id.clone());
                if let Payload::Share(card) = &m.payload {
                    let end = card
                        .series
                        .iter()
                        .filter_map(|s| s.points.last().map(|p| p.0))
                        .max()
                        .unwrap_or_default();
                    let t = self.at.entry(card.recording_ref.clone()).or_insert(end);
                    *t = t.saturating_add_signed(dx as i32 * 5000).min(end);
                    self.panel.open_card =
                        accept && !self.downloading && compatible(installed, card);
                }
            }
            if press(Key::F8) {
                self.reply_target = self.panel.selected.clone();
            }
            if press(Key::F9) || press(Key::F8) {
                self.mode(if self.text.is_empty() {
                    Mode::Quick
                } else {
                    Mode::Type
                });
            } else if accept && !self.panel.open_card {
                self.mode(Mode::Type);
            }
        }
        let size = ctx.content_rect().size() - egui::vec2(48., 48.);
        egui::Modal::new(egui::Id::new("buddy-conversation"))
            .frame(theme.social_frame(&ctx.style()))
            .show(ctx, |ui| {
                ui.set_width(size.x.clamp(250., 470.));
                ui.set_height(size.y.clamp(280., 570.));
                self.contents(ui, c, peer, name, theme, installed);
                ui.separator();
                if let Some(to) = self.reply_target.as_ref() {
                    ui.weak(format!("Reply · {}", cards::quote(&self.history, to)));
                }
                let tapped = |ui: &mut egui::Ui, i: usize, label: &str, w: f32, cursor: usize| {
                    ui.add_sized([w, 26.], egui::Button::new(label).selected(cursor == i))
                        .clicked()
                };
                // Only keys that were pressed in this mode may confirm a choice.
                let enter = accept && !self.panel.just_opened;
                match self.panel.mode {
                    Mode::History => {
                        ui.weak(
                            self.hint
                                .unwrap_or("F8 Reply    F9 Quick    Enter Select    Esc Back"),
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Reply").clicked() {
                                self.reply_target = self.panel.selected.clone();
                                self.mode(if self.text.is_empty() {
                                    Mode::Quick
                                } else {
                                    Mode::Type
                                });
                            }
                            if ui
                                .add_enabled(self.text.is_empty(), egui::Button::new("Quick"))
                                .clicked()
                            {
                                self.mode(Mode::Quick);
                            }
                            if ui.button("Write").clicked() {
                                self.mode(Mode::Type);
                            }
                            if ui.button("Close").clicked() {
                                close = true;
                            }
                        });
                    }
                    Mode::Quick => {
                        let card = self.history.iter().any(|m| {
                            Some(&m.id) == self.reply_target.as_ref()
                                && matches!(m.payload, Payload::Share(_))
                        });
                        let list = phrases(card, self.reply_target.is_some());
                        self.panel.cursor = navigate(self.panel.cursor, 1, list.len(), 0, dy);
                        for (i, p) in list.iter().enumerate() {
                            if tapped(ui, i, p, ui.available_width(), self.panel.cursor)
                                || enter && i == self.panel.cursor
                            {
                                self.text = p.to_string();
                                self.mode(Mode::Confirm);
                                break;
                            }
                        }
                    }
                    Mode::Type => {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.text)
                                .hint_text("Message")
                                .char_limit(1000)
                                .desired_width(f32::INFINITY),
                        );
                        self.panel.cursor = navigate(self.panel.cursor, 8, KEYS.len() + 1, dx, dy);
                        let width = (ui.available_width() - 7. * ui.spacing().item_spacing.x) / 8.;
                        for row in 0..4 {
                            ui.horizontal(|ui| {
                                for i in row * 8..row * 8 + 8 {
                                    let ch = KEYS[i];
                                    let label = match ch {
                                        ' ' => "␣".into(),
                                        '⌫' => "←".into(),
                                        _ => ch.to_string(),
                                    };
                                    if tapped(ui, i, &label, width, self.panel.cursor)
                                        || enter && i == self.panel.cursor
                                    {
                                        if ch == '⌫' {
                                            self.text.pop();
                                        } else if self.text.chars().count() < 1000 {
                                            self.text.push(ch);
                                        }
                                    }
                                }
                            });
                        }
                        if (tapped(
                            ui,
                            32,
                            "Review message",
                            ui.available_width(),
                            self.panel.cursor,
                        ) || enter && self.panel.cursor == 32
                            || press(Key::F9))
                            && !self.text.trim().is_empty()
                        {
                            self.mode(Mode::Confirm);
                        }
                    }
                    Mode::Confirm => {
                        ui.add(egui::Label::new(&self.text).truncate());
                        self.panel.cursor = navigate(self.panel.cursor, 1, 3, dx, dy);
                        ui.horizontal(|ui| {
                            for (i, label) in ["Send", "Edit", "Discard"].iter().enumerate() {
                                if tapped(
                                    ui,
                                    i,
                                    label,
                                    (size.x.min(470.) - 24.) / 3.,
                                    self.panel.cursor,
                                ) || enter && i == self.panel.cursor
                                {
                                    if i == 0 {
                                        let text = self.text.trim().to_owned();
                                        let payload = match self.reply_target.clone() {
                                            Some(to) => Payload::Reply { to, text },
                                            None => Payload::Text(text),
                                        };
                                        if let Err(e) = c.send_chat(peer.into(), payload) {
                                            self.status = e.to_string();
                                            break;
                                        }
                                        self.status = "Queued".into();
                                        self.next_history = Instant::now();
                                        self.panel.selected = None;
                                    }
                                    if i == 1 {
                                        self.mode(Mode::Type);
                                    } else {
                                        self.text.clear();
                                        self.reply_target = None;
                                        self.mode(Mode::History);
                                    }
                                    break;
                                }
                            }
                        });
                    }
                }
                self.panel.just_opened = false;
                if !self.status.is_empty() {
                    ui.add(egui::Label::new(&self.status).truncate());
                }
            });
        if close {
            self.peer = None;
        }
    }
}

#[test]
fn keyboard_and_shortcuts_reach_each_action() {
    for col in 0..8 {
        assert_eq!(navigate(24 + col, 8, 33, 0, 1), 32);
    }
    assert_eq!(navigate(0, 8, 33, -1, 0), 0);
    assert_ne!(phrases(true, true), phrases(false, true));
    assert_ne!(phrases(false, false), phrases(false, true));
}

#[test]
fn selecting_a_phrase_only_prepares_a_draft() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let c = Controller::start(buddy_net::social::Store::at(tmp.path().join("social")))?;
    let ctx = egui::Context::default();
    let mut chat = ChatUi {
        inline: true,
        ..ChatUi::default()
    };
    chat.open("fixture".into(), "Example".into());
    let mut step = |key| {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280., 800.),
            )),
            ..Default::default()
        };
        for pressed in [true, false] {
            raw.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Default::default(),
            });
        }
        let _ = ctx.run(raw, |ctx| {
            chat.conversation(ctx, &c, "fixture", "Example", &Theme::default(), &[])
        });
        (
            chat.panel.mode == Mode::Confirm,
            chat.text.clone(),
            chat.status.clone(),
        )
    };
    step(Key::F9);
    step(Key::ArrowDown);
    assert_eq!(
        step(Key::Enter),
        (true, phrases(false, false)[1].into(), String::new())
    );
    assert!(!step(Key::Escape).0);
    Ok(())
}
