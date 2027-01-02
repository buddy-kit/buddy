use super::*;
use egui::{
    Align2, Color32, Context, FontId, Key, Rect, RichText, Sense, Stroke, TextStyle, Ui, vec2,
};

#[derive(Default, PartialEq, Eq, Hash)]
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
    entering: bool,
    rename: Option<String>,
    // Preserve identity when presence reorders the list.
    selected: [Option<String>; 2],
    new_friend: Option<String>,
    new_friend_scroll: bool,
    new_friend_highlight_until: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RosterInput {
    Pointer,
    Keyboard,
    Controller,
}

impl RosterInput {
    fn highlight(self, selected: bool, hovered: bool) -> bool {
        if self == Self::Pointer {
            hovered
        } else {
            selected
        }
    }
}

impl Social {
    fn roster_input(&self) -> RosterInput {
        if self.device.is_some() {
            RosterInput::Controller
        } else if self.mouse {
            RosterInput::Pointer
        } else {
            RosterInput::Keyboard
        }
    }
}

fn compact_desktop(controller: bool) -> bool {
    !controller && !crate::gamescope()
}

pub(crate) const DESKTOP_FOOTER: f32 = 36.;
pub(crate) const LARGE_FOOTER: f32 = 52.;

fn expanded_height(compact: bool) -> f32 {
    if compact {
        DESKTOP_FOOTER
    } else {
        LARGE_FOOTER
    }
}

impl Social {
    pub fn footer_height(&self) -> f32 {
        if self.expanded() {
            expanded_height(self.device.is_none())
        } else {
            36.
        }
    }
}
pub(crate) fn panel(
    ctx: &Context,
    theme: &Theme,
    id: &'static str,
    controller: bool,
    contents: impl FnOnce(&mut Ui),
) -> bool {
    let compact = compact_desktop(controller);
    let footer = expanded_height(!controller);
    let dense = compact && theme.dense();
    let area =
        egui::Modal::default_area(egui::Id::new(id)).anchor(Align2::LEFT_BOTTOM, vec2(0., -footer));
    let frame = theme
        .social_frame(&ctx.style())
        .inner_margin(egui::Margin {
            left: 19,
            right: 20,
            top: 1,
            bottom: if compact { 9 } else { 13 },
        })
        .corner_radius(egui::CornerRadius {
            ne: 13,
            ..Default::default()
        })
        .shadow(egui::epaint::Shadow::NONE);
    egui::Modal::new(egui::Id::new(id))
        .area(area)
        .backdrop_color(Color32::TRANSPARENT)
        .frame(egui::Frame::NONE)
        .show(ctx, |ui| {
            // Leave the active footer at full brightness.
            let mut bg = ctx.content_rect();
            bg.max.y -= footer;
            let p = ui.painter().with_clip_rect(bg);
            let mut mesh = egui::Mesh::default();
            for point in [
                bg.left_top(),
                bg.right_top(),
                bg.right_bottom(),
                bg.left_bottom(),
            ] {
                let alpha = if point.x == bg.left() { 196 } else { 80 };
                mesh.colored_vertex(point, Color32::from_rgba_unmultiplied(8, 7, 13, alpha));
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(2, 3, 0);
            p.add(mesh);
            let r = frame
                .show(ui, |ui| {
                    theme.apply_social(ui);
                    ui.set_width(width(ctx).min(if dense {
                        288.
                    } else if compact {
                        320.
                    } else {
                        405.
                    }));
                    // Anchored areas remember their previous size. Measure against the viewport.
                    ui.set_max_height((ctx.content_rect().height() - 88.).max(156.));
                    contents(ui);
                })
                .response
                .rect;
            if !controller {
                return;
            }
            let c = theme.social.highlight.unwrap_or(frame.stroke.color);
            ui.painter().hline(
                r.left()..=r.right() - 12.,
                r.top() + 1.,
                Stroke::new(2_f32, c),
            );
        })
        .backdrop_response
        .clicked()
}

pub(crate) fn width(ctx: &Context) -> f32 {
    (ctx.content_rect().width() - 41.).clamp(180., 405.)
}

const HEADER_HIT: egui::Vec2 = vec2(44., 42.);

fn header_control(hit: Rect, desktop: bool) -> (Rect, f32) {
    if desktop {
        (Rect::from_center_size(hit.center(), vec2(34., 34.)), 0.82)
    } else {
        (hit, 1.)
    }
}

fn back(ui: &mut Ui, desktop: bool) -> bool {
    let (hit, r) = ui.allocate_exact_size(
        HEADER_HIT,
        Sense::click() - Sense::focusable_noninteractive(),
    );
    let (rect, scale) = header_control(hit, desktop);
    let hot = r.hovered() || r.has_focus();
    let fill = if hot {
        ui.visuals().selection.bg_fill
    } else {
        ui.visuals().extreme_bg_color
    };
    let stroke = if hot {
        Stroke::new(2_f32, ui.visuals().hyperlink_color)
    } else {
        ui.visuals().widgets.inactive.bg_stroke
    };
    ui.painter()
        .rect(rect, 5., fill, stroke, egui::StrokeKind::Inside);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, r.enabled(), "Back"));
    let c = rect.center();
    let stroke = Stroke::new(1.8 * scale, ui.visuals().hyperlink_color);
    let point = |x, y| c + vec2(x, y) * scale;
    let p = ui.painter();
    p.line_segment([point(-9., 0.), point(9., 0.)], stroke);
    p.add(egui::Shape::line(
        vec![point(-2., -7.), point(-9., 0.), point(-2., 7.)],
        stroke,
    ));
    r.clicked()
}

pub(crate) fn header(
    ui: &mut Ui,
    theme: &Theme,
    back_visible: bool,
    controller: bool,
    profile: impl FnOnce(&mut Ui),
) -> bool {
    let compact = ui.available_width() <= 360.;
    let (r, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), if compact { 46. } else { 68. }),
        Sense::hover(),
    );
    let mut bar = r.expand2(vec2(19., 0.));
    bar.max.x += 1.;
    let gold = ui.visuals().hyperlink_color;
    let p = ui.painter().with_clip_rect(ui.ctx().content_rect());
    p.rect_filled(
        bar,
        egui::CornerRadius {
            ne: 12,
            ..Default::default()
        },
        theme.social.header.unwrap_or(ui.visuals().window_fill),
    );
    p.hline(
        bar.x_range(),
        bar.bottom() - 0.5,
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    let mut close = false;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(r)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            if back_visible {
                close = back(ui, compact_desktop(controller));
                ui.add_space(9.);
            }
            let icon = ui.allocate_exact_size(vec2(34., 38.), Sense::hover()).0;
            icons::people(ui.painter(), icon.center(), gold, 30.);
            if r.width() >= 360. || !back_visible {
                ui.heading(
                    RichText::new("Social")
                        .size(if r.width() <= 288. {
                            16.
                        } else if compact {
                            21.
                        } else {
                            29.
                        })
                        .color(gold),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), profile);
        },
    );
    close
}

