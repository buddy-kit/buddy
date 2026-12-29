use super::*;
use egui::{
    Align2, Color32, Context, FontId, Key, Rect, RichText, Sense, Stroke, TextStyle, Ui, vec2,
};

#[derive(Default, PartialEq, Eq)]
enum Page {
    #[default]
    List,
    Invite,
    Settings,
    Contact(String),
    Confirm(String),
}

#[derive(Default)]
pub(super) struct Drawer {
    pub(super) open: bool,
    pub(super) returning: bool,
    page: Page,
    // Preserve identity when presence reorders the list.
    selected: [Option<String>; 2],
}

pub(crate) fn panel(ctx: &Context, theme: &Theme, id: &'static str) -> egui::Modal {
    let modal = egui::Modal::new(egui::Id::new(id));
    let area =
        egui::Modal::default_area(egui::Id::new(id)).anchor(Align2::LEFT_BOTTOM, vec2(0., -42.));
    modal
        .area(area)
        .backdrop_color(Color32::from_black_alpha(78))
        .frame(
            theme
                .social_frame(&ctx.style())
                .inner_margin(16)
                .corner_radius(egui::CornerRadius {
                    ne: 12,
                    ..Default::default()
                }),
        )
}

pub(crate) fn width(ctx: &Context) -> f32 {
    (ctx.content_rect().width() - 36.).clamp(220., 410.)
}

pub(crate) fn back(ui: &mut Ui) -> bool {
    let r = ui
        .add_sized([40., 38.], egui::Button::new(""))
        .on_hover_text("Back");
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, r.enabled(), "Back"));
    let c = r.rect.center();
    let stroke = Stroke::new(1.8_f32, ui.visuals().hyperlink_color);
    let p = ui.painter();
    p.line_segment([c + vec2(-9., 0.), c + vec2(9., 0.)], stroke);
    p.add(egui::Shape::line(
        vec![c + vec2(-2., -7.), c + vec2(-9., 0.), c + vec2(-2., 7.)],
        stroke,
    ));
    r.clicked()
}

pub(crate) fn title(ui: &mut Ui) {
    let gold = ui.visuals().hyperlink_color;
    let (r, _) = ui.allocate_exact_size(vec2(31., 38.), Sense::hover());
    people_icon(ui.painter(), r.center(), gold, 1.9);
    ui.heading(RichText::new("Social").size(28.).color(gold));
}

struct Entry {
    id: String,
    name: String,
    status: &'static str,
    count: usize,
}

const GEAR: &str = ":gear";
const ADD: &str = ":add";
const LOCAL: &str = ":local";

fn move_to<'a>(ids: &[&'a str], current: Option<&str>, step: isize) -> &'a str {
    let index = ids.iter().position(|v| Some(*v) == current).unwrap_or(1);
    ids[index.saturating_add_signed(step).min(ids.len() - 1)]
}

