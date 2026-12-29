//! Opt-in host notifications; old and standalone plugins still paint locally.
use serde::{Deserialize, Serialize};

pub const MAX_NOTICES: usize = 8;
pub const MAX_MESSAGE_BYTES: usize = 512;
const ACTIVE: &str = "buddy.notifications.active";
const QUEUE: &str = "buddy.notifications.queue";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Info,
    Success,
    Warning,
    Error,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Notice {
    pub kind: Kind,
    pub message: String,
}
impl Notice {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        let message = message.into();
        let mut text = String::new();
        for c in message.chars() {
            let c = if c.is_control() { ' ' } else { c };
            if text.len() + c.len_utf8() > MAX_MESSAGE_BYTES {
                break;
            }
            text.push(c);
        }
        Self {
            kind,
            message: text.trim().to_owned(),
        }
    }
    pub fn valid(&self) -> bool {
        !self.message.trim().is_empty()
            && self.message.len() <= MAX_MESSAGE_BYTES
            && !self.message.chars().any(char::is_control)
    }
}
pub(crate) fn negotiate(ctx: &egui::Context, enabled: bool) {
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::new(ACTIVE), enabled);
        d.remove_temp::<Vec<Notice>>(egui::Id::new(QUEUE));
    });
}
pub fn available(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::new(ACTIVE)))
        .unwrap_or(false)
}
/// Returns true when host owns notification display; false means draw the usual
/// standalone toast. A negotiated bounded queue intentionally drops duplicates.
pub fn send(ctx: &egui::Context, notice: Notice) -> bool {
    if !available(ctx) {
        return false;
    }
    if !notice.valid() {
        return true;
    }
    ctx.data_mut(|d| {
        let queue = d.get_temp_mut_or_default::<Vec<Notice>>(egui::Id::new(QUEUE));
        if !queue.contains(&notice) && queue.len() < MAX_NOTICES {
            queue.push(notice);
        }
    });
    true
}
pub(crate) fn drain(ctx: &egui::Context) -> Vec<Notice> {
    ctx.data_mut(|d| d.remove_temp::<Vec<Notice>>(egui::Id::new(QUEUE)))
        .unwrap_or_default()
}