fn presence(p: &egui::Painter, r: Rect, color: Color32) {
    let dot = r.right_bottom() - vec2(6., 6.);
    p.circle_filled(dot, 9., Color32::from_rgb(34, 33, 38));
    p.circle_filled(dot, 6., color);
}
const ONLINE: Color32 = Color32::from_rgb(99, 215, 180);
const INVISIBLE: Color32 = Color32::from_rgb(181, 151, 233);
const OFFLINE: Color32 = Color32::from_rgb(188, 175, 176);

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
    pub fn settings_active(&self) -> bool {
        self.active() && self.drawer.page == Page::Settings
    }
    pub fn invite_active(&self) -> bool {
        self.active() && self.drawer.page == Page::Invite
    }
    pub fn roster_active(&self) -> bool {
        self.active() && self.drawer.page == Page::List
    }
    pub fn toggle(&mut self) {
        self.auto_open = false;
        self.drawer.rename = None;
        self.drawer.page = Page::List;
        self.drawer.open = !self.drawer.open;
        self.chat.profile_settings = false;
        self.error.clear();
    }
    pub fn expanded(&self) -> bool {
        self.picker.is_some() || self.active() || self.chat_modal()
    }
    pub fn dismiss(&mut self) {
        self.picker = None;
        self.chat.close_inline();
        self.drawer.open = true;
        self.toggle();
    }
    pub fn change_section(&mut self, current: usize) {
        if self.picker.take().is_none() {
            self.picker = Some(current);
        } else if !self.expanded() {
            self.toggle();
        }
    }
    pub fn help_title(&self) -> &'static str {
        if self.picker.is_some() {
            "Plugins"
        } else if self.chat_modal() {
            "Chat"
        } else if self.invite_active() {
            "Pairing"
        } else if self.settings_active() {
            "Social settings"
        } else if self.roster_active() {
            "Friends & Devices"
        } else if self.active() {
            "Details"
        } else {
            "Plugin Manager"
        }
    }
    fn profile(&mut self, ui: &mut Ui, theme: &Theme, mode: NetworkMode, list: bool) {
        let selected = list && self.drawer.selected[self.tab as usize].as_deref() == Some(GEAR);
        if self.profile_view(mode).paint(ui, theme, selected) {
            self.enter_page(Page::Settings);
        }
    }
    fn profile_view(&self, mode: NetworkMode) -> Profile {
        let label = if self.cached_name.is_empty() {
            "Buddy player"
        } else {
            &self.cached_name
        };
        let state = if mode == NetworkMode::Disabled {
            "Offline"
        } else if self.invisible() {
            "Invisible"
        } else {
            "Online"
        };
        Profile {
            pointer: self.mouse,
            desktop: compact_desktop(self.device.is_some()),
            name: label.into(),
            state,
            avatar: self.steam_avatar.clone(),
        }
    }
    /// Resolve the clicked notification against current confirmed membership.
    /// A display name is never used for routing.
    pub fn activate_chat(&mut self, peer: &str, inline: bool) -> bool {
        let Some(friend) = self
            .friends
            .as_ref()
            .and_then(|c| c.snapshot().friends.get(peer).cloned())
        else {
            return false;
        };
        self.tab = Tab::Friends;
        self.picker = None;
        self.drawer.open = false;
        self.chat.profile_settings = false;
        self.chat.friend_details = None;
        self.chat
            .open_notification(peer.to_owned(), friend.name, inline);
        true
    }
    pub(super) fn show_new_friend(&mut self, id: String) {
        self.tab = Tab::Friends;
        self.drawer.selected[Tab::Friends as usize] = Some(id.clone());
        self.drawer.new_friend = Some(id);
        self.drawer.new_friend_scroll = true;
        self.drawer.new_friend_highlight_until = Some(Instant::now() + Duration::from_secs(8));
        if self.drawer.open {
            self.enter_page(Page::List);
        }
    }
    pub fn chat_context(&mut self, game: Option<&str>, mode: NetworkMode) {
        if self.chat.modal() {
            self.chat.profile = self.profile_view(mode);
            self.chat.gamepad = self.device.is_some();
            self.chat.pointer = self.mouse;
            self.chat.device = self.device;
            self.chat.glyphs = self.glyphs;
            self.chat.active_game.clear();
            self.chat.active_game.push_str(game.unwrap_or_default());
        }
    }
    pub(super) fn profile_from_chat(&mut self) {
        if let Some(id) = self.chat.friend_details.take() {
            self.tab = Tab::Friends;
            self.enter_page(Page::Contact(id));
        } else {
            self.enter_page(Page::Settings);
        }
    }
    fn back_to_list(&mut self) {
        self.enter_page(Page::List);
        if std::mem::take(&mut self.chat.profile_settings) {
            self.drawer.open = false;
        }
    }
    fn enter_page(&mut self, page: Page) {
        self.error.clear();
        self.drawer.rename = None;
        self.drawer.page = page;
        self.drawer.entering = true;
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
            if self.drawer.rename.take().is_some() {
                self.error.clear();
            } else if self.profile_open {
                self.profile_open = false;
            } else if let Page::Confirm(id) = &self.drawer.page {
                self.enter_page(Page::Contact(id.clone()));
            } else if self.drawer.page == Page::List {
                self.toggle();
            } else {
                self.back_to_list();
            }
            ctx.memory_mut(|m| m.stop_text_input());
            ctx.request_repaint();
            return false;
        }
        // Roster navigation has its own cursor. Never let a stale native focus
        // activate a second button on the same confirmation.
        let entering = std::mem::take(&mut self.drawer.entering);
        if self.drawer.page == Page::List || entering {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        let mut network = false;
        let dismissed = panel(
            ctx,
            theme,
            "buddy-social-drawer",
            self.device.is_some(),
            |ui| {
                let max_h = (ctx.content_rect().height()
                    - 88.
                    - if self.error.is_empty() { 0. } else { 30. })
                .max(156.);
                let list = self.drawer.page == Page::List;
                if header(ui, theme, !list, self.device.is_some(), |ui| {
                    self.profile(ui, theme, mode, list)
                }) {
                    self.back_to_list();
                }
                if list {
                    network = self.list(ui, theme, mode, max_h);
                } else {
                    ui.add_space(8.);
                    let mut scroll = egui::ScrollArea::vertical().id_salt((
                        "social-action",
                        &self.drawer.page,
                        self.tab as usize,
                    ));
                    if entering {
                        scroll = scroll.vertical_scroll_offset(0.);
                    }
                    scroll
                        .max_height((max_h - 90.).max(80.))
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
            },
        );
        if dismissed {
            self.toggle();
        }
        // Keep the initiating page and selection while Networking owns input.
        network
    }
    fn list(&mut self, ui: &mut Ui, theme: &Theme, mode: NetworkMode, max_h: f32) -> bool {
        let input = self.roster_input();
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
        let compact = ui.available_width() <= 360.;
        let mut change = false;
        let accent = ui.visuals().hyperlink_color;
        ui.add_space(if compact { 3. } else { 8. });
        ui.horizontal(|ui| {
            let full = ui.available_width();
            let w = if let Some(pad) = self.device {
                let gap = ((full - 80. - 286.) / 3.).max(2.);
                ui.spacing_mut().item_spacing.x = gap;
                change |= icons::trigger(ui, self.extra, pad, false);
                (full - 80. - 3. * gap) / 2.
            } else {
                (full - ui.spacing().item_spacing.x) / 2.
            };
            for (tab, label, count) in [
                (Tab::Friends, "Friends", friends.friends.len()),
                (Tab::Devices, "Devices", devices.peers.len() + 1),
            ] {
                let active = self.tab == tab;
                let (r, response) = ui
                    .allocate_exact_size(vec2(w, if compact { 32. } else { 46. }), Sense::click());
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        true,
                        format!("{label} {count}"),
                    )
                });
                let p = ui.painter().with_clip_rect(r);
                if active || (input == RosterInput::Pointer && response.hovered()) {
                    p.rect_filled(
                        r,
                        5.,
                        theme.social.tab.unwrap_or(ui.visuals().selection.bg_fill),
                    );
                }
                if active {
                    p.hline(
                        r.shrink(2.).x_range(),
                        r.bottom() - 1.5,
                        Stroke::new(3_f32, accent),
                    );
                }
                let col = if active {
                    accent
                } else {
                    ui.visuals().weak_text_color()
                };
                let size = if compact && theme.dense() {
                    15.
                } else if compact {
                    19.
                } else if w >= 123. {
                    24.
                } else if w >= 95. {
                    19.
                } else {
                    15.
                };
                let title = p.layout_no_wrap(
                    label.into(),
                    FontId::new(size, TextStyle::Heading.resolve(ui.style()).family),
                    col,
                );
                let n = p.layout_no_wrap(count.to_string(), FontId::proportional(16.), col);
                let gap = if w >= 123. { 11. } else { 4. };
                let x = r.center().x - (title.size().x + gap + n.size().x) / 2.;
                p.galley(
                    egui::pos2(x + title.size().x + gap, r.center().y - n.size().y / 2.),
                    n,
                    col,
                );
                p.galley(
                    egui::pos2(x, r.center().y - title.size().y / 2. - 1.),
                    title,
                    col,
                );
                change |= response.clicked() && !active;
            }
            if let Some(pad) = self.device {
                change |= icons::trigger(ui, self.extra, pad, true);
            }
        });
        ui.add_space(if compact { 4. } else { 11. });
        let ctx = ui.ctx().clone();
        let press = |k| ctx.input(|i| i.key_pressed(k));
        if press(Key::F8) {
            self.enter_page(Page::Settings);
            ctx.request_repaint();
            return false;
        }
        change |= press(Key::PageUp) || press(Key::PageDown);
        if change {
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
                status: devices.hints.get(&id).copied().unwrap_or_default().status(),
                id,
                name,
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
        let limit = (max_h - if compact { 153. } else { 211. }).max(50.);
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
                    let newly_added = self.drawer.new_friend.as_ref() == Some(&item.id)
                        && self
                            .drawer
                            .new_friend_highlight_until
                            .is_some_and(|t| Instant::now() < t);
                    let r = row(
                        ui,
                        item,
                        active,
                        input,
                        people,
                        devices.hints.get(&item.id).copied().unwrap_or_default(),
                        self.portraits.get(&item.id),
                    );
                    let scroll_new = newly_added && self.drawer.new_friend_scroll;
                    if active && (step != 0 || change || scroll_new) {
                        r.scroll_to_me(None);
                        if scroll_new {
                            self.drawer.new_friend_scroll = false;
                        }
                    }
                    if newly_added {
                        outline(ui, r.rect);
                    }
                    if r.clicked() || (active && accept) {
                        action = Some((
                            item,
                            r.clicked_by(egui::PointerButton::Primary)
                                && ui.input(|i| i.modifiers.shift),
                        ));
                    } else if r.secondary_clicked() {
                        self.drawer.selected[idx] = Some(item.id.clone());
                        self.enter_page(Page::Contact(item.id.clone()));
                    }
                }
            });
        let label = if mode == NetworkMode::Disabled {
            "Networking"
        } else if people {
            "Add friend"
        } else {
            "Add device"
        };
        ui.add_space(3.);
        let (r, add) = ui.allocate_exact_size(
            vec2(ui.available_width(), if compact { 31. } else { 43. }),
            Sense::click(),
        );
        add.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        let p = ui.painter();
        if input.highlight(selected == ADD, add.hovered()) {
            p.rect_filled(r, 7., ui.visuals().selection.bg_fill);
        }
        let c = r.left_center() + vec2(23., 0.);
        if mode != NetworkMode::Disabled {
            for d in [vec2(7., 0.), vec2(0., 7.)] {
                p.line_segment([c - d, c + d], Stroke::new(1.7_f32, accent));
            }
        }
        let offset = if mode == NetworkMode::Disabled {
            15.
        } else {
            42.
        };
        p.text(
            r.left_center() + vec2(offset, 0.),
            Align2::LEFT_CENTER,
            label,
            FontId::new(
                if compact && theme.dense() { 15. } else { 21. },
                TextStyle::Heading.resolve(ui.style()).family,
            ),
            accent,
        );
        if input == RosterInput::Controller && selected == ADD {
            outline(ui, r);
        }
        if add.clicked() || (accept && selected == ADD) {
            if mode == NetworkMode::Disabled {
                network = true;
            } else {
                self.enter_page(Page::Invite);
                self.add_focus = true;
                self.invite_pending = true;
            }
        } else if selected == GEAR && accept {
            self.enter_page(Page::Settings);
        } else if let Some((item, pop_out)) = action {
            self.drawer.selected[idx] = Some(item.id.clone());
            if people && !item.status.ends_with("request") {
                self.chat.inline = !pop_out;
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
        let local = !people && id == LOCAL;
        if local && matches!(self.drawer.page, Page::Confirm(_)) {
            self.back_to_list();
            return;
        }
        let name = if local {
            Some(&self.local_name)
        } else if people {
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
        if !people && device_req.is_none() && !matches!(self.drawer.page, Page::Confirm(_)) {
            device_card(
                ui,
                name,
                if local {
                    DeviceHint {
                        kind: buddy_widgets::connections::Device::local(),
                        online: Some(true),
                    }
                } else {
                    devices.hints.get(&id).copied().unwrap_or_default()
                },
            );
            if let Some(value) = &mut self.drawer.rename {
                let field_id=egui::Id::new(("social-device-rename",&id));
                let entering=std::mem::take(&mut self.name_focus);
                let gate=buddy_widgets::keyboard::before_field(ui.ctx(),field_id,value,entering);
                let edit = ui.add_sized(
                    [ui.available_width(), 40.],
                    egui::TextEdit::singleline(value).id(field_id)
                        .hint_text("Device nickname")
                        .char_limit(64)
                        .vertical_align(egui::Align::Center),
                );
                if entering { edit.request_focus(); }
                let config=if local {buddy_widgets::keyboard::Config::name(64)}else{buddy_widgets::keyboard::Config::text(64).cancel_on_back()};
                let keyboard=buddy_widgets::keyboard::after_field(ui,&edit,value,config,gate);
                let [cancel, save] = actions(ui, ["Cancel", "Save"]);
                if cancel && !keyboard.active {
                    self.drawer.rename = None;
                    self.error.clear();
                } else if !keyboard.active && (save || (keyboard.outcome.is_none() && edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))) {
                    self.error = err(if local {
                        self.local_store
                            .as_ref()
                            .ok_or_else(|| anyhow::anyhow!("Device unavailable"))
                            .and_then(|store| store.rename(value))
                    } else {
                        self.devices
                            .as_ref()
                            .ok_or_else(|| anyhow::anyhow!("Device unavailable"))
                            .and_then(|c| c.registry.set_alias(&id, value))
                    });
                    if local && self.error.is_empty() {
                        self.local_name = self.local_store.as_ref().unwrap().name();
                    }
                    if self.error.is_empty() {
                        self.drawer.rename = None;
                        self.enter_page(Page::List);
                    }
                }
            } else {
                let [rename, forget] = if local {
                    [action(ui, "Rename", ui.available_width(), None), false]
                } else {
                    actions(ui, ["Rename", "Forget device"])
                };
                if rename {
                    self.drawer.rename = Some(name.clone());
                    self.name_focus = true;
                } else if forget {
                    self.enter_page(Page::Confirm(id));
                }
            }
            return;
        }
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
        if yes && people && confirm {
            self.chat.close_inline();
        }
        self.back_to_list();
    }

    fn preferences(&mut self, ui: &mut Ui, mode: NetworkMode) -> bool {
        let w = ui.available_width();
        let accent = ui.visuals().hyperlink_color;
        let active = if mode == NetworkMode::Disabled {
            2
        } else {
            usize::from(self.invisible())
        };
        let mut rows = vec![vec![]];
        ui.label(RichText::new("Presence").heading().color(accent));
        ui.horizontal(|ui| {
            let width = (w - 2. * ui.spacing().item_spacing.x) / 3.;
            for (i, label) in ["Online", "Invisible", "Offline"].iter().enumerate() {
                let (r, b) = ui.allocate_exact_size(vec2(width, 42.), Sense::click());
                b.widget_info(|| {
                    egui::WidgetInfo::selected(egui::WidgetType::Button, true, active == i, *label)
                });
                let v = ui.visuals();
                let focus = b.has_focus() || b.hovered();
                let bg = if active == i {
                    v.selection.bg_fill
                } else {
                    v.extreme_bg_color
                };
                let edge = if focus {
                    Stroke::new(2_f32, accent)
                } else {
                    v.widgets.inactive.bg_stroke
                };
                let p = ui.painter();
                p.rect(r, 6., bg, edge, egui::StrokeKind::Inside);
                let text = p.layout_no_wrap(
                    label.to_string(),
                    FontId::new(
                        if width < 110. { 15. } else { 18. },
                        TextStyle::Button.resolve(ui.style()).family,
                    ),
                    v.text_color(),
                );
                let start = r.center() - vec2(text.size().x / 2. + 8., 0.);
                p.circle_filled(start + vec2(4., 0.), 4.5, [ONLINE, INVISIBLE, OFFLINE][i]);
                p.galley(start + vec2(16., -text.size().y / 2.), text, v.text_color());
                rows[0].push(b.clone());
                if b.clicked() && active != i {
                    if i == 2 {
                        self.offline_change = Some(true);
                    } else {
                        self.requested_invisible = Some(i == 1);
                        self.visibility_sent = None;
                        if mode == NetworkMode::Disabled {
                            self.offline_change = Some(false);
                        }
                    }
                }
            }
        });
        ui.add_space(8.);
        ui.label(RichText::new("Profile").heading().color(accent));
        let button = |text: &str| egui::Button::new(text.to_owned()).corner_radius(6);
        let sync = ui.add_sized(
            [w, 42.],
            button(if self.steam_sync {
                "Sync name with Steam    ·    On"
            } else {
                "Sync name with Steam    ·    Off"
            }),
        );
        if sync.clicked() {
            self.set_steam_sync(!self.steam_sync);
        }
        rows.push(vec![sync]);
        if self.profile_open {
            let id=egui::Id::new("social-profile-name");
            let entering=std::mem::take(&mut self.name_focus);
            let gate=buddy_widgets::keyboard::before_field(ui.ctx(),id,&mut self.friend_name,entering);
            let edit = ui.add_sized(
                [w, 40.],
                egui::TextEdit::singleline(&mut self.friend_name).id(id)
                    .vertical_align(egui::Align::Center)
                    .char_limit(64),
            );
            if entering {edit.request_focus();}
            let keyboard=buddy_widgets::keyboard::after_field(ui,&edit,&self.friend_name,buddy_widgets::keyboard::Config::name(64),gate);
            rows.push(vec![edit.clone()]);
            ui.horizontal(|ui| {
                let size = [(w - ui.spacing().item_spacing.x) / 2., 42.];
                let cancel = ui.add_sized(size, button("Cancel"));
                let save = ui.add_sized(size, button("Save name"));
                if cancel.clicked() && !keyboard.active {
                    self.profile_open = false;
                }
                if !keyboard.active && (save.clicked() || (keyboard.outcome.is_none() && edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))))
                {
                    self.save_profile_name();
                }
                rows.push(vec![cancel, save]);
            });
        } else {
            let edit = ui.add_sized([w, 42.], button("Edit profile name"));
            if edit.clicked() {
                self.friend_name = self.cached_name.clone();
                self.profile_open = true;
                self.name_focus = true;
            }
            rows.push(vec![edit]);
        }
        ui.add_space(7.);
        ui.separator();
        let network = ui.add_sized([w, 42.], button("Networking"));
        let clicked = network.clicked();
        rows.push(vec![network]);
        crate::focus_rows(ui, &rows, Some(rows[0][active].id), false);
        clicked
    }
}

