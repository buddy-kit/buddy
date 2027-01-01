//! Single-line QWERTY editor shared by Social and hosted plugins.
use egui::{
    Button, Key, RichText, Sense, Stroke, TextBuffer, TextEdit, Ui,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
};

const ROWS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl'", "zxcvbnm-._"];
const SYMBOLS: &str = "!@#$%&(),?";
const COMMANDS: [&str; 7] = ["Shift", "Space", "←", "→", "·", "Erase", "Clear"];

/// One frame of controller input. Directions are signed steps, buttons are edges.
#[derive(Default, Clone, Copy)]
pub struct Pad {
    pub horizontal: i32,
    pub vertical: i32,
    pub select: bool,
    pub erase: bool,
    pub shift: bool,
}

/// Create a fresh keyboard on each visit. The caller owns the draft and cancellation.
#[derive(Default)]
pub struct Keyboard {
    focus: Option<(usize, usize)>,
    shift: bool,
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
    if len - (end - start) + value.chars().count() > limit {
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
        let mut field = TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .font(egui::FontId::proportional(if compact { 16. } else { 22. }))
            .char_limit(limit)
            .desired_width(f32::INFINITY)
            .show(ui);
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
        let enter = !first && pad.is_none() && ui.input(|i| i.key_pressed(Key::Enter));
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

#[cfg(test)]
mod tests {
    use super::*;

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
