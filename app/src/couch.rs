//! Single-window conversations use the existing cards, chat queue and verified downloads.
use super::*;
use buddy_widgets::keyboard;
use egui::Key;
#[derive(Default)]
pub(super) struct Panel {
    pub(super) selected: Option<String>,
    mode: Mode,

    cursor: usize,
    pub(super) open_card: bool,
    just_opened: bool,
    keyboard_entry:bool,
    chip: Option<usize>,
    choices: [String; 3],
}
#[derive(Default, PartialEq, Eq)]
enum Mode {
    #[default]
    History,
    Type,
    Confirm,
}
impl Panel {
    pub(super) fn in_history(&self) -> bool {
        self.mode == Mode::History && self.chip.is_none()
    }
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
fn navigate(at: usize, cols: usize, len: usize, dx: isize, dy: isize) -> usize {
    at.saturating_add_signed(dx + dy * cols as isize)
        .min(len.saturating_sub(1))
}
fn invitation(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    text.starts_with("ready when")
        || text.ends_with('?')
            && ["ready", "go ", "run", "play", "one more", "again", "free"]
                .iter()
                .any(|word| text.contains(word))
}
fn suggestions(message: Option<&Message>, game: &str, now: u64, quoted: bool) -> [String; 3] {
    use Direction::*;
    let age = message.map_or(u64::MAX, |m| now.saturating_sub(m.created));
    if !quoted && age >= 6 * 3600 {
        let invite = if game.is_empty() || game.chars().count() > 22 {
            "Up for a run?".into()
        } else {
            format!("Go {game}?")
        };
        return [invite, "Free later?".into(), "Hey!".into()];
    }
    let Some(m) = message else {
        return ["Up for a run?", "Free later?", "Hey!"].map(String::from);
    };
    match (&m.payload, m.direction) {
        (Payload::Share(card), Incoming) if is_build(&card.format) => {
            ["Looks fun!", "I'll try it!", "Any tips?"]
        }
        (Payload::Share(card), Outgoing) if is_build(&card.format) => {
            ["Try this!", "Thoughts?", "Let's test it!"]
        }
        (Payload::Share(_), Outgoing) => ["Thoughts?", "Check the end!", "One more?"],
        (Payload::Share(_), Incoming) if age < 1800 => ["Good game!", "One more?", "Nice build!"],
        (Payload::Share(_), Incoming) => ["Nice run!", "Any tips?", "Try together?"],
        (Payload::Text(t) | Payload::Reply { text: t, .. }, Incoming) if invitation(t) => {
            ["I'm in!", "Back in 5", "Later?"]
        }
        _ => ["Good game!", "One more?", "Back in 5"],
    }
    .map(String::from)
}

impl ChatUi {
    pub(crate) fn typing(&self) -> bool {
        self.modal() && self.panel.mode == Mode::Type
    }
    pub(super) fn reserve(&self) -> f32 {
        if !self.inline {
            return COMPOSER_HEIGHT
                + 16.
                + if self.downloading || !self.status.is_empty() {
                    24.
                } else {
                    0.
                };
        }
        let height = match self.panel.mode {
            Mode::Type => 104.,
            Mode::Confirm => 103.,
            Mode::History if !self.gamepad => COMPOSER_HEIGHT + 16.,
            Mode::History => 104.,
        };
        height + if self.status.is_empty() { 0. } else { 24. }
    }
    pub fn modal(&self) -> bool {
        self.inline && self.peer.is_some() && !self.profile_settings
    }
    pub fn offering(&self) -> bool {
        (self.offer.is_some() && !(self.notification_chat && self.peer.is_some()))
            || self.preview.is_some()
    }
    fn mode(&mut self, mode: Mode) {
        self.panel.just_opened = true;
        self.panel.chip = None;

        self.panel.keyboard_entry=mode==Mode::Type;
        self.panel.mode = mode;
        self.panel.cursor = 0;
    }
    fn suggestions(&self) -> [String; 3] {
        let quoted = self
            .reply_target
            .as_ref()
            .and_then(|id| self.history.iter().find(|m| &m.id == id));
        suggestions(
            quoted.or_else(|| self.history.last()),
            &self.active_game,
            buddy_net::invites::now(),
            quoted.is_some(),
        )
    }
    fn focus_replies(&mut self) {
        if !self.gamepad {
            self.reply_focus = true;
        } else if self.text.is_empty() {
            self.panel.choices = self.suggestions();
            self.panel.chip = Some(0);
        } else {
            self.mode(Mode::Type);
        }
    }
    fn discard_draft(&mut self) {
        self.text.clear();
        self.reply_target = None;
        self.reply_focus = false;
        self.status.clear();
        self.mode(Mode::History);
    }
    fn send_draft(&mut self, c: &Controller, peer: &str) {
        let text = self.text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let payload = match self.reply_target.clone() {
            Some(to) => Payload::Reply { to, text },
            None => Payload::Text(text),
        };
        if let Err(e) = c.send_chat(peer.into(), payload) {
            self.status = e.to_string();
            return;
        }
        self.status = "Queued".into();
        self.next_history = Instant::now();
        self.panel.selected = None;
        self.text.clear();
        self.reply_target = None;
        self.mode(Mode::History);
    }
    fn composer(&mut self, ui: &mut egui::Ui, c: &Controller, peer: &str) {
        let id = egui::Id::new(("buddy-message", peer));
        let focused = ui.memory(|m| m.has_focus(id));
        if !focused
            && ui.input(|i| {
                i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Paste(_)))
            })
        {
            ui.memory_mut(|m| m.request_focus(id));
        }
        let gate=keyboard::before_field(ui.ctx(),id,&mut self.text,false);
        let field = message_field(ui, id, &mut self.text, ui.available_width(), false);
        let osk=keyboard::after_field(ui,&field,&self.text,keyboard::Config::text(1000).with_submit("Review"),gate);
        if osk.active {if self.gamepad{self.mode(Mode::Type);}}
        else if osk.outcome==Some(keyboard::CloseReason::Done) && !self.text.trim().is_empty(){self.mode(Mode::Confirm);}
        else if osk.outcome.is_none() && focused && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            self.send_draft(c, peer);
            field.request_focus();
        } else if std::mem::take(&mut self.reply_focus) {
            field.request_focus();
        }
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
        if !self.gamepad {
            self.panel.chip = None;
        }
        let editing =
            !self.gamepad && ctx.memory(|m| m.has_focus(egui::Id::new(("buddy-message", peer))));
        let press = |key| ctx.input(|i| i.key_pressed(key));
        let dy = press(Key::ArrowDown) as isize - press(Key::ArrowUp) as isize;
        let dx = press(Key::ArrowRight) as isize - press(Key::ArrowLeft) as isize;
        let accept = ctx.input(|i| {
            i.events.iter().any(|e| {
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
        let mut close = false;
        // The pad cursor owns actions. Native button focus must not also send on Enter.
        if !editing && self.panel.mode != Mode::Type {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        self.panel.open_card = false;
        if editing && !(self.text.is_empty() && press(Key::ArrowUp)) {
            // TextEdit owns arrows, Escape and Enter while composing.
        } else if press(Key::Escape) {
            match self.panel.mode {
                Mode::History if self.panel.chip.is_some() => self.panel.chip = None,
                Mode::History if self.reply_target.is_some() => self.reply_target = None,
                Mode::History => close = true,
                Mode::Confirm => self.discard_draft(),
                Mode::Type => {
                    keyboard::cancel(ctx);
                    self.mode(Mode::History);
                }
            }
        } else if let Some(at) = self.panel.chip {
            if dy < 0 {
                self.panel.chip = None;
            } else if dy>0 {
                self.mode(Mode::Type);
            } else if press(Key::F9) || press(Key::F8) {
                if press(Key::F8) {
                    self.reply_target = self.panel.selected.clone();
                }
                self.focus_replies();
            } else if accept {
                self.text = self.panel.choices[at].clone();
                self.mode(Mode::Confirm);
            } else {
                self.panel.chip = Some(navigate(at, 1, 3, dx, 0));
            }
        } else if self.panel.mode == Mode::History {
            if editing {
                ctx.memory_mut(|m| m.stop_text_input());
            }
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
                    let t = self.at.entry(m.id.clone()).or_insert(end);
                    *t = t.saturating_add_signed(dx as i32 * 5000).min(end);
                    self.panel.open_card =
                        accept && can_view(installed, m.direction, card, self.downloading);
                }
            }
            if press(Key::F8) {
                self.reply_target = self.panel.selected.clone();
            }
            if press(Key::F9) || press(Key::F8) || (dy > 0 && at + 1 >= self.history.len()) {
                self.focus_replies();
            } else if accept && !self.panel.open_card {
                if self.gamepad {
                    self.mode(Mode::Type);
                } else {
                    self.reply_focus = true;
                }
            }
        }
        let dismissed =
            crate::social_ui::drawer::panel(ctx, theme, "buddy-conversation", self.gamepad, |ui| {
                ui.set_height((ctx.content_rect().height() - 88.).clamp(280., 470.));
                close |= crate::social_ui::drawer::header(ui, theme, true, self.gamepad, |ui| {
                    self.profile_settings |= self.profile.paint(ui, theme, false);
                });
                self.contents(ui, c, peer, name, theme, installed);
                ui.separator();
                if let Some(to) = self.reply_target.as_ref() {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!(
                                "Reply · {}",
                                cards::quote(&self.history, to)
                            ))
                            .weak(),
                        )
                        .truncate(),
                    );
                }
                let tapped = |ui: &mut egui::Ui, i: usize, label: &str, w: f32, cursor: usize| {
                    ui.add_sized([w, 32.], egui::Button::new(label).selected(cursor == i))
                        .clicked()
                };
                // Only keys that were pressed in this mode may confirm a choice.
                let enter = accept && !self.panel.just_opened;
                match self.panel.mode {
                    Mode::History if !self.gamepad => self.composer(ui, c, peer),
                    Mode::History | Mode::Type => {
                        let typing=self.panel.mode==Mode::Type;
                        if self.text.is_empty() {
                            if self.panel.chip.is_none() && !typing {
                                self.panel.choices = self.suggestions();
                            }
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.;
                                let w = (ui.available_width() - 20.) / 3.;
                                for i in 0..3 {
                                    if crate::social_ui::drawer::action(
                                        ui,
                                        &self.panel.choices[i],
                                        w,
                                        Some(self.panel.chip == Some(i)),
                                    ) && !typing {
                                        self.text = self.panel.choices[i].clone();
                                        self.mode(Mode::Confirm);
                                    }
                                }
                            });
                        } else {
                            ui.add(egui::Label::new("Draft · Review before sending").truncate());
                            ui.add_space(16.);
                        }
                        // Same composer position and reserve whether the
                        // foreground keyboard is open or closed.
                        let id=egui::Id::new(("buddy-message",peer));
                        let gate=keyboard::before_field(ctx,id,&mut self.text,typing&&std::mem::take(&mut self.panel.keyboard_entry));
                        let field=message_field(ui,id,&mut self.text,ui.available_width(),false);
                        let osk=keyboard::after_field(ui,&field,&self.text,keyboard::Config::text(1000).with_submit("Review"),gate);
                        if osk.active {
                            if !typing {self.mode(Mode::Type);}
                        } else if let Some(outcome)=osk.outcome {
                            match outcome {
                                keyboard::CloseReason::Done if !self.text.trim().is_empty()=>self.mode(Mode::Confirm),
                                _=>{self.mode(Mode::History);self.reply_focus=true;}
                            }
                        } else if typing&&!keyboard::is_open(ctx) {
                            // A physical editor session never creates an OSK.
                            self.mode(Mode::History);
                            self.reply_focus=true;
                        }
                    }
                    Mode::Confirm => {
                        ui.vertical_centered(|ui| ui.add(egui::Label::new(&self.text).truncate()));
                        self.panel.cursor = navigate(self.panel.cursor, 1, 3, dx, dy);
                        ui.horizontal(|ui| {
                            let width = ui.available_width();
                            for (i, label) in ["Send", "Edit", "Discard"].iter().enumerate() {
                                if tapped(
                                    ui,
                                    i,
                                    label,
                                    (width - 2. * ui.spacing().item_spacing.x) / 3.,
                                    self.panel.cursor,
                                ) || enter && i == self.panel.cursor
                                {
                                    if i == 0 {
                                        self.send_draft(c, peer);
                                    } else if i == 1 {
                                        self.mode(Mode::Type);
                                    } else {
                                        self.discard_draft();
                                    }
                                    break;
                                }
                            }
                        });
                    }
                }
                self.panel.just_opened = false;
                if !self.status.is_empty() {
                    ui.vertical_centered(|ui| ui.add(egui::Label::new(&self.status).truncate()));
                }
            });
        if close || dismissed {
            keyboard::cancel(ctx);
            self.profile_settings = false;
            self.peer = None;
        }
    }
}

