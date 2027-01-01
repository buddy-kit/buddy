//! Single-line QWERTY editor and transactional anchored overlay shared by Social and hosted plugins.
use egui::{
    self, Button, Color32, Context, Id, Key, Pos2, Rect, Response, RichText, Sense, Stroke,
    TextBuffer, TextEdit, Ui, Vec2,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
};

const ROWS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl'", "zxcvbnm-._"];
const SYMBOLS: &str = "!@#$%&(),?";
const COMMANDS: [&str; 7] = ["Shift", "Space", "←", "→", "·", "Erase", "Clear"];

/// One frame of controller input. Directions are signed steps, buttons are edges.
#[derive(Default, Clone, Copy, Debug)]
pub struct Pad {
    pub horizontal: i32,
    pub vertical: i32,
    pub select: bool,
    pub erase: bool,
    pub shift: bool,
}

/// Create a fresh keyboard on each visit. The caller owns the draft and cancellation.
#[derive(Default, Clone, Debug)]
pub struct Keyboard {
    focus: Option<(usize, usize)>,
    shift: bool,
    selection: Option<CCursorRange>,
}

fn caret(at: usize) -> CCursorRange {
    CCursorRange::one(CCursor::new(at))
}

fn edit(text: &mut String, selection: CCursorRange, key: &str, limit: usize) -> CCursorRange {
    let len = text.chars().count();
    let range = selection.as_sorted_char_range();
    let mut start = range.start.min(len);
    let end = range.end.min(len);
    let value = match key {
        "←" => {
            return caret(if start == end {
                start.saturating_sub(1)
            } else {
                start
            });
        }
        "→" => {
            return caret(if start == end {
                (end + 1).min(len)
            } else {
                end
            });
        }
        "Clear" => {
            text.clear();
            return caret(0);
        }
        "Erase" => {
            if start == end {
                start = start.saturating_sub(1);
            }
            ""
        }
        "Space" => " ",
        _ => key,
    };
    if !value.is_empty() && len - (end - start) + value.chars().count() > limit {
        return selection;
    }
    text.delete_char_range(start..end);
    caret(start + text.insert_text(value, start))
}

fn columns(row: usize) -> usize {
    if row == ROWS.len() {
        COMMANDS.len() + 1
    } else {
        10
    }
}

fn navigate((row, col): (usize, usize), pad: Pad) -> (usize, usize) {
    let next = (row as i32 + pad.vertical).rem_euclid(5) as usize;
    let n = columns(next);
    let nearest = (2 * col + 1) * n / (2 * columns(row));
    (
        next,
        (nearest as i32 + pad.horizontal).rem_euclid(n as i32) as usize,
    )
}

fn key_label(row: usize, col: usize, shift: bool, submit: &str) -> String {
    let Some(chars) = ROWS.get(row) else {
        return COMMANDS.get(col).copied().unwrap_or(submit).to_owned();
    };
    let chars = if shift && row == 0 { SYMBOLS } else { chars };
    let ch = chars.as_bytes()[col] as char;
    let ch = if shift && row == 3 {
        match ch {
            '-' => ':',
            '.' => '/',
            _ => ch,
        }
    } else {
        ch
    };
    if shift { ch.to_ascii_uppercase() } else { ch }.to_string()
}

fn key_button(
    ui: &mut Ui,
    label: &str,
    [width, height]: [f32; 2],
    selected: bool,
    shift: bool,
) -> egui::Response {
    let accent = ui.visuals().hyperlink_color;
    let size = if label.chars().count() == 1 {
        18.
    } else {
        (width / 3.5).clamp(10., 16.)
    };
    let mut button = Button::new(RichText::new(label).size(size))
        .sense(Sense::click() - Sense::focusable_noninteractive())
        .selected(selected)
        .truncate();
    if selected || (shift && label == "Shift") {
        button = button.stroke(Stroke::new(if selected { 2_f32 } else { 1_f32 }, accent));
    }
    let response = ui.add_sized([width, height], button);
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(Id::new(("keyboard-test-key", label)), response.rect));
    let action = match label {
        "←" => "Move caret left",
        "→" => "Move caret right",
        "·" => "Middle dot",
        other => other,
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, action));

    response
}