impl Social {
    pub fn active(&self) -> bool {
        self.drawer.open || self.auto_open
    }
    pub fn roster_active(&self) -> bool {
        self.active() && self.drawer.page == Page::List
    }
    pub fn toggle(&mut self) {
        self.auto_open = false;
        self.drawer.page = Page::List;
        self.drawer.open = !self.drawer.open;
        self.error.clear();
    }
    pub fn guide(&self, pad: Option<&'static str>) -> &'static str {
        if self.chat.modal() {
            return self
                .chat
                .hint
                .unwrap_or("F8  Reply     F9  Quick replies     Esc  Back");
        }
        if self.roster_active() {
            return match pad {
                Some("×  Select     ○  Back") => {
                    "D-pad Browse    □ Options    × Open    ○ Close"
                }
                Some("B  Select     A  Back") => "D-pad Browse    Y Options    B Open    A Close",
                Some(_) => "D-pad Browse    X Options    A Open    B Close",
                None => "D-pad Browse    F8 Options    Enter Open    Esc Close",
            };
        }
        pad.unwrap_or("Enter  Select     Esc  Back")
    }
    fn enter_page(&mut self, page: Page) {
        self.error.clear();
        self.drawer.page = page;
        self.profile_open = false;
    }
    pub(super) fn drawer_ui(&mut self, ctx: &Context, theme: &Theme, mode: NetworkMode) -> bool {
        if self.chat.modal() || self.chat.offering() {
            return false;
        }
        if std::mem::take(&mut self.auto_open) {
            self.drawer.open = true;
            self.enter_page(Page::List);
        }
        if !self.drawer.open {
            return false;
        }
        if std::mem::take(&mut self.drawer.returning) {
            return false;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            if let Page::Confirm(id) = &self.drawer.page {
                self.enter_page(Page::Contact(id.clone()));
            } else if self.drawer.page == Page::List {
                self.toggle();
            } else {
                self.enter_page(Page::List);
            }
            ctx.memory_mut(|m| m.stop_text_input());
            ctx.request_repaint();
            return false;
        }
        // Roster navigation has its own cursor. Never let a stale native focus
        // activate a second button on the same confirmation.
        if self.drawer.page == Page::List {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        let mut network = false;
        let result = panel(ctx, theme, "buddy-social-drawer").show(ctx, |ui| {
            theme.apply_social(ui);
            ui.set_width(width(ctx));
            let max_h = (ctx.content_rect().height() - 88.).max(156.);
            let list = self.drawer.page == Page::List;
            let index = self.tab as usize;
            ui.horizontal(|ui| {
                if !list && back(ui) {
                    self.enter_page(Page::List);
                }
                let gold = ui.visuals().hyperlink_color;
                title(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let selected = list && self.drawer.selected[index].as_deref() == Some(GEAR);
                    let gear = mini_icon(ui, "gear", selected).on_hover_text("Social settings");
                    if gear.clicked() {
                        self.enter_page(Page::Settings);
                    }
                    if selected {
                        ui.painter().rect_stroke(
                            gear.rect,
                            5.,
                            Stroke::new(2_f32, gold),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let label = if self.cached_name.is_empty() {
                        "Buddy player"
                    } else {
                        &self.cached_name
                    };
                    let font = TextStyle::Heading.resolve(ui.style());
                    let state = if mode == NetworkMode::Disabled {
                        "Offline"
                    } else if self.last_invisible {
                        "Invisible"
                    } else {
                        "Online"
                    };
                    let label_w = ui
                        .painter()
                        .layout_no_wrap(
                            label.to_owned(),
                            FontId::new(20., font.family.clone()),
                            gold,
                        )
                        .size()
                        .x;
                    let width = label_w.clamp(72., (ui.available_width() - 50.).clamp(72., 155.));
                    let (r, _) = ui.allocate_exact_size(vec2(width, 42.), Sense::hover());
                    let p = ui.painter().with_clip_rect(r);
                    p.text(
                        r.left_top(),
                        Align2::LEFT_TOP,
                        label,
                        FontId::new(20., font.family),
                        ui.visuals().text_color(),
                    );
                    p.text(
                        r.left_bottom(),
                        Align2::LEFT_BOTTOM,
                        state,
                        FontId::proportional(14.),
                        ui.visuals().weak_text_color(),
                    );
                    if let Some(t) = &self.steam_avatar {
                        ui.add(egui::Image::new((t.id(), vec2(36., 36.))).corner_radius(5));
                    } else {
                        avatar_sized(ui, label, 34.);
                    }
                });
            });
            ui.separator();
            if list {
                network = self.list(ui, mode, max_h);
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("social-action")
                    .max_height((max_h - 65.).max(80.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        match &self.drawer.page {
                            Page::List => {}
                            Page::Invite => self.add_contents(ui),
                            Page::Settings => network = self.preferences(ui, mode),
                            Page::Contact(id) | Page::Confirm(id) => {
                                let id = id.clone();
                                self.details(ui, id);
                            }
                        }
                        super::super::follow_focus(ui);
                    });
            }
            if !self.error.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(&self.error).color(Color32::LIGHT_RED))
                        .truncate(),
                )
                .on_hover_text(&self.error);
            }
        });
        if result.backdrop_response.clicked() {
            self.toggle();
        }
        if network {
            self.enter_page(Page::Settings);
        }
        network
    }
    fn list(&mut self, ui: &mut Ui, mode: NetworkMode, max_h: f32) -> bool {
        let friends = self
            .friends
            .as_ref()
            .map(Controller::snapshot)
            .unwrap_or_default();
        let devices = self
            .devices
            .as_ref()
            .map(DeviceController::snapshot)
            .unwrap_or_default();
        if !devices.name.is_empty() {
            self.local_name.clone_from(&devices.name);
        }
        let mut change = false;
        let (left, right) = self.shoulders.unwrap_or(("PgUp", "PgDn"));
        let accent = ui.visuals().hyperlink_color;
        ui.horizontal(|ui| {
            let width = ((ui.available_width() - 104.) / 2.).max(60.);
            for (i, key) in [left, right].iter().enumerate() {
                if i == 0 {
                    change |= ui
                        .add_sized([40., 30.], egui::Button::new(RichText::new(*key).size(14.)))
                        .clicked();
                }
                let tab = if i == 0 { Tab::Friends } else { Tab::Devices };
                let title = if i == 0 {
                    format!("Friends {}", friends.friends.len())
                } else {
                    format!("Devices {}", devices.peers.len() + 1)
                };
                let active = self.tab == tab;
                let b = ui.add_sized(
                    [width, 44.],
                    egui::Button::new(RichText::new(title).size(20.).color(if active {
                        accent
                    } else {
                        ui.visuals().text_color()
                    }))
                    .selected(active)
                    .frame_when_inactive(false),
                );
                if active {
                    ui.painter().hline(
                        b.rect.shrink(8.).x_range(),
                        b.rect.bottom(),
                        Stroke::new(2_f32, accent),
                    );
                }
                change |= b.clicked() && !active;
                if i == 1 {
                    change |= ui
                        .add_sized([40., 30.], egui::Button::new(RichText::new(*key).size(14.)))
                        .clicked();
                }
            }
        });
        let ctx = ui.ctx().clone();
        let press = |k| ctx.input(|i| i.key_pressed(k));
        if change
            || press(Key::PageUp)
            || press(Key::PageDown)
            || press(Key::ArrowLeft)
            || press(Key::ArrowRight)
        {
            self.tab = if self.tab == Tab::Friends {
                Tab::Devices
            } else {
                Tab::Friends
            };
        }
        let people = self.tab == Tab::Friends;
        let idx = self.tab as usize;
        let mut rows = Vec::new();
        if people {
            for (id, f) in &friends.friends {
                rows.push(Entry {
                    id: id.clone(),
                    name: f.name.clone(),
                    status: if friends.online.contains(id) {
                        "Online"
                    } else {
                        "Offline"
                    },
                    count: self.chat.unread_for(id),
                });
            }
            rows.sort_by_key(|r| (r.status != "Online", r.name.to_lowercase()));
            if let Some(req) = friends.incoming {
                rows.insert(
                    0,
                    Entry {
                        id: req.id,
                        name: req.name,
                        status: "Friend request",
                        count: 0,
                    },
                );
            }
        } else {
            rows.push(Entry {
                id: LOCAL.into(),
                name: self.local_name.clone(),
                status: "This device",
                count: 0,
            });
            if let Some(req) = devices.pending {
                rows.push(Entry {
                    id: req.id,
                    name: req.name,
                    status: "Pair request",
                    count: 0,
                });
            }
            rows.extend(devices.peers.into_iter().map(|(id, name)| Entry {
                id,
                name,
                status: "Paired",
                count: 0,
            }));
        }
        let mut ids = vec![GEAR];
        ids.extend(rows.iter().map(|r| r.id.as_str()));
        ids.push(ADD);
        let step = press(Key::ArrowDown) as isize - press(Key::ArrowUp) as isize;
        let selected = move_to(&ids, self.drawer.selected[idx].as_deref(), step);
        self.drawer.selected[idx] = Some(selected.into());
        let accept = press(Key::Enter);
        let mut action = None;
        let mut network = false;
        let limit = (max_h - 148.).max(84.);
        egui::ScrollArea::vertical()
            .id_salt(("contacts", idx))
            .max_height(limit)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if rows.is_empty() {
                    ui.add_space(10.);
                    ui.weak(if mode == NetworkMode::Disabled {
                        "Offline"
                    } else if self.friends.is_none() {
                        "Connecting…"
                    } else {
                        "No friends yet"
                    });
                }
                for item in &rows {
                    let active = selected == item.id;
                    let r = row(ui, item, active, people);
                    if active && (step != 0 || change) {
                        r.scroll_to_me(None);
                    }
                    if r.clicked() || (active && accept) {
                        action = Some(item);
                    } else if item.id != LOCAL
                        && (r.secondary_clicked() || (active && press(Key::F8)))
                    {
                        self.drawer.selected[idx] = Some(item.id.clone());
                        self.enter_page(Page::Contact(item.id.clone()));
                    }
                }
            });
        let label = if mode == NetworkMode::Disabled {
            "Networking"
        } else if people {
            "+  Add friend"
        } else {
            "+  Add device"
        };
        let add = ui.add_sized(
            [ui.available_width(), 42.],
            egui::Button::new(RichText::new(label).size(21.).color(accent))
                .frame_when_inactive(false)
                .selected(selected == ADD),
        );
        if selected == ADD {
            outline(ui, add.rect);
        }
        if add.clicked() || (accept && selected == ADD) {
            if mode == NetworkMode::Disabled {
                network = true;
            } else {
                self.enter_page(Page::Invite);
                self.add_focus = true;
                self.publish_if_needed();
            }
        } else if selected == GEAR && accept {
            self.enter_page(Page::Settings);
        } else if let Some(item) = action {
            self.drawer.selected[idx] = Some(item.id.clone());
            if item.id == LOCAL {
                network = true;
            } else if people && !item.status.ends_with("request") {
                self.chat.inline = !ui.input(|i| i.modifiers.shift);
                self.chat.open(item.id.clone(), item.name.clone());
                self.drawer.open = false;
            } else {
                self.enter_page(Page::Contact(item.id.clone()));
            }
        }
        network
    }

    fn details(&mut self, ui: &mut Ui, id: String) {
        let people = self.tab == Tab::Friends;
        let s = self
            .friends
            .as_ref()
            .map(Controller::snapshot)
            .unwrap_or_default();
        let devices = self
            .devices
            .as_ref()
            .map(DeviceController::snapshot)
            .unwrap_or_default();
        let friend_req = s.incoming.filter(|r| people && r.id == id);
        let device_req = devices.pending.filter(|r| !people && r.id == id);
        let name = if people {
            friend_req
                .as_ref()
                .map(|r| &r.name)
                .or_else(|| s.friends.get(&id).map(|p| &p.name))
        } else {
            device_req
                .as_ref()
                .map(|r| &r.name)
                .or_else(|| devices.peers.get(&id))
        };
        let Some(name) = name else {
            self.enter_page(Page::List);
            return;
        };
        ui.add(egui::Label::new(RichText::new(name).heading()).truncate());
        let incoming = friend_req.is_some() || device_req.is_some();
        let confirm = matches!(self.drawer.page, Page::Confirm(_));
        if device_req.is_some() {
            ui.label(
                "Pair only your own devices. They can see friends, read runs and change settings.",
            );
        } else if friend_req.is_some() {
            ui.label("Friend request");
        } else if confirm {
            ui.label(if people {
                "Remove this friend?"
            } else {
                "Revoke access to your devices and runs?"
            });
        }
        let mut choice = None;
        ui.horizontal(|ui| {
            let back = ui.button(if incoming { "Decline" } else { "Back" });
            if ui.ctx().memory(|m| m.focused().is_none()) {
                back.request_focus();
            }
            if back.clicked() {
                choice = Some(false);
            }
            let label = if incoming {
                "Accept"
            } else if confirm {
                "Confirm removal"
            } else if people {
                "Remove friend"
            } else {
                "Forget device"
            };
            if ui.button(label).clicked() {
                choice = Some(true);
            }
        });
        let Some(yes) = choice else { return };
        if let Some(req) = friend_req {
            if let Some(c) = &self.friends {
                self.error = err(c.answer(req, yes));
            }
        } else if let Some(req) = device_req {
            if let Some(c) = &self.devices {
                self.error = err(c.send(DeviceCommand::Answer(req, yes)));
            }
        } else if yes {
            if !confirm {
                self.enter_page(Page::Confirm(id));
                return;
            }
            if people {
                if let Some(c) = &self.friends {
                    self.error = err(c.forget(id));
                }
            } else if let Some(c) = &self.devices {
                self.error = err(c.send(DeviceCommand::Forget(id)));
            }
        }
        self.drawer.page = Page::List;
    }

    fn preferences(&mut self, ui: &mut Ui, mode: NetworkMode) -> bool {
        let network = ui.button("Networking");
        if ui.ctx().memory(|m| m.focused().is_none()) {
            network.request_focus();
        }
        ui.horizontal_wrapped(|ui| {
            for (i, state) in ["Online", "Invisible", "Offline"].iter().enumerate() {
                let active = if mode == NetworkMode::Disabled {
                    2
                } else {
                    usize::from(self.last_invisible)
                };
                if ui.selectable_label(active == i, *state).clicked() {
                    if i == 2 {
                        self.offline_change = Some(true);
                    } else {
                        self.requested_invisible = Some(i == 1);
                        if mode == NetworkMode::Disabled {
                            self.offline_change = Some(false);
                        }
                    }
                }
            }
        });
        if ui
            .selectable_label(self.steam_sync, "Sync name with Steam")
            .clicked()
        {
            self.set_steam_sync(!self.steam_sync);
        }
        if self.profile_open {
            let edit = ui.add(egui::TextEdit::singleline(&mut self.friend_name).char_limit(64));
            if std::mem::take(&mut self.name_focus) {
                edit.request_focus();
            }
            if ui.button("Save name").clicked()
                || (edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
            {
                self.save_profile_name();
            }
        } else if ui.button("Edit profile name").clicked() {
            self.friend_name = self.cached_name.clone();
            self.profile_open = true;
            self.name_focus = true;
        }
        network.clicked()
    }
}