impl DeviceHint {
    fn color(self) -> Color32 {
        match self.online {
            Some(true) => ONLINE,
            Some(false) => OFFLINE,
            None => Color32::GRAY,
        }
    }
}
#[derive(Default)]
pub(crate) struct Profile {
    pointer: bool,
    desktop: bool,
    name: String,
    state: &'static str,
    avatar: Option<egui::TextureHandle>,
}
impl Profile {
    pub(crate) fn paint(&self, ui: &mut Ui, theme: &Theme, selected: bool) -> bool {
        let label = &self.name;
        let state = self.state;
        let gold = ui.visuals().hyperlink_color;
        let style = ui.visuals();
        let normal = style.widgets.inactive.bg_stroke;
        let active = style.selection.bg_fill;
        let compact = ui.max_rect().height() <= 46.;
        let portrait = ui.available_width() >= 95.;
        let name = ui.painter().layout_no_wrap(
            label.to_string(),
            FontId::new(
                if compact && theme.dense() {
                    15.
                } else if compact {
                    19.
                } else {
                    22.
                },
                TextStyle::Heading.resolve(ui.style()).family,
            ),
            ui.visuals().text_color(),
        );
        let status = ui.painter().layout_no_wrap(
            state.into(),
            FontId::proportional(if compact && theme.dense() {
                12.
            } else if compact {
                14.
            } else {
                15.
            }),
            ui.visuals().weak_text_color(),
        );
        let text_w = name
            .size()
            .x
            .max(status.size().x)
            .min((ui.available_width() - 104.).clamp(0., 140.));
        let w = if portrait { 104. + text_w } else { 44. };
        let (r, _) = ui.allocate_exact_size(vec2(w, 46.), Sense::hover());
        let hit =
            Rect::from_center_size(r.right_center() - vec2(HEADER_HIT.x / 2., 0.), HEADER_HIT);
        let (settings, scale) = header_control(hit, self.desktop);
        let b = ui.interact(
            hit,
            ui.id().with("social-gear"),
            Sense::click() - Sense::focusable_noninteractive(),
        );
        b.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Social settings")
        });
        let p = ui.painter();
        let hot = if self.pointer {
            b.hovered()
        } else {
            selected || b.has_focus()
        };
        p.rect(
            settings,
            5.,
            if hot {
                active
            } else {
                ui.visuals().extreme_bg_color
            },
            if hot {
                Stroke::new(2_f32, gold)
            } else {
                normal
            },
            egui::StrokeKind::Inside,
        );
        icons::gear(p, settings.center(), gold, scale);
        if portrait {
            let picture = Rect::from_center_size(
                r.left_center() + vec2(19., 0.),
                egui::Vec2::splat(if compact { 34. } else { 38. }),
            );
            let radius = theme.social.avatar_radius.unwrap_or(5);
            if let Some(t) = &self.avatar {
                egui::Image::from_texture((t.id(), picture.size()))
                    .corner_radius(radius)
                    .paint_at(ui, picture);
            } else {
                p.rect_filled(picture, radius, active);
                p.text(
                    picture.center(),
                    Align2::CENTER_CENTER,
                    label.chars().next().unwrap_or('?'),
                    FontId::proportional(20.),
                    gold,
                );
            }
            p.rect_stroke(
                picture,
                radius,
                Stroke::new(1_f32, Color32::from_white_alpha(36)),
                egui::StrokeKind::Inside,
            );
            presence(
                p,
                picture,
                match state {
                    "Online" => ONLINE,
                    "Invisible" => INVISIBLE,
                    _ => OFFLINE,
                },
            );
            let clip = Rect::from_min_size(r.min + vec2(45., 0.), vec2(text_w, 46.));
            let p = p.with_clip_rect(clip);
            // Center visible glyphs with the avatar, independent of the plugin font's leading.
            let (top, bottom) = if self.desktop
                && name.mesh_bounds.is_positive()
                && status.mesh_bounds.is_positive()
            {
                let height = name.mesh_bounds.height() + 3.5 + status.mesh_bounds.height();
                let start = clip.center().y - height / 2.;
                (
                    start - name.mesh_bounds.top(),
                    start + height - status.mesh_bounds.bottom(),
                )
            } else {
                (clip.top() + 1., clip.bottom() - status.size().y - 1.)
            };
            p.galley(egui::pos2(clip.left(), top), name, gold);
            p.galley(egui::pos2(clip.left(), bottom), status, gold);
        }
        b.clicked()
    }
}
pub(crate) fn title(ui: &mut Ui, name: &str, color: Color32, caption: &str) -> Rect {
    title_impl(ui, name, color, caption, None)
}
pub(crate) fn title_with_portrait(
    ui: &mut Ui,
    name: &str,
    color: Color32,
    caption: &str,
    portrait: Option<&egui::TextureHandle>,
) -> Rect {
    title_impl(ui, name, color, caption, Some(portrait))
}
fn title_impl(
    ui: &mut Ui,
    name: &str,
    color: Color32,
    caption: &str,
    portrait: Option<Option<&egui::TextureHandle>>,
) -> Rect {
    let (heading, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.), Sense::hover());
    let left = if let Some(texture) = portrait {
        let rect = Rect::from_center_size(
            heading.left_center() + vec2(17., 0.),
            egui::Vec2::splat(34.),
        );
        paint_portrait(ui, rect, name, texture);
        heading.left() + 40.
    } else {
        heading.left()
    };
    let p = ui.painter();
    let ink = ui.visuals().text_color();
    let dim = ui.visuals().weak_text_color();
    let gold = ui.visuals().hyperlink_color;
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    let family = TextStyle::Heading.resolve(ui.style()).family;
    let x = if !caption.is_empty() && heading.width() > 320. {
        let cap = p.text(
            heading.right_center(),
            Align2::RIGHT_CENTER,
            caption,
            FontId::proportional(17.),
            dim,
        );
        cap.left() - 13.
    } else {
        heading.right() - 8.
    };
    let text = p.layout_no_wrap(name.into(), FontId::new(27., family.clone()), ink);
    let dot = (left + text.size().x + 14.).min(x - 30.);
    p.with_clip_rect(Rect::from_min_max(
        egui::pos2(left, heading.top()),
        egui::pos2(dot - 9., heading.bottom()),
    ))
    .galley(
        egui::pos2(left, heading.center().y - text.size().y / 2.),
        text,
        ink,
    );
    p.circle_filled(egui::pos2(dot, heading.center().y), 5.5, color);
    let end = egui::pos2(x, heading.center().y);
    p.hline(dot + 16. ..=x, end.y, line);
    p.add(egui::Shape::closed_line(
        vec![
            end - vec2(5., 0.),
            end - vec2(0., 5.),
            end + vec2(5., 0.),
            end + vec2(0., 5.),
        ],
        Stroke::new(1_f32, gold),
    ));
    heading
}
fn device_card(ui: &mut Ui, name: &str, info: DeviceHint) {
    use buddy_widgets::connections::Device;
    title(ui, name, info.color(), "Device details");
    let ink = ui.visuals().text_color();
    let dim = ui.visuals().weak_text_color();
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    let family = TextStyle::Heading.resolve(ui.style()).family;
    ui.add_space(9.);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 104.), Sense::hover());
    let p = ui.painter();
    p.rect(
        r,
        8.,
        ui.visuals().window_fill,
        line,
        egui::StrokeKind::Inside,
    );
    p.circle_filled(r.left_center() + vec2(18., 0.), 6., info.color());
    info.kind.paint(
        p,
        Rect::from_center_size(r.left_center() + vec2(67., 0.), vec2(66., 66.)),
        ink,
    );
    let label = match info.kind {
        Device::SteamDesktop => "SteamOS · Desktop",
        Device::SteamHandheld => "SteamOS · Handheld",
        Device::LinuxDesktop => "Linux · Desktop",
        Device::LinuxLaptop => "Linux · Laptop",
        Device::MacDesktop => "macOS · Desktop",
        Device::MacLaptop => "macOS · Laptop",
        Device::WindowsDesktop => "Windows · Desktop",
        Device::WindowsLaptop => "Windows · Laptop",
        Device::FreeBsdDesktop => "FreeBSD · Desktop",
        Device::Server => "Server",
        Device::FreeBsdServer => "FreeBSD · Server",
        Device::Unknown => info.status(),
    };
    let area = r.shrink(10.);
    let p = p.with_clip_rect(area);
    p.text(
        r.left_center() + vec2(113., -15.),
        Align2::LEFT_CENTER,
        name,
        FontId::new(24., family),
        ink,
    );
    p.text(
        r.left_center() + vec2(113., 17.),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(16.),
        dim,
    );
    // Keep room for future sync state without implying a successful sync.
    ui.add_space(46.);
}

