//! Buddy owns presentation and determines whether a notification is local or
//! native. Plugin-supplied diagnostic/message text never reaches OS banners.
use crate::theme::Theme;
use buddy_plugin_api::notifications::{Kind, Notice};
use eframe::egui::{self, Color32, RichText};
use std::{
    collections::VecDeque,
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};

const LIFE: Duration = Duration::from_secs(7);
const IN_APP_LIMIT: usize = 3;
const RECENT_LIMIT: usize = 64;

#[derive(Clone)]
struct Item {
    source: String,
    notice: Notice,
    created: Instant,
}
struct NativeWorker {
    send: SyncSender<Item>,
    failed: Receiver<Item>,
}

#[derive(Default)]
pub struct Notifications {
    active: VecDeque<Item>,
    recent: VecDeque<Item>,
    worker: Option<NativeWorker>,
    last_os: Option<Instant>,
}
impl Notifications {
    /// The caller decides focus across Buddy's native root and chat windows.
    /// Only the in-app body is allowed to contain a plugin/user message.
    pub fn push(&mut self, source: &str, notice: Notice, focused: bool) {
        let notice = Notice::new(notice.kind, notice.message);
        if !notice.valid() {
            return;
        }
        let source: String = source
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        let item = Item {
            source,
            notice,
            created: Instant::now(),
        };
        if !self.remember(&item) {
            return;
        }
        if focused {
            self.enqueue(item);
            return;
        }
        // Burst coalescing: a dozen game/player updates should not flood the OS.
        if self
            .last_os
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        self.last_os = Some(item.created);
        if self.worker.is_none() {
            self.worker = NativeWorker::start();
        }
        match self.worker.as_ref() {
            Some(worker) => {
                if let Err(e) = worker.send.try_send(item) {
                    match e {
                        mpsc::TrySendError::Full(item) | mpsc::TrySendError::Disconnected(item) => {
                            self.enqueue(item)
                        }
                    }
                }
            }
            None => self.enqueue(item),
        }
    }
    fn remember(&mut self, item: &Item) -> bool {
        self.recent
            .retain(|v| item.created.saturating_duration_since(v.created) < LIFE);
        if self
            .recent
            .iter()
            .any(|v| v.source == item.source && v.notice == item.notice)
        {
            return false;
        }
        if self.recent.len() == RECENT_LIMIT {
            self.recent.pop_front();
        }
        self.recent.push_back(item.clone());
        true
    }
    fn enqueue(&mut self, item: Item) {
        self.active.retain(|v| v.created.elapsed() < LIFE);
        if self.active.len() == IN_APP_LIMIT {
            self.active.pop_front();
        }
        self.active.push_back(item);
    }
    pub fn show(&mut self, ctx: &egui::Context, theme: &Theme) {
        let failed: Vec<_> = self
            .worker
            .as_ref()
            .map(|w| w.failed.try_iter().collect())
            .unwrap_or_default();
        for mut item in failed {
            item.created = Instant::now();
            self.enqueue(item);
        }
        self.active.retain(|v| v.created.elapsed() < LIFE);
        if self.active.is_empty() {
            return;
        }
        let width = (ctx.content_rect().width() - 30.).clamp(100., 310.);
        let mut dismiss = None;
        egui::Area::new(egui::Id::new((
            "buddy.host.notifications",
            ctx.viewport_id(),
        )))
        .order(egui::Order::Foreground)
        .movable(false)
        .anchor(egui::Align2::RIGHT_BOTTOM, [-12., -40.])
        .show(ctx, |ui| {
            theme.apply_social(ui);
            ui.spacing_mut().item_spacing.y = 5.;
            for (index, item) in self.active.iter().enumerate() {
                theme.social_frame(ui.style()).show(ui, |ui| {
                    ui.set_width(width - 12.);
                    ui.horizontal_top(|ui| {
                        let color = match item.notice.kind {
                            Kind::Info => ui.visuals().hyperlink_color,
                            Kind::Success => Color32::from_rgb(74, 180, 118),
                            Kind::Warning => Color32::from_rgb(237, 189, 105),
                            Kind::Error => Color32::LIGHT_RED,
                        };
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(16., 17.), egui::Sense::hover());
                        mark(ui, rect, item.notice.kind, color);
                        let text_width = (ui.available_width() - 20.).max(44.);
                        ui.allocate_ui_with_layout(
                            egui::vec2(text_width, 0.),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                if !item.source.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&item.source).size(11.).weak(),
                                        )
                                        .truncate(),
                                    );
                                }
                                ui.add(
                                    egui::Label::new(RichText::new(&item.notice.message).size(13.))
                                        .wrap(),
                                );
                            },
                        );
                        let (r, action) =
                            ui.allocate_exact_size(egui::vec2(16., 17.), egui::Sense::click());
                        let c = r.center();
                        let stroke = egui::Stroke::new(1.4_f32, ui.visuals().text_color());
                        ui.painter()
                            .line_segment([c - egui::vec2(4., 4.), c + egui::vec2(4., 4.)], stroke);
                        ui.painter().line_segment(
                            [c - egui::vec2(-4., 4.), c + egui::vec2(-4., 4.)],
                            stroke,
                        );
                        if action.on_hover_text("Dismiss").clicked() {
                            dismiss = Some(index);
                        }
                    });
                });
            }
        });
        if let Some(i) = dismiss {
            self.active.remove(i);
        }
        if let Some(item) = self.active.front() {
            ctx.request_repaint_after(LIFE.saturating_sub(item.created.elapsed()));
        }
    }
}
fn mark(ui: &egui::Ui, r: egui::Rect, kind: Kind, color: Color32) {
    let c = r.center();
    let stroke = egui::Stroke::new(1.5_f32, color);
    let p = ui.painter();
    p.circle_stroke(c, 6., stroke);
    match kind {
        Kind::Success => {
            p.line_segment([c + egui::vec2(-3., 0.), c + egui::vec2(-1., 3.)], stroke);
            p.line_segment([c + egui::vec2(-1., 3.), c + egui::vec2(4., -3.)], stroke);
        }
        Kind::Error => {
            p.line_segment([c - egui::vec2(3., 3.), c + egui::vec2(3., 3.)], stroke);
            p.line_segment([c - egui::vec2(-3., 3.), c + egui::vec2(-3., 3.)], stroke);
        }
        _ => {
            p.line_segment([c + egui::vec2(0., -3.), c + egui::vec2(0., 1.)], stroke);
            p.circle_filled(c + egui::vec2(0., 3.), 0.9, color);
        }
    }
}
impl NativeWorker {
    fn start() -> Option<Self> {
        let (send, rx) = mpsc::sync_channel::<Item>(12);
        let (failed, receive) = mpsc::sync_channel::<Item>(12);
        std::thread::Builder::new()
            .name("buddy-os-notice".into())
            .spawn(move || {
                while let Ok(item) = rx.recv() {
                    // Notification content is deliberately generic: no nicknames,
                    // chat text, game telemetry, paths, or diagnostic strings.
                    if show_native().is_err() {
                        let _ = failed.try_send(item);
                    }
                }
            })
            .ok()?;
        Some(Self {
            send,
            failed: receive,
        })
    }
}
fn show_native() -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    notify_rust::set_application("io.dk2b.Buddy").map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let mut n = notify_rust::Notification::new();
    n.appname("Buddy")
        .summary("Buddy")
        .body("New activity. Open Buddy to view details.");
    #[cfg(target_os = "windows")]
    {
        // The current installer registers the executable-path AppID in Start.
        // Use the installed sibling for portable demos, never a different app ID.
        // No shortcut or registry modification is necessary.
        let installed = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .map(|p| p.join("Programs").join("Buddy Platform").join("buddy.exe"))
            .filter(|p| p.is_file());
        if let Some(path) = installed.or_else(|| std::env::current_exe().ok()) {
            if let Some(id) = path.to_str() {
                n.app_id(id);
            }
        }
    }
    n.show()
        .map(|_| ())
        .map_err(|e| anyhow::anyhow!(e.to_string()))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn focused_toasts_bound_dedupe_and_do_not_launch_native_worker() {
        let mut q = Notifications::default();
        for msg in ["a", "a", "b", "c", "d"] {
            q.push("Synthetic", Notice::new(Kind::Info, msg), true);
        }
        assert_eq!(q.active.len(), 3);
        assert_eq!(q.active[0].notice.message, "b");
        assert!(q.worker.is_none());
    }
    #[test]
    fn focused_toast_geometry_renders_without_mutating_host_style() {
        let ctx = egui::Context::default();
        let mut q = Notifications::default();
        q.push(
            "Test",
            Notice::new(Kind::Success, "Synthetic notification"),
            true,
        );
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("Host");
            });
            q.show(ctx, &Theme::default());
        });
        assert!(!output.shapes.is_empty());
        assert!(q.worker.is_none());
    }
}
