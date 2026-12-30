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
    peer: Option<String>,
}
struct NativeWorker {
    send: SyncSender<(Item, Option<egui::Context>)>,
    failed: Receiver<Item>,
    activated: Receiver<String>,
}

#[derive(Default)]
pub struct Notifications {
    active: VecDeque<Item>,
    recent: VecDeque<Item>,
    worker: Option<NativeWorker>,
    last_os: Option<Instant>,
    local_activation: Option<String>,
}
impl Notifications {
    /// The caller decides focus across Buddy's native root and chat windows.
    /// Only the in-app body is allowed to contain a plugin/user message.
    pub fn push(&mut self, source: &str, notice: Notice, focused: bool) {
        self.push_item(source, notice, focused, None, None);
    }
    pub fn push_chat(&mut self, ctx: &egui::Context, peer: String, notice: Notice, focused: bool) {
        self.push_item("Chat", notice, focused, Some(peer), Some(ctx.clone()));
    }
    fn push_item(
        &mut self,
        source: &str,
        notice: Notice,
        focused: bool,
        peer: Option<String>,
        ctx: Option<egui::Context>,
    ) {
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
            peer,
        };
        if item.peer.is_none() && !self.remember(&item) {
            return;
        }
        if focused {
            self.enqueue(item);
            return;
        }
        // Burst coalescing: a dozen game/player updates should not flood the OS.
        if item.peer.is_none()
            && self
                .last_os
                .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        if item.peer.is_none() {
            self.last_os = Some(item.created);
        }
        if self.worker.is_none() {
            self.worker = NativeWorker::start();
        }
        match self.worker.as_ref() {
            Some(worker) => {
                if let Err(e) = worker.send.try_send((item, ctx)) {
                    match e {
                        mpsc::TrySendError::Full((item, _))
                        | mpsc::TrySendError::Disconnected((item, _)) => self.enqueue(item),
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
    pub fn take_activation(&mut self) -> Option<String> {
        self.local_activation
            .take()
            .or_else(|| self.worker.as_ref()?.activated.try_recv().ok())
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
        let mut activate = None;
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
                                if let Some(peer) = &item.peer {
                                    if ui.link("Open chat").clicked() {
                                        activate = Some(peer.clone());
                                        dismiss = Some(index);
                                    }
                                }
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
        if let Some(peer) = activate {
            self.local_activation = Some(peer);
            ctx.request_repaint();
        }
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
        let (send, rx) = mpsc::sync_channel::<(Item, Option<egui::Context>)>(12);
        let (failed, receive) = mpsc::sync_channel::<Item>(12);
        let (activated_tx, activated) = mpsc::sync_channel::<String>(32);
        std::thread::Builder::new()
            .name("buddy-os-notice".into())
            .spawn(move || {
                // Each OS handle waits independently: one friend's unanswered
                // toast must not block another friend's notification.
                let mut waits = Vec::<std::thread::JoinHandle<()>>::new();
                while let Ok((item, ctx)) = rx.recv() {
                    waits.retain(|w| !w.is_finished());
                    if item.peer.is_none() {
                        if show_native(false).is_err() {
                            let _ = failed.try_send(item);
                        }
                        continue;
                    }
                    if waits.len() >= 12 {
                        let _ = failed.try_send(item);
                        continue;
                    }
                    let tx = activated_tx.clone();
                    let failed = failed.clone();
                    waits.push(std::thread::spawn(move || match show_native(true) {
                        Ok(handle) => {
                            let peer = item.peer.expect("chat notice");
                            let _ = handle.wait_for_response(
                                |response: &notify_rust::NotificationResponse| {
                                    if chat_clicked(response) && tx.try_send(peer).is_ok() {
                                        if let Some(ctx) = &ctx {
                                            ctx.request_repaint_of(egui::ViewportId::ROOT);
                                        }
                                    }
                                },
                            );
                        }
                        Err(_) => {
                            let _ = failed.try_send(item);
                            if let Some(ctx) = &ctx {
                                ctx.request_repaint_of(egui::ViewportId::ROOT);
                            }
                        }
                    }));
                }
            })
            .ok()?;
        Some(Self {
            send,
            failed: receive,
            activated,
        })
    }
}
fn chat_clicked(response: &notify_rust::NotificationResponse) -> bool {
    matches!(response, notify_rust::NotificationResponse::Default)
        || matches!(response, notify_rust::NotificationResponse::Action(id) if id == "open-chat" || id == "default")
}
fn show_native(chat: bool) -> anyhow::Result<notify_rust::NotificationHandle> {
    #[cfg(target_os = "macos")]
    notify_rust::set_application("io.dk2b.Buddy").map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let mut n = notify_rust::Notification::new();
    n.appname("Buddy").summary("Buddy").body(if chat {
        "New message. Open Buddy to view."
    } else {
        "New activity. Open Buddy to view details."
    });
    if chat {
        #[cfg(target_os = "linux")]
        n.action("default", "Open chat");
        n.action("open-chat", "Open chat");
    }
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
    n.show().map_err(|e| anyhow::anyhow!(e.to_string()))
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
    fn activation_is_exact_peer_and_dismiss_is_not_activation() {
        let ctx = egui::Context::default();
        let mut q = Notifications::default();
        for peer in ["profile-one", "profile-two"] {
            q.push_chat(
                &ctx,
                peer.to_owned(),
                Notice::new(Kind::Info, "New message from SameName"),
                true,
            );
        }
        assert_eq!(q.active.len(), 2);
        assert_ne!(q.active[0].peer, q.active[1].peer);
        q.local_activation = q.active[1].peer.clone();
        assert_eq!(q.take_activation().as_deref(), Some("profile-two"));
        assert!(q.take_activation().is_none());
        assert!(chat_clicked(&notify_rust::NotificationResponse::Default));
        assert!(chat_clicked(&notify_rust::NotificationResponse::Action(
            "open-chat".into()
        )));
        assert!(!chat_clicked(&notify_rust::NotificationResponse::Action(
            "unknown".into()
        )));
        assert!(!chat_clicked(&notify_rust::NotificationResponse::Closed(
            notify_rust::CloseReason::Dismissed
        )));
    }
    #[test]
    fn native_activation_queue_delivers_one_exact_identity_per_click() {
        let (send, _rx) = mpsc::sync_channel(1);
        let (_failed_tx, failed) = mpsc::sync_channel(1);
        let (activations, activated) = mpsc::sync_channel(2);
        let mut q = Notifications {
            worker: Some(NativeWorker {
                send,
                failed,
                activated,
            }),
            ..Default::default()
        };
        activations.send("friend-b".into()).unwrap();
        activations.send("friend-a".into()).unwrap();
        assert_eq!(q.take_activation().as_deref(), Some("friend-b"));
        assert_eq!(q.take_activation().as_deref(), Some("friend-a"));
        assert!(q.take_activation().is_none());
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