fn actions(ui: &mut Ui, labels: [&str; 2]) -> [bool; 2] {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.;
        let w = (ui.available_width() - 10.) / 2.;
        labels.map(|label| action(ui, label, w, None))
    })
    .inner
}

pub(crate) fn action(ui: &mut Ui, label: &str, w: f32, selected: Option<bool>) -> bool {
    let (r, b) = ui.allocate_exact_size(vec2(w, 47.), Sense::click());
    b.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    if selected.is_none() && ui.ctx().memory(|m| m.focused().is_none()) {
        b.request_focus();
    }
    let hot = selected.unwrap_or_else(|| b.has_focus() || b.hovered());
    let gold = ui.visuals().hyperlink_color;
    let col = if hot { gold } else { ui.visuals().text_color() };
    if hot {
        ui.painter()
            .rect_filled(r, 6., ui.visuals().selection.bg_fill);
        outline(ui, r);
    } else {
        ui.painter().rect(
            r,
            6.,
            ui.visuals()
                .window_fill
                .lerp_to_gamma(ui.visuals().text_color(), 0.05),
            ui.visuals().widgets.noninteractive.bg_stroke,
            egui::StrokeKind::Inside,
        );
    }
    let font = FontId::proportional(if w < 105. { 14. } else { 16. });
    let mut job = egui::text::LayoutJob::simple(label.to_owned(), font, col, w - 6.);
    job.halign = egui::Align::Center;
    let text = ui.painter().layout_job(job);
    ui.painter()
        .with_clip_rect(r)
        .galley(r.center() - text.rect.center().to_vec2(), text, col);
    b.clicked()
}
pub(super) fn outline(ui: &Ui, r: Rect) {
    let gold = ui.visuals().hyperlink_color;
    ui.painter()
        .rect_stroke(r, 7., Stroke::new(2_f32, gold), egui::StrokeKind::Inside);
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
pub(crate) fn paint_portrait(
    ui: &Ui,
    rect: Rect,
    name: &str,
    portrait: Option<&egui::TextureHandle>,
) {
    let radius = (rect.width() * 0.25).min(10.);
    ui.painter()
        .rect_filled(rect, radius, ui.visuals().extreme_bg_color);
    if let Some(t) = portrait {
        egui::Image::from_texture((t.id(), rect.size()))
            .corner_radius(radius)
            .paint_at(ui, rect);
    } else {
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            name.chars().next().unwrap_or('?').to_uppercase(),
            FontId::proportional((rect.width() * 0.7).min(24.)),
            ui.visuals().hyperlink_color,
        );
    }
}
fn row(
    ui: &mut Ui,
    item: &Entry,
    active: bool,
    input: RosterInput,
    people: bool,
    hint: DeviceHint,
    portrait: Option<&egui::TextureHandle>,
) -> egui::Response {
    use buddy_widgets::connections::Device;
    let compact = ui.available_width() <= 360.;
    let dense = ui.available_width() <= 288.;
    let (r, response) = ui.allocate_exact_size(
        vec2(
            ui.available_width(),
            if dense {
                43.
            } else if compact {
                50.
            } else {
                83.
            },
        ),
        Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("{} · {}", item.name, item.status),
        )
    });
    let p = ui.painter();
    let gold = ui.visuals().hyperlink_color;
    let highlighted = input.highlight(active, response.hovered());
    if highlighted {
        p.rect_filled(r, 7., ui.visuals().selection.bg_fill);
    }
    if input == RosterInput::Controller && active {
        outline(ui, r);
    }
    let inset = if people { 0. } else { 20. };
    let center = r.left_center() + vec2(inset + if compact { 28. } else { 44. }, 0.);
    let rect = Rect::from_center_size(center, egui::Vec2::splat(if compact { 34. } else { 54. }));
    if people {
        paint_portrait(ui, rect, &item.name, portrait);
    } else {
        let icon = if item.id == LOCAL {
            Device::local()
        } else {
            hint.kind
        };
        icon.paint(p, rect, ui.visuals().text_color());
    }
    let color = match item.status {
        "Online" | "This device" => ONLINE,
        "Offline" => OFFLINE,
        _ => gold,
    };
    if people {
        presence(p, rect, color);
    } else {
        p.circle_filled(r.left_center() + vec2(18., 0.), 6., color);
    }
    let right = r.right() - if item.count > 0 { 51. } else { 12. };
    let area = Rect::from_min_max(
        r.min + vec2(inset + if compact { 55. } else { 87. }, 0.),
        egui::pos2(right, r.bottom()),
    );
    let name = TextStyle::Heading.resolve(ui.style());
    let painter = p.with_clip_rect(area);
    painter.text(
        area.left_top() + vec2(0., if compact { 3. } else { 10. }),
        Align2::LEFT_TOP,
        &item.name,
        FontId::new(
            if dense {
                15.
            } else if compact {
                18.
            } else {
                24.
            },
            name.family,
        ),
        if highlighted {
            gold
        } else {
            ui.visuals().text_color()
        },
    );
    painter.text(
        area.left_bottom() - vec2(0., if compact { 4. } else { 11. }),
        Align2::LEFT_BOTTOM,
        item.status,
        FontId::proportional(if dense {
            12.
        } else if compact {
            14.
        } else {
            17.
        }),
        color,
    );
    if item.count > 0 {
        paint_badge(ui, r.right_center() - vec2(26., 0.), item.count);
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
        if key == Key::F8 {
            assert!(social.settings_active());
        }
        if key == Key::Enter {
            assert!(matches!(social.drawer.page, Page::Contact(_)));
        }
        (
            social.tab == Tab::Devices,
            social.roster_active(),
            social.drawer.selected[social.tab as usize].clone(),
        )
    };
    assert_eq!(step(Key::PageDown), (true, true, Some(LOCAL.into())));
    for key in [Key::F8, Key::Enter] {
        assert_eq!(step(key), (true, false, Some(LOCAL.into())));
        assert_eq!(step(Key::Escape), (true, true, Some(LOCAL.into())));
    }
    assert_eq!(step(Key::ArrowDown), (true, true, Some(ADD.into())));
    assert!(step(Key::ArrowLeft).0);
    assert_eq!(step(Key::ArrowRight), (true, true, Some(ADD.into())));
    assert!(!step(Key::PageUp).0);
    assert!(!step(Key::Escape).1);
}