#[test]
fn keyboard_and_shortcuts_reach_each_action() {
    assert_eq!(navigate(0, 1, 3, -1, 0), 0);
    assert_eq!(navigate(2, 1, 3, 1, 0), 2);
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
        gamepad: true,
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
    step(Key::ArrowDown);
    step(Key::ArrowRight);
    assert_eq!(
        step(Key::Enter),
        (true, "Free later?".to_string(), String::new())
    );
    step(Key::ArrowRight);
    step(Key::ArrowRight);
    assert_eq!(step(Key::Enter), (false, String::new(), String::new()));
    step(Key::F9);
    step(Key::ArrowRight);
    assert_eq!(
        step(Key::Enter),
        (true, "Free later?".into(), String::new())
    );
    assert_eq!(step(Key::Escape), (false, String::new(), String::new()));
    assert!(chat.panel.mode == Mode::History);
    assert!(chat.modal());
    Ok(())
}

#[test]
fn context_uses_direction_age_and_the_active_game() {
    let mut m: Message = serde_json::from_value(serde_json::json!({
        "id":"a","peer":"fixture","created":100,"delivered":true,"direction":"Incoming",
        "payload":{"Share":{"plugin_id":"test","format":"replay","title":"Run","stats":[],
        "recording_ref":"a","size_bytes":1,"blake3":"0"}}
    }))
    .unwrap();
    let replies = |m: &Message, age: u64| suggestions(Some(m), "Ravenswatch", 100 + age, false);
    assert_eq!(replies(&m, 2)[0], "Good game!");
    assert_eq!(replies(&m, 1800)[0], "Nice run!");
    assert_eq!(replies(&m, 21600)[0], "Go Ravenswatch?");
    assert_eq!(suggestions(Some(&m), "", 99999, true)[0], "Nice run!");
    m.direction = Direction::Outgoing;
    assert_eq!(replies(&m, 1)[0], "Thoughts?");
    if let Payload::Share(card) = &mut m.payload {
        card.format = "buddybuild-v1".into();
    }
    assert_eq!(replies(&m, 1)[0], "Try this!");
    m.direction = Direction::Incoming;
    assert_eq!(replies(&m, 1)[0], "Looks fun!");
    m.payload = Payload::Text("One more?".into());
    assert_eq!(replies(&m, 1)[0], "I'm in!");
    assert_eq!(suggestions(None, "Hades II", 0, false)[0], "Go Hades II?");
}