impl Keyboard {
    /// Returns true on the submit key or physical Enter. Validate before committing.
    /// Use a distinct UI id scope for each field. Pass None for pointer or keyboard input.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        text: &mut String,
        hint: &str,
        limit: usize,
        submit: &str,
        pad: Option<Pad>,
    ) -> bool {
        let first = self.focus.is_none();
        let id = ui.make_persistent_id("buddy-qwerty");
        if first {
            let mut state = TextEditState::default();
            state
                .cursor
                .set_char_range(Some(caret(text.chars().count())));
            state.store(ui.ctx(), id);
            ui.memory_mut(|m| m.request_focus(id));
        }
        let compact = ui.available_width() < 520.;
        let enter = !first
            && pad.is_none()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
        let mut field = TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .font(egui::FontId::proportional(if compact { 16. } else { 22. }))
            .char_limit(limit)
            .desired_width(f32::INFINITY)
            .return_key(None)
            .show(ui);
        self.selection = field.state.cursor.char_range();
        let input = if first {
            Pad::default()
        } else {
            pad.unwrap_or_default()
        };
        let focus = navigate(self.focus.unwrap_or((1, 0)), input);
        self.focus = Some(focus);
        let mut key = None;
        let mut submitted = false;
        ui.scope(|ui| {
            let gap = if compact { 3. } else { 5. };
            ui.spacing_mut().item_spacing = egui::Vec2::splat(gap);
            ui.spacing_mut().button_padding = egui::vec2(1., 1.);
            let height = ((ui.available_height() - 4. * gap) / 5.).clamp(23., 58.);
            ui.spacing_mut().interact_size.y = height;
            for row in 0..=ROWS.len() {
                let count = columns(row);
                let width = (ui.available_width() - gap * (count - 1) as f32) / count as f32;
                ui.horizontal(|ui| {
                    for col in 0..count {
                        let label = key_label(row, col, self.shift, submit);
                        let selected = pad.is_some() && focus == (row, col);
                        let response =
                            key_button(ui, &label, [width, height], selected, self.shift);
                        if response.clicked() || (selected && input.select) {
                            submitted = row == ROWS.len() && col == COMMANDS.len();
                            key = Some(label);
                            self.focus = Some((row, col));
                        }
                    }
                });
            }
        });
        if enter || submitted {
            if text.trim().is_empty() {
                field.response.request_focus();
            } else {
                field.response.surrender_focus();
            }
            return true;
        }
        let key = if input.erase {
            Some("Erase")
        } else if input.shift {
            Some("Shift")
        } else {
            key.as_deref()
        };
        if let Some(key) = key {
            if key == "Shift" {
                self.shift = !self.shift;
            } else {
                let selection = field
                    .state
                    .cursor
                    .char_range()
                    .unwrap_or_else(|| caret(text.chars().count()));
                field
                    .state
                    .cursor
                    .set_char_range(Some(edit(text, selection, key, limit)));
                self.selection = field.state.cursor.char_range();
                field.state.store(ui.ctx(), id);
                if key.chars().count() == 1 && !matches!(key, "←" | "→") {
                    self.shift = false;
                }
            }
            ui.ctx().request_repaint();
        }
        if !field.response.has_focus() {
            field.response.request_focus();
        }
        false
    }
}