#[test]
fn action_pages_remeasure_after_short_lists_and_keep_device_code_focus() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (tx, _) = mpsc::channel(1);
    let mut social = Social {
        tab: Tab::Devices,
        devices: Some(DeviceController {
            registry: DeviceStore::at(tmp.path().to_owned()),
            plugin: "fixture".into(),
            tx,
            state: Arc::new(Mutex::new(Devices::default())),
        }),
        ..Default::default()
    };
    social.toggle();
    let frame = |s: &mut Social, key: Option<Key>| {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(760., 520.))),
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
        ctx.run(raw, |ctx| {
            s.drawer_ui(ctx, &Theme::default(), NetworkMode::Embedded);
        })
    };
    for _ in 0..4 {
        social.enter_page(Page::Invite);
        social.add_focus = true;
        for _ in 0..3 {
            frame(&mut social, None);
        }
        let focused = ctx.memory(|m| m.focused()).unwrap();
        frame(&mut social, Some(Key::ArrowUp));
        let state = &social.devices.as_ref().unwrap().state;
        state.lock().unwrap().invite = Some(Published {
            code: "ABCD-EFGH".into(),
            expires: u64::MAX,
        });
        frame(&mut social, None);
        assert_eq!(ctx.memory(|m| m.focused()), Some(focused));
        assert_eq!(social.device_code.len(), 1);
        let draft = social.device_code.clone();
        frame(&mut social, Some(Key::Tab));
        frame(&mut social, None);
        assert_eq!(ctx.memory(|m| m.focused()), Some(invite_action_id()));
        frame(&mut social, Some(Key::Tab));
        frame(&mut social, None);
        assert_eq!(ctx.memory(|m| m.focused()), Some(focused));
        assert_eq!(social.device_code, draft);
        frame(&mut social, Some(Key::ArrowLeft));
        assert!(social.device_code.is_empty());
        frame(&mut social, Some(Key::ArrowLeft));
        assert_eq!(ctx.memory(|m| m.focused()), Some(invite_action_id()));
        frame(&mut social, Some(Key::ArrowDown));
        assert_eq!(ctx.memory(|m| m.focused()), Some(focused));
        assert!(social.device_code.is_empty());
        frame(&mut social, Some(Key::Escape));
        assert!(social.roster_active());
        social.enter_page(Page::Settings);
        for _ in 0..4 {
            frame(&mut social, None);
        }
        let out = frame(&mut social, None);
        for label in ["Presence", "Networking"] {
            assert!(out.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==label && s.clip_rect.contains_rect(egui::Rect::from_min_size(t.pos,t.galley.size())))), "Clipped {label}");
        }
    }
}