#[test]
fn switching_input_preserves_drafts_and_keyboard_submit_checks_the_recipient() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let c = Controller::start(buddy_net::social::Store::at(tmp.path().join("social")))?;
    let ctx = egui::Context::default();
    let mut chat = ChatUi {
        inline: true,
        ..ChatUi::default()
    };
    chat.open("fixture".into(), "Example".into());
    let step = |chat: &mut ChatUi, events| {
        let raw = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280., 800.),
            )),
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| {
            chat.conversation(ctx, &c, "fixture", "Example", &Theme::default(), &[])
        });
    };
    step(&mut chat, vec![]);
    step(&mut chat, vec![egui::Event::Text("Hello".into())]);
    assert_eq!(chat.text, "Hello");
    chat.gamepad = true;
    step(&mut chat, vec![]);
    assert_eq!(chat.text, "Hello");
    chat.gamepad = false;
    step(&mut chat, vec![egui::Event::Text("!".into())]);
    assert_eq!(chat.text, "Hello!");
    step(
        &mut chat,
        vec![egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    assert_eq!(chat.status, "Not a confirmed friend");
    assert_eq!(chat.text, "Hello!");
    Ok(())
}

#[test]
fn shared_keyboard_edits_before_review_without_sending() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let c = Controller::start(buddy_net::social::Store::at(tmp.path().join("social")))?;
    for size in [egui::vec2(1280., 800.), egui::vec2(720., 412.)] {
        let ctx = egui::Context::default();
        let mut chat = ChatUi {
            inline: true,
            gamepad: true,
            ..Default::default()
        };
        chat.open("fixture".into(), "Example".into());
        chat.text = "Hi".into();
        let frame = |chat: &mut ChatUi, key: Option<Key>| {
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            if let Some(key) = key {
                for pressed in [true, false] {
                    raw.events.push(egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: Default::default(),
                    });
                }
            }
            keyboard::capture_raw(&ctx,&mut raw,keyboard::Input{mode:if chat.gamepad {keyboard::Mode::Gamepad}else{keyboard::Mode::Keyboard},..Default::default()});
            ctx.run(raw, |ctx| {
                chat.conversation(ctx, &c, "fixture", "Example", &Theme::default(), &[])
            })
        };
        let _ = frame(&mut chat, None);
        let _ = frame(&mut chat, Some(Key::Enter));
        assert!(chat.typing());
        assert_eq!(chat.text, "Hi");
        let _ = frame(&mut chat, None);
        let out = frame(&mut chat, None);
        for label in ["q", "·", "←", "→", "Review"] {
            assert!(out.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(t)
                if t.galley.text()==label && s.clip_rect.contains_rect(t.galley.rect.translate(t.pos.to_vec2())))),
                "Missing or clipped {label} at {size:?}");
        }
        for key in [Key::ArrowRight, Key::F9, Key::Enter] {
            let _ = frame(&mut chat, Some(key));
        }
        assert_eq!(chat.text, "Hi"); // transactional while the overlay is open
        let _ = frame(&mut chat, Some(Key::F8));
        for key in [Key::ArrowLeft,Key::ArrowUp,Key::ArrowUp,Key::ArrowLeft,Key::Enter] {
            let _ = frame(&mut chat, Some(key));
        }
        let _ = frame(&mut chat,None);
        assert!(chat.panel.mode==Mode::Confirm);
        assert!(chat.status.is_empty());
        assert_eq!(chat.text,"Hi");
        let _ = frame(&mut chat,Some(Key::ArrowRight));
        let _ = frame(&mut chat,Some(Key::Enter));
        assert!(chat.typing());
        let _ = frame(&mut chat,None);
        let _ = frame(&mut chat,Some(Key::Enter)); // q
        assert_eq!(chat.text,"Hi");
        let _ = frame(&mut chat,Some(Key::Escape));
        assert!(chat.panel.in_history());
        assert_eq!(chat.text,"Hiq"); // chat preserves typed draft, no send
        let _ = frame(&mut chat,Some(Key::Enter));
        let _ = frame(&mut chat,None);
        let _ = frame(&mut chat,Some(Key::Enter)); // append q
        chat.gamepad=false;
        let _ = frame(&mut chat,Some(Key::ArrowLeft)); // switch to ordinary editor
        assert!(chat.panel.in_history());
        assert_eq!(chat.text,"Hiqq");
        assert!(chat.status.is_empty());
    }
    Ok(())
}