fn outline(ui: &Ui, r: Rect) {
    let gold = ui.visuals().hyperlink_color;
    ui.painter()
        .rect_stroke(r, 6., Stroke::new(2_f32, gold), egui::StrokeKind::Inside);
    let p = r.left_center();
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            p + vec2(-6., 0.),
            p + vec2(0., -6.),
            p + vec2(6., 0.),
            p + vec2(0., 6.),
        ],
        gold,
        Stroke::NONE,
    ));
}
fn row(ui: &mut Ui, item: &Entry, active: bool, people: bool) -> egui::Response {
    use buddy_widgets::connections::Device;
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 77.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("{} · {}", item.name, item.status),
        )
    });
    let p = ui.painter();
    let gold = ui.visuals().hyperlink_color;
    if active || response.hovered() {
        p.rect_filled(r, 6., ui.visuals().selection.bg_fill);
    }
    if active {
        outline(ui, r);
    }
    let center = r.left_center() + vec2(41., 0.);
    let rect = Rect::from_center_size(center, vec2(48., 48.));
    if people {
        p.rect_filled(rect, 7., ui.visuals().extreme_bg_color);
        p.text(
            center,
            Align2::CENTER_CENTER,
            item.name.chars().next().unwrap_or('?').to_uppercase(),
            FontId::proportional(24.),
            gold,
        );
    } else {
        let icon = if item.id == LOCAL {
            Device::local()
        } else {
            Device::Unknown
        };
        icon.paint(p, rect, ui.visuals().text_color());
    }
    let color = match item.status {
        "Online" | "This device" => Color32::from_rgb(99, 212, 182),
        "Offline" => ui.visuals().weak_text_color(),
        _ => gold,
    };
    let dot = rect.right_bottom() - vec2(3., 4.);
    p.circle(dot, 7., color, Stroke::new(2_f32, ui.visuals().panel_fill));
    let right = r.right() - if item.count > 0 { 51. } else { 12. };
    let area = Rect::from_min_max(r.min + vec2(82., 0.), egui::pos2(right, r.bottom()));
    let name = TextStyle::Heading.resolve(ui.style());
    let painter = p.with_clip_rect(area);
    painter.text(
        area.left_top() + vec2(0., 10.),
        Align2::LEFT_TOP,
        &item.name,
        FontId::new(23., name.family),
        if active {
            gold
        } else {
            ui.visuals().text_color()
        },
    );
    painter.text(
        area.left_bottom() - vec2(0., 11.),
        Align2::LEFT_BOTTOM,
        item.status,
        FontId::proportional(17.),
        color,
    );
    if item.count > 0 {
        let at = r.right_center() - vec2(26., 0.);
        p.circle_filled(at, 14., gold);
        p.text(
            at,
            Align2::CENTER_CENTER,
            item.count.min(99),
            FontId::proportional(16.),
            ui.visuals().extreme_bg_color,
        );
    }
    response
}