#[test]
fn server_labels_fit_the_compact_device_card() {
    use buddy_widgets::connections::Device;
    let ctx = Context::default();
    for (kind, label) in [
        (Device::Server, "Server"),
        (Device::FreeBsdServer, "FreeBSD · Server"),
        (Device::FreeBsdDesktop, "FreeBSD · Desktop"),
    ] {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(288.);
                device_card(ui, "Host", DeviceHint { kind, online: Some(true) });
            });
        });
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
            if t.galley.text() == label && s.clip_rect.contains_rect(
                Rect::from_min_size(t.pos, t.galley.size())))), "Clipped {label}");
    }
}

#[test]
fn local_device_can_only_be_renamed() {
    let ctx = Context::default();
    let mut social = Social {
        tab: Tab::Devices,
        ..Default::default()
    };
    let out = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| social.details(ui, LOCAL.into()));
    });
    let text = out
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(text.contains(&"Rename"));
    assert!(!text.contains(&"Forget device"));
}

#[test]
fn roster_geometry_switches_with_input_without_changing_the_viewport() {
    let ctx = Context::default();
    let theme = Theme::default();
    for controller in [false, true, false] {
        let compact = !controller && !crate::gamescope();
        let _ = ctx.run(Default::default(), |ctx| {
            panel(ctx, &theme, "roster-test", controller, |ui| {
                assert_eq!(ui.available_width(), if compact { 288. } else { 405. });
                let entry = Entry {
                    id: LOCAL.into(),
                    name: "Desktop".into(),
                    status: "This device",
                    count: 0,
                };
                for people in [true, false] {
                    let r = row(
                        ui,
                        &entry,
                        false,
                        RosterInput::Keyboard,
                        people,
                        DeviceHint::default(),
                        None,
                    );
                    assert_eq!(r.rect.height(), if compact { 43. } else { 83. });
                }
            });
        });
    }
}