// The source-level Keyboard::show above remains compatible with the
// colleague's SDK proposal. This shell is the default integration for
// native text fields: one floating keyboard, no rearrangement of the form.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Keyboard,
    Pointer,
    Touch,
    Gamepad,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hints {
    pub select: &'static str,
    pub back: &'static str,
    pub erase: &'static str,
    pub shift: &'static str,
}
impl Default for Hints {
    fn default() -> Self {
        Self {
            select: "A",
            back: "B",
            erase: "X",
            shift: "Y",
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Input {
    pub mode: Mode,
    pub hints: Hints,
}
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub max_chars: usize,
    pub allow_blank: bool,
    pub submit: &'static str,
    pub preserve_on_back: bool,
}
impl Config {
    pub const fn name(max_chars: usize) -> Self {
        Self {
            max_chars,
            allow_blank: false,
            submit: "Done",
            preserve_on_back: false,
        }
    }
    pub const fn text(max_chars: usize) -> Self {
        Self {
            max_chars,
            allow_blank: true,
            submit: "Done",
            preserve_on_back: true,
        }
    }
    pub const fn cancel_on_back(mut self) -> Self {
        self.preserve_on_back = false;
        self
    }
    pub const fn with_submit(mut self, label: &'static str) -> Self {
        self.submit = label;
        self
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    Done,
    Back,
    ResumeTyping,
}
#[derive(Clone)]
struct Session {
    owner: Id,
    draft: String,
    keyboard: Keyboard,
    config: Config,
    anchor: Rect,
    old_selection: Option<CCursorRange>,
    pending: Pad,
    invalid: bool,
}
impl Session {
    fn valid(&self) -> bool {
        (self.config.allow_blank || !self.draft.trim().is_empty())
            && self.draft.chars().count() <= self.config.max_chars
    }
}
#[derive(Clone)]
struct Finished {
    owner: Id,
    text: String,
    selection: Option<CCursorRange>,
    reason: CloseReason,
    apply: bool,
}
fn session_key() -> Id {
    Id::new("buddy.shared.keyboard.session.v1")
}
fn input_key() -> Id {
    Id::new("buddy.shared.keyboard.input.v1")
}
fn finished_key() -> Id {
    Id::new("buddy.shared.keyboard.finished.v1")
}
pub fn set_input(ctx: &Context, input: Input) {
    ctx.data_mut(|d| d.insert_temp(input_key(), input));
}
pub fn input(ctx: &Context) -> Input {
    ctx.data(|d| d.get_temp::<Input>(input_key()))
        .unwrap_or_default()
}
pub fn is_open(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<Session>(session_key()).is_some())
}
fn take_session(ctx: &Context) -> Option<Session> {
    ctx.data_mut(|d| {
        let value = d.get_temp::<Session>(session_key());
        d.remove::<Session>(session_key());
        value
    })
}
fn finish(ctx: &Context, session: Session, reason: CloseReason) {
    let apply = reason != CloseReason::Back || session.config.preserve_on_back;
    let select = if !apply {
        session.old_selection
    } else {
        session
            .keyboard
            .selection
            .or_else(|| Some(caret(session.draft.chars().count())))
    };
    ctx.data_mut(|d| {
        d.insert_temp(
            finished_key(),
            Finished {
                owner: session.owner,
                text: session.draft,
                selection: select,
                reason,
                apply,
            },
        )
    });
    ctx.memory_mut(|m| m.request_focus(session.owner));
    ctx.request_repaint();
}
pub fn cancel(ctx: &Context) -> bool {
    if let Some(session) = take_session(ctx) {
        finish(ctx, session, CloseReason::Back);
        true
    } else {
        false
    }
}
/// True if Back was consumed, so the existing input router must not also
/// navigate out of a page. Bumpers, tabs, device and menu shortcuts are untouched.
#[derive(Clone, Copy, Debug, Default)]
pub struct Capture {
    pub back: bool,
}
fn process(ctx: &Context, events: &mut Vec<egui::Event>, source: Input) -> Capture {
    set_input(ctx, source);
    let Some(mut session) = take_session(ctx) else {
        return Capture::default();
    };
    // A foreground Area avoids egui Modal's stale one-frame focus lock when the
    // user returns to physical typing. The adapter owns outside presses while
    // active, so one click closes the keyboard rather than activating a form.
    let overlay_id = Id::new(("buddy.shared.keyboard.modal", session.owner));
    let bounds = ctx
        .memory(|m| m.area_rect(overlay_id))
        .unwrap_or_else(|| placement(session.anchor, ctx.content_rect()));
    let outside = events.iter().any(|e| match e {
        egui::Event::PointerButton {
            pos, pressed: true, ..
        } => !bounds.contains(*pos),
        egui::Event::Touch {
            phase: egui::TouchPhase::Start,
            pos,
            ..
        } => !bounds.contains(*pos),
        _ => false,
    });
    if outside {
        events.retain(|e| {
            !matches!(
                e,
                egui::Event::PointerButton { .. } | egui::Event::Touch { .. }
            )
        });
        finish(ctx, session, CloseReason::Back);
        return Capture::default();
    }
    let pressed = |key| {
        events
            .iter()
            .any(|e| matches!(e,egui::Event::Key{key:k,pressed:true,..}if *k==key))
    };
    if pressed(Key::Escape) {
        events.retain(|e| {
            !matches!(
                e,
                egui::Event::Key {
                    key: Key::Escape,
                    ..
                }
            )
        });
        finish(ctx, session, CloseReason::Back);
        return Capture { back: true };
    }
    if [Key::F7, Key::F1, Key::PageUp, Key::PageDown, Key::Tab]
        .into_iter()
        .any(pressed)
        && source.mode == Mode::Gamepad
    {
        finish(ctx, session, CloseReason::Back);
        return Capture::default();
    }
    if source.mode == Mode::Keyboard {
        let physical = events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key { pressed: true, .. }
                    | egui::Event::Text(_)
                    | egui::Event::Paste(_)
                    | egui::Event::Ime(_)
            )
        });
        if physical {
            if pressed(Key::Enter) {
                events.retain(|e| {
                    !matches!(
                        e,
                        egui::Event::Key {
                            key: Key::Enter,
                            ..
                        }
                    )
                });
                if session.valid() {
                    finish(ctx, session, CloseReason::Done);
                    return Capture::default();
                }
                session.invalid = true;
            } else {
                // Transition to the ordinary editor, without invoking the
                // owning save/send action; the physical event gets there once.
                finish(ctx, session, CloseReason::ResumeTyping);
                return Capture::default();
            }
        }
    }
    if source.mode == Mode::Gamepad {
        let keys = [
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::ArrowUp,
            Key::ArrowDown,
            Key::Enter,
            Key::F8,
            Key::F9,
        ];
        for e in events.iter() {
            let egui::Event::Key {
                key,
                pressed: true,
                repeat,
                ..
            } = e
            else {
                continue;
            };
            match key {
                Key::ArrowLeft => session.pending.horizontal -= 1,
                Key::ArrowRight => session.pending.horizontal += 1,
                Key::ArrowUp => session.pending.vertical -= 1,
                Key::ArrowDown => session.pending.vertical += 1,
                Key::Enter if !repeat => session.pending.select = true,
                Key::F8 if !repeat => session.pending.erase = true,
                Key::F9 if !repeat => session.pending.shift = true,
                _ => {}
            }
        }
        events.retain(|e| !matches!(e,egui::Event::Key{key,..}if keys.contains(key)));
    }
    ctx.data_mut(|d| d.insert_temp(session_key(), session));
    Capture::default()
}
/// Call after the application's existing input adapter and before any form navigation.
/// The widget never samples gamepad hardware itself.
pub fn capture_raw(ctx: &Context, raw: &mut egui::RawInput, source: Input) -> Capture {
    process(ctx, &mut raw.events, source)
}
/// Alternative for existing adapters working with egui InputState. Use once,
/// before form controls; never call both capture variants for one frame.
pub fn capture_context(ctx: &Context, source: Input) -> Capture {
    let mut events = ctx.input_mut(|i| std::mem::take(&mut i.events));
    let result = process(ctx, &mut events, source);
    ctx.input_mut(|i| i.events = events);
    result
}
#[derive(Clone, Copy, Debug, Default)]
pub struct FieldGate {
    open: bool,
    pub outcome: Option<CloseReason>,
}
/// Before rendering a native TextEdit, choose an explicit stable Id.
/// entry indicates an explicit request to start editing, such as Rename.
pub fn before_field(ctx: &Context, id: Id, value: &mut String, entry: bool) -> FieldGate {
    let mut result = FieldGate::default();
    let pending = ctx.data_mut(|d| {
        let p = d.get_temp::<Finished>(finished_key());
        if p.as_ref().is_some_and(|p| p.owner == id) {
            d.remove::<Finished>(finished_key());
            p
        } else {
            None
        }
    });
    if let Some(p) = pending {
        if p.apply {
            *value = p.text;
        }
        let mut state = TextEditState::load(ctx, id).unwrap_or_default();
        state.cursor.set_char_range(p.selection);
        state.store(ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
        result.outcome = Some(p.reason);
    }
    let source = input(ctx);
    if !is_open(ctx) && result.outcome.is_none() {
        let confirm = source.mode == Mode::Gamepad
            && ctx.memory(|m| m.has_focus(id))
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
        result.open = confirm || (entry && matches!(source.mode, Mode::Gamepad | Mode::Touch));
    }
    result
}
#[derive(Clone, Copy, Debug, Default)]
pub struct FieldResult {
    pub active: bool,
    pub outcome: Option<CloseReason>,
}
/// Render only after the native field. The floating Area adds no space to its
/// containing Ui. The caller treats Done as a draft, not a save or send.
pub fn after_field(
    ui: &mut Ui,
    field: &Response,
    value: &str,
    config: Config,
    gate: FieldGate,
) -> FieldResult {
    let ctx = ui.ctx().clone();
    let source = input(&ctx);
    if (gate.open || (source.mode == Mode::Touch && field.clicked()))
        && !is_open(&ctx)
        && gate.outcome.is_none()
    {
        let old = TextEditState::load(&ctx, field.id).and_then(|s| s.cursor.char_range());
        ctx.data_mut(|d| {
            d.insert_temp(
                session_key(),
                Session {
                    owner: field.id,
                    draft: value.into(),
                    keyboard: Keyboard::default(),
                    config,
                    anchor: field.rect,
                    old_selection: old,
                    pending: Default::default(),
                    invalid: false,
                },
            )
        });
        ctx.request_repaint();
    }
    let active = ctx.data(|d| {
        d.get_temp::<Session>(session_key())
            .is_some_and(|s| s.owner == field.id)
    });
    if active {
        show(&ctx, field.rect, source);
    }
    FieldResult {
        active,
        outcome: gate.outcome,
    }
}
/// Pure placement: prefer below, then above, then clamp over the field only
/// when neither side has enough room.
pub fn placement(anchor: Rect, viewport: Rect) -> Rect {
    let inset = viewport.shrink(5.);
    let w = inset.width().min(440.).max(1.);
    let h = inset.height().min(264.).max(1.);
    let below = anchor.bottom() + 5.;
    let above = anchor.top() - h - 5.;
    let y = if below + h <= inset.bottom() {
        below
    } else if above >= inset.top() {
        above
    } else {
        (anchor.center().y - h / 2.).clamp(inset.top(), (inset.bottom() - h).max(inset.top()))
    };
    let x = anchor
        .left()
        .clamp(inset.left(), (inset.right() - w).max(inset.left()));
    Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h))
}
fn show(ctx: &Context, anchor: Rect, source: Input) {
    let Some(mut session) = take_session(ctx) else {
        return;
    };
    session.anchor = anchor;
    let rect = placement(anchor, ctx.content_rect());
    let modal_id = Id::new(("buddy.shared.keyboard.modal", session.owner));
    let mut done = None;
    let margin = 7.;
    let content_w = (rect.width() - 2. * margin).max(1.);
    let height = (rect.height() - 2. * margin - 26.).max(100.);
    let pending = source
        .mode
        .eq(&Mode::Gamepad)
        .then(|| std::mem::take(&mut session.pending));
    egui::Area::new(modal_id)
        .kind(egui::UiKind::Popup)
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .movable(false)
        .interactable(true)
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(&ctx.style())
                .inner_margin(margin as i8)
                .show(ui, |ui| {
                    ui.set_width(content_w);
                    ui.spacing_mut().item_spacing = Vec2::new(4., 2.);
                    ui.set_max_height(height);
                    let before = session.draft.clone();
                    let submit = session.keyboard.show(
                        ui,
                        &mut session.draft,
                        "",
                        session.config.max_chars,
                        session.config.submit,
                        pending,
                    );
                    if before != session.draft {
                        session.invalid = false;
                    }
                    if submit {
                        if session.valid() {
                            done = Some(CloseReason::Done);
                        } else {
                            session.invalid = true;
                        }
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                Button::new("Back")
                                    .sense(Sense::click() - Sense::focusable_noninteractive()),
                            )
                            .clicked()
                        {
                            done = Some(CloseReason::Back);
                        }
                        if session.invalid {
                            ui.colored_label(
                                Color32::LIGHT_RED,
                                if session.draft.trim().is_empty() {
                                    "Enter a name."
                                } else {
                                    "Text exceeds limit."
                                },
                            );
                        } else if source.mode == Mode::Gamepad {
                            ui.small(format!(
                                "{} Select · {} Erase · {} Shift · {} Back",
                                source.hints.select,
                                source.hints.erase,
                                source.hints.shift,
                                source.hints.back
                            ));
                        } else {
                            ui.small(format!(
                                "{}/{}",
                                session.draft.chars().count(),
                                session.config.max_chars
                            ));
                        }
                    });
                });
        });
    if let Some(reason) = done {
        finish(ctx, session, reason);
    } else {
        ctx.data_mut(|d| d.insert_temp(session_key(), session));
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_geometry_clamps_handheld_desktop_and_compact_windows() {
        for size in [
            Vec2::new(1280., 800.),
            Vec2::new(1920., 1080.),
            Vec2::new(720., 412.),
            Vec2::new(330., 220.),
        ] {
            let viewport = Rect::from_min_size(Pos2::ZERO, size);
            for anchor in [
                Rect::from_min_size(Pos2::new(20., 20.), Vec2::new(150., 34.)),
                Rect::from_min_size(Pos2::new(size.x - 110., size.y - 45.), Vec2::new(100., 34.)),
            ] {
                assert!(viewport.contains_rect(placement(anchor, viewport)));
            }
        }
    }
    #[test]
    fn overlay_transaction_and_input_routing_preserve_native_field() {
        let ctx = Context::default();
        let id = Id::new("rename-fixture");
        let mut value = "Beowulf · Dragonfire".to_owned();
        fn key(key: Key) -> egui::Event {
            egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }
        }
        let pointer = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let step =
            |value: &mut String, mode, events: Vec<egui::Event>, entry: bool, config: Config| {
                let mut raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 800.))),
                    focused: true,
                    events,
                    ..Default::default()
                };
                let capture = capture_raw(
                    &ctx,
                    &mut raw,
                    Input {
                        mode,
                        ..Default::default()
                    },
                );
                let mut rect = Rect::NOTHING;
                let mut result = FieldResult::default();
                let _ = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let gate = before_field(ctx, id, value, entry);
                        let field = ui.add_sized(
                            [240., 34.],
                            TextEdit::singleline(value).id(id).char_limit(80),
                        );
                        rect = field.rect;
                        result = after_field(ui, &field, value, config, gate);
                    });
                });
                (rect, result, capture)
            };
        let name = Config::name(80);
        let chat = Config::text(80);
        let baseline = step(&mut value, Mode::Keyboard, vec![], false, name).0;
        assert!(!is_open(&ctx));
        let opened = step(&mut value, Mode::Gamepad, vec![key(Key::Enter)], true, name);
        assert!(opened.1.active && is_open(&ctx));
        assert_eq!(opened.0, baseline);
        let session = ctx.data(|d| d.get_temp::<Session>(session_key())).unwrap();
        assert_eq!(session.draft, value);
        assert_eq!(
            session.keyboard.selection.unwrap().single().unwrap().index,
            value.chars().count()
        );
        step(
            &mut value,
            Mode::Gamepad,
            vec![key(Key::Enter)],
            false,
            name,
        );
        assert_eq!(value, "Beowulf · Dragonfire");
        let session = ctx.data(|d| d.get_temp::<Session>(session_key())).unwrap();
        assert_eq!(session.draft, "Beowulf · Dragonfireq");
        let back = step(
            &mut value,
            Mode::Gamepad,
            vec![key(Key::Escape)],
            false,
            name,
        );
        assert!(back.2.back && matches!(back.1.outcome, Some(CloseReason::Back)));
        assert_eq!(value, "Beowulf · Dragonfire");
        assert!(!is_open(&ctx));
        assert!(ctx.memory(|m| m.has_focus(id)));
        // Controller Review/Done is the last command, and wrapping from
        // Q to the number row and left on the command row reaches it.
        step(&mut value, Mode::Gamepad, vec![], true, name);
        step(
            &mut value,
            Mode::Gamepad,
            vec![key(Key::Enter)],
            false,
            name,
        );
        for k in [Key::ArrowUp, Key::ArrowUp, Key::ArrowLeft, Key::Enter] {
            step(&mut value, Mode::Gamepad, vec![key(k)], false, name);
        }
        let done = step(&mut value, Mode::Gamepad, vec![], false, name);
        assert_eq!(done.1.outcome, Some(CloseReason::Done));
        assert_eq!(value, "Beowulf · Dragonfireq");
        step(&mut value, Mode::Gamepad, vec![], true, chat);
        step(
            &mut value,
            Mode::Gamepad,
            vec![key(Key::Enter)],
            false,
            chat,
        );
        let resumed = step(
            &mut value,
            Mode::Keyboard,
            vec![egui::Event::Text("!".into())],
            false,
            chat,
        );
        assert_eq!(resumed.1.outcome, Some(CloseReason::ResumeTyping));
        assert_eq!(value, "Beowulf · Dragonfireqq!");
        assert!(!is_open(&ctx));
        step(&mut value, Mode::Pointer, vec![], true, chat);
        assert!(!is_open(&ctx));
        // Pointer and touch operate the exact same key grid; mouse-only mode
        // never opens a new OSK on its own.
        step(&mut value, Mode::Gamepad, vec![], true, chat);
        step(&mut value, Mode::Pointer, vec![], false, chat);
        let dot = ctx
            .data(|d| d.get_temp::<Rect>(Id::new(("keyboard-test-key", "·"))))
            .unwrap()
            .center();
        step(
            &mut value,
            Mode::Pointer,
            vec![egui::Event::PointerMoved(dot), pointer(dot, true)],
            false,
            chat,
        );
        step(
            &mut value,
            Mode::Pointer,
            vec![pointer(dot, false)],
            false,
            chat,
        );
        let session = ctx.data(|d| d.get_temp::<Session>(session_key())).unwrap();
        assert_eq!(session.draft, "Beowulf · Dragonfireqq!·");
        step(
            &mut value,
            Mode::Pointer,
            vec![pointer(Pos2::new(1200., 700.), true)],
            false,
            chat,
        );
        assert!(!is_open(&ctx));
        assert_eq!(value, "Beowulf · Dragonfireqq!·");
        step(&mut value, Mode::Touch, vec![], true, chat);
        step(&mut value, Mode::Touch, vec![], false, chat);
        let q = ctx
            .data(|d| d.get_temp::<Rect>(Id::new(("keyboard-test-key", "q"))))
            .unwrap()
            .center();
        let touch = |phase| egui::Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(1),
            phase,
            pos: q,
            force: None,
        };
        step(
            &mut value,
            Mode::Touch,
            vec![
                egui::Event::PointerMoved(q),
                touch(egui::TouchPhase::Start),
                pointer(q, true),
            ],
            false,
            chat,
        );
        step(
            &mut value,
            Mode::Touch,
            vec![touch(egui::TouchPhase::End), pointer(q, false)],
            false,
            chat,
        );
        let session = ctx.data(|d| d.get_temp::<Session>(session_key())).unwrap();
        assert_eq!(session.draft, "Beowulf · Dragonfireqq!·q");
        step(
            &mut value,
            Mode::Gamepad,
            vec![key(Key::Escape)],
            false,
            chat,
        );
        assert_eq!(value, "Beowulf · Dragonfireqq!·q");
    }
    #[test]
    fn correct_a_typo_and_recreate_an_automatic_name() {
        let mut name = "Beowulf".to_owned();
        let mut pos = caret(7);
        for key in ["Space", "·", "Space", "Dragonfre", "←", "←", "i"] {
            pos = edit(&mut name, pos, key, 80);
        }
        assert_eq!(name, "Beowulf · Dragonfire");
        pos = edit(&mut name, pos, "→", 80);
        edit(&mut name, pos, "Erase", 80);
        assert_eq!(name, "Beowulf · Dragonfie");
    }

    #[test]
    fn unicode_boundaries_and_deliberate_selection_at_the_limit() {
        let mut name = "Éclair 🐉".to_owned();
        for (start, key) in [(0, "Erase"), (0, "←"), (8, "→"), (8, "x")] {
            assert_eq!(edit(&mut name, caret(start), key, 8), caret(start));
        }
        assert_eq!(name, "Éclair 🐉");
        let selected = CCursorRange::two(CCursor::new(8), CCursor::new(7));
        let pos = edit(&mut name, selected, "·", 8);
        assert_eq!(name, "Éclair ·");
        edit(&mut name, pos, "Erase", 8);
        assert_eq!(name, "Éclair ");
        edit(&mut name, caret(1), "Clear", 8);
        assert!(name.is_empty());
    }
}