#[test]
fn roster_tracks_contacts_across_tabs_and_rejects_self_removal() {
    let ids = [GEAR, LOCAL, "a", "b", ADD];
    assert_eq!(move_to(&ids, None, 0), LOCAL);
    assert_eq!(move_to(&ids, Some("a"), 1), "b");
    assert_eq!(move_to(&ids, Some("removed"), 0), LOCAL);
    assert_eq!(move_to(&[GEAR, ADD], None, -1), GEAR);
    let ctx = Context::default();
    let mut social = Social::default();
    social.toggle();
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
        let _ = ctx.run(raw, |ctx| {
            social.drawer_ui(ctx, &Theme::default(), NetworkMode::Standalone);
        });
        (
            social.tab == Tab::Devices,
            social.roster_active(),
            social.drawer.selected[social.tab as usize].clone(),
        )
    };
    assert_eq!(step(Key::PageDown), (true, true, Some(LOCAL.into())));
    assert_eq!(step(Key::F8), (true, true, Some(LOCAL.into())));
    assert_eq!(step(Key::ArrowDown), (true, true, Some(ADD.into())));
    assert!(!step(Key::ArrowLeft).0);
    assert_eq!(step(Key::ArrowRight), (true, true, Some(ADD.into())));
    assert!(!step(Key::Escape).1);
}