#[test]
fn desktop_drawer_preserves_footer_height_until_controller_input() {
    let mut social = Social::default();
    let closed = social.footer_height();
    social.drawer.open = true;
    assert!(social.expanded());
    assert_eq!(social.footer_height(), closed);
    social.device = Some(crate::pad::Device::Xbox);
    assert_eq!(social.footer_height(), LARGE_FOOTER);
    social.device = None;
    assert_eq!(social.footer_height(), closed);
}

#[test]
fn back_and_settings_share_a_centered_frame() {
    let ctx = Context::default();
    for controller in [false, true] {
        let desktop = compact_desktop(controller);
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(if controller { 405. } else { 320. });
                let theme = Theme::default();
                theme.apply_social(ui);
                header(ui, &theme, true, controller, |ui| {
                    Profile {
                        desktop,
                        ..Default::default()
                    }
                    .paint(ui, &theme, false);
                });
            });
        });
        let size = if desktop {
            vec2(34., 34.)
        } else {
            vec2(44., 42.)
        };
        let buttons: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect.size() == size => Some(r.rect),
                _ => None,
            })
            .collect();
        assert_eq!(buttons.len(), 2);
        assert!((buttons[0].center().y - buttons[1].center().y).abs() <= 0.5);
    }
}

#[test]
fn desktop_profile_centers_text_on_the_gear() {
    let ctx = Context::default();
    for state in ["Online", "Invisible", "Offline"] {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(320.);
                let theme = Theme::default();
                theme.apply_social(ui);
                header(ui, &theme, false, false, |ui| {
                    Profile {
                        desktop: true,
                        pointer: true,
                        name: "Player".into(),
                        state,
                        avatar: None,
                    }
                    .paint(ui, &theme, false);
                });
            });
        });
        let mut lines = vec![];
        let mut center = None;
        for shape in out.shapes {
            match shape.shape {
                egui::Shape::Text(t)
                    if matches!(t.galley.text(), "Player") || t.galley.text() == state =>
                {
                    lines.push(t.galley.mesh_bounds.translate(t.pos.to_vec2()));
                }
                egui::Shape::Rect(r) if r.rect.size() == vec2(34., 34.) => {
                    center = Some(r.rect.center().y)
                }
                _ => (),
            }
        }
        assert_eq!(lines.len(), 2);
        let gap = lines[1].top() - lines[0].bottom();
        assert!((2.5..=4.5).contains(&gap));
        assert!((lines[0].union(lines[1]).center().y - center.unwrap()).abs() <= 0.5);
    }
}

#[test]
fn roster_only_highlights_the_active_input() {
    let mut social = Social::default();
    for (mouse, device, expected) in [
        (false, Some(crate::pad::Device::Xbox), [true, false]),
        (true, None, [false, true]),
        (false, None, [true, false]),
        (false, Some(crate::pad::Device::PlayStation), [true, false]),
    ] {
        social.mouse = mouse;
        social.device = device;
        let mode = social.roster_input();
        assert_eq!(
            [mode.highlight(true, false), mode.highlight(false, true)],
            expected
        );
        assert_eq!(mode == RosterInput::Controller, device.is_some());
    }
}

#[test]
fn quick_reply_centers_each_line_and_the_whole_label() {
    let ctx = Context::default();
    for (label, lines, selected) in [("Go Ravenswatch?", 2, true), ("Hey!", 1, false)] {
        let mut button = Rect::NOTHING;
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    action(ui, label, 110., Some(selected));
                    button = ui.min_rect();
                });
            });
        });
        let text = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t),
                _ => None,
            })
            .unwrap();
        assert_eq!(text.galley.rows.len(), lines);
        let center = button.center() - text.pos;
        assert!((text.galley.rect.center().y - center.y).abs() <= 1.);
        for row in &text.galley.rows {
            assert!((row.rect().center().x - center.x).abs() <= 1.);
        }
    }
}
