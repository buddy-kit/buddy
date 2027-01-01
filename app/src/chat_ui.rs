//! Host-owned chat windows, plugin share drafts and on-demand recording views.
#[path = "build_view.rs"]
pub(crate) mod build_view;
#[path = "chat_cards.rs"]
mod cards;
#[path = "couch.rs"]
mod couch;
#[path = "card_layout.rs"]
mod layout;
#[path = "share_picker.rs"]
mod picker;
use crate::{plugins::Installed, theme::Theme};
use buddy_net::{
    chat::{self, Direction, Message, Payload, ShareCard, ShareCell},
    social::Controller,
};
use buddy_plugin_api::share::{Capability, Draft};
use eframe::egui;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};
pub fn capability(p: &Installed) -> Option<Capability> {
    let path = p.dir.join("buddy-share.json");
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 2048 {
        return None;
    }
    let c: Capability = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (c.version == 1
        && !c.format.is_empty()
        && c.format.len() <= 64
        && c.format
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then_some(c)
}
pub fn staging(root: &Path, id: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "Invalid game ID"
    );
    let base = root.join("share-staging");
    let dir = base.join(id);
    for p in [&base, &dir] {
        anyhow::ensure!(!p.is_symlink(), "Linked share directory");
        std::fs::create_dir_all(p)?;
        anyhow::ensure!(!p.is_symlink(), "Linked share directory");
    }
    let path = dir.canonicalize()?;
    anyhow::ensure!(
        path.starts_with(root.canonicalize()?),
        "Share staging outside profile"
    );
    Ok(path)
}
pub struct OpenShared {
    pub card: ShareCard,
    pub path: PathBuf,
    pub at_ms: Option<u32>,
}
#[derive(serde::Deserialize)]
struct OfferFile {
    #[serde(flatten)]
    draft: Draft,
    source_blake3: Option<String>,
    #[serde(default)]
    inventory: Option<chat::InventoryTimeline>,
}

fn linked_replay<'a>(messages: &'a [Message], card: &ShareCard) -> Option<&'a ShareCard> {
    let source = layout::hint(card, "@source")?;
    let message = messages
        .iter()
        .find(|m| m.direction == Direction::Incoming && m.id == source)?;
    let Payload::Share(run) = &message.payload else {
        return None;
    };
    (run.plugin_id == card.plugin_id && !is_build(&run.format)).then_some(run)
}

fn source_id<'a>(messages: &'a [Message], plugin: &str, digest: &str) -> Option<&'a str> {
    messages.iter().rev().find_map(|m| match &m.payload {
        Payload::Share(card)
            if m.direction == Direction::Outgoing
                && card.plugin_id == plugin
                && !is_build(&card.format)
                && card.blake3 == digest =>
        {
            Some(m.id.as_str())
        }
        _ => None,
    })
}

struct Offer {
    source_blake3: Option<String>,
    inventory: Option<chat::InventoryTimeline>,
    plugin: String,
    draft: Draft,
    dir: PathBuf,
    marker: PathBuf,
}
type StageResult = (String, PathBuf, anyhow::Result<ShareCard>);
pub struct ChatUi {
    pub inline: bool,
    pub device: Option<crate::pad::Device>,
    pub glyphs: Option<egui::TextureId>,
    builds: BTreeMap<String, Option<build_view::Preview>>,
    pub pointer: bool,
    pub gamepad: bool,
    pub active_game: String,
    pub profile: crate::social_ui::drawer::Profile,
    pub profile_settings: bool,
    pub friend_details: Option<String>,
    panel: couch::Panel,
    peer: Option<(String, String)>,
    portrait: Option<egui::TextureHandle>,
    notification_chat: bool,
    text: String,
    history: Vec<Message>,
    next_history: Instant,
    offers_seen: BTreeSet<PathBuf>,
    next_offers: Instant,
    preview: Option<build_view::Preview>,
    offer: Option<Offer>,
    recipient: picker::Picker,
    staged: Option<mpsc::Receiver<StageResult>>,
    status: String,
    downloading: bool,
    progress: std::sync::Arc<std::sync::atomic::AtomicU8>,
    active_ref: String,
    failed_ref: String,
    at: BTreeMap<String, u32>,
    download_at: Option<u32>,
    icons: BTreeMap<String, egui::TextureHandle>,
    read_path: Option<PathBuf>,
    read_local: BTreeMap<String, BTreeSet<String>>,
    known_local: BTreeMap<String, BTreeSet<String>>,
    unread: BTreeMap<String, usize>,
    new_notices: Vec<(String, String, usize)>,
    scan_cursor: usize,
    next_unread: Instant,
    focused: bool,
    reply_target: Option<String>,
    reply_focus: bool,
    jump_target: Option<String>,
    highlighted: Option<(String, Instant)>,
}
impl Default for ChatUi {
    fn default() -> Self {
        Self {
            peer: None,
            portrait: None,
            notification_chat: false,
            inline: false,
            device: None,
            glyphs: None,
            builds: Default::default(),
            pointer: false,
            gamepad: false,
            active_game: String::new(),
            profile: Default::default(),
            profile_settings: false,
            friend_details: None,
            panel: Default::default(),
            text: String::new(),
            history: vec![],
            next_history: Instant::now(),
            offers_seen: BTreeSet::new(),
            next_offers: Instant::now(),
            preview: None,
            offer: None,
            recipient: Default::default(),
            staged: None,
            status: String::new(),
            downloading: false,
            progress: Default::default(),
            active_ref: String::new(),
            failed_ref: String::new(),
            at: BTreeMap::new(),
            download_at: None,
            icons: BTreeMap::new(),
            read_path: None,
            read_local: BTreeMap::new(),
            known_local: BTreeMap::new(),
            unread: BTreeMap::new(),
            new_notices: Vec::new(),
            scan_cursor: 0,
            next_unread: Instant::now(),
            focused: false,
            reply_target: None,
            reply_focus: false,
            jump_target: None,
            highlighted: None,
        }
    }
}
impl ChatUi {
    pub fn open(&mut self, id: String, name: String) {
        if self.peer.as_ref().map(|p| &p.0) != Some(&id) {
            self.panel = Default::default();
            self.status.clear();
            self.history.clear();
            self.builds.clear();
            self.at.clear();
            self.text.clear();
            self.reply_target = None;
            self.jump_target = None;
            self.highlighted = None;
            self.next_history = Instant::now();
        }
        self.peer = Some((id, name));
    }
    pub fn open_notification(&mut self, id: String, name: String, inline: bool) {
        self.inline = inline;
        self.preview = None;
        self.open(id, name);
        self.notification_chat = true;
    }
    pub fn notification_popout(&self) -> bool {
        self.notification_chat && !self.inline && self.peer.is_some()
    }
    pub fn sync_portrait(&mut self, portraits: &BTreeMap<String, egui::TextureHandle>) {
        self.portrait = self
            .peer
            .as_ref()
            .and_then(|(peer, _)| portraits.get(peer).cloned());
    }
    pub fn unread_count(&self) -> usize {
        self.unread.values().copied().sum()
    }
    pub fn close_inline(&mut self) {
        if self.inline {
            self.profile_settings = false;
            self.friend_details = None;
            self.peer = None;
            self.focused = false;
        }
    }
    pub fn unread_for(&self, peer: &str) -> usize {
        self.unread.get(peer).copied().unwrap_or_default()
    }
    pub fn take_notices(&mut self) -> Vec<(String, String, usize)> {
        std::mem::take(&mut self.new_notices)
    }
    pub fn focused(&self) -> bool {
        self.focused && self.peer.is_some()
    }
    pub fn poll_unread(&mut self, root: &Path, c: &Controller) {
        if self.read_path.is_none() {
            let path = root.join("chat-read-local-v1.json");
            if let Ok(meta) = path.symlink_metadata() {
                if meta.is_file() && meta.len() <= 4 * 1024 * 1024 {
                    self.read_local = std::fs::read(&path)
                        .ok()
                        .and_then(|b| serde_json::from_slice(&b).ok())
                        .unwrap_or_default();
                }
            }
            self.read_path = Some(path);
        }
        if Instant::now() < self.next_unread {
            return;
        }
        self.next_unread = Instant::now() + Duration::from_millis(650);
        let friends = c.snapshot().friends;
        self.unread.retain(|id, _| friends.contains_key(id));
        self.known_local.retain(|id, _| friends.contains_key(id));
        let peers: Vec<_> = friends.iter().collect();
        if peers.is_empty() {
            return;
        }
        let count = peers.len().min(12);
        for i in 0..count {
            let (id, friend) = peers[(self.scan_cursor + i) % peers.len()];
            let Ok(history) = c.chat_history(id) else {
                continue;
            };
            let incoming: BTreeSet<_> = history
                .iter()
                .filter(|m| m.direction == Direction::Incoming)
                .map(|m| m.id.clone())
                .collect();
            let reading = self.focused() && self.peer.as_ref().is_some_and(|p| &p.0 == id);
            let read = self.read_local.entry(id.clone()).or_default();
            read.retain(|v| incoming.contains(v));
            // Import old on-device markers once without discarding remote reads;
            // subsequent polls merge and observe the account-private state.
            let Ok(shared)=c.chat_read_ids(id) else {continue;};
            if !read.is_subset(&shared) {
                let _=c.mark_chat_read(id,read);
            }
            read.extend(shared.intersection(&incoming).cloned());
            if let Some(previous) = self.known_local.get(id) {
                let fresh = incoming
                    .difference(previous)
                    .filter(|v| !read.contains(*v))
                    .count();
                if fresh > 0 && !reading && self.new_notices.len() < 32 {
                    self.new_notices
                        .push((id.clone(), friend.name.clone(), fresh));
                }
            }
            self.unread
                .insert(id.clone(), incoming.difference(read).count());
            self.known_local.insert(id.clone(), incoming);
        }
        self.scan_cursor = (self.scan_cursor + count) % peers.len();
    }
    fn mark_local_read(&mut self, peer: &str, c: &Controller) {
        let incoming: BTreeSet<_> = self
            .history
            .iter()
            .filter(|m| m.direction == Direction::Incoming)
            .map(|m| m.id.clone())
            .collect();
        if self.read_local.get(peer) != Some(&incoming) {
            let read=self.read_local.entry(peer.to_owned()).or_default();
            read.extend(incoming);
            let _=c.mark_chat_read(peer,read);
        }
        self.unread.insert(peer.to_owned(), 0);
    }
    fn scan(&mut self, root: &Path, installed: &[Installed]) {
        if self.offer.is_some() || self.staged.is_some() || Instant::now() < self.next_offers {
            return;
        }
        self.next_offers = Instant::now() + Duration::from_secs(1);
        for plugin in installed {
            let Some(cap) = capability(plugin) else {
                continue;
            };
            let Ok(dir) = staging(root, &plugin.manifest.id) else {
                continue;
            };
            let Ok(files) = std::fs::read_dir(&dir) else {
                continue;
            };
            for item in files.flatten() {
                let path = item.path();
                if !path
                    .file_name()
                    .and_then(|v| v.to_str())
                    .is_some_and(|v| v.ends_with(".offer.json"))
                    || self.offers_seen.contains(&path)
                {
                    continue;
                }
                let Ok(meta) = item.metadata() else { continue };
                if !meta.is_file() || path.is_symlink() || meta.len() > 64 * 1024 {
                    continue;
                }
                let Some(OfferFile {
                    draft,
                    source_blake3,
                    inventory,
                }) = std::fs::read(&path)
                    .ok()
                    .and_then(|v| serde_json::from_slice::<OfferFile>(&v).ok())
                else {
                    continue;
                };
                let Ok(source) = draft.path.canonicalize() else {
                    continue;
                };
                if !source.starts_with(&dir)
                    || if is_build(&draft.format) {
                        !buddy_plugin_api::build::Build::read(&source, &plugin.manifest.id)
                            .is_ok_and(|plan| plan.name == draft.title)
                    } else {
                        draft.format != cap.format
                    }
                    || draft.path.is_symlink()
                {
                    continue;
                }
                self.status.clear();
                self.recipient = Default::default();
                self.offers_seen.insert(path.clone());
                self.offer = Some(Offer {
                    source_blake3,
                    inventory,
                    plugin: plugin.manifest.id.clone(),
                    draft,
                    dir: dir.clone(),
                    marker: path,
                });

                return;
            }
        }
    }
    fn download_failed(&mut self) {
        self.downloading = false;
        self.failed_ref = self.active_ref.clone();
        self.download_at = None;
        self.status = "Connection lost. Retry the download.".into();
    }
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        controller: Option<&Controller>,
        theme: &Theme,
        installed: &[Installed],
    ) -> Option<OpenShared> {
        self.focused = false;
        self.scan(root, installed);
        let Some(c) = controller else {
            if self.downloading {
                self.download_failed();
            }
            return None;
        };
        if self.downloading {
            ctx.request_repaint_after(Duration::from_millis(100));
            if !c.download_worker_alive() {
                self.download_failed();
            }
        }
        if let Some(rx) = &self.staged {
            if let Ok((peer, marker, result)) = rx.try_recv() {
                self.staged = None;
                match result {
                    Ok(card) => {
                        match c.send_chat(peer.clone(), Payload::Share(card)) {
                            Ok(()) => {
                                // Only the local marker is consumed; export and immutable
                                // staged copy remain available for the chosen recipient.
                                let _ = std::fs::rename(&marker, marker.with_extension("sent"));
                                let name = c
                                    .snapshot()
                                    .friends
                                    .get(&peer)
                                    .map(|p| p.name.clone())
                                    .unwrap_or_default();
                                if !self.notification_chat || self.peer.is_none() {
                                    self.inline = true;
                                    self.open(peer, name);
                                }
                                self.status = "Queued".into();
                            }
                            Err(e) => self.status = e.to_string(),
                        }
                    }
                    Err(e) => self.status = e.to_string(),
                }
            }
        }
        // The worker retains a progress handle until the terminal result is enqueued.
        // Check before polling to avoid a race with shutdown or controller replacement.
        let abandoned = self.downloading && std::sync::Arc::strong_count(&self.progress) == 1;
        if let Some(result) = c.take_downloaded_share() {
            self.downloading = false;
            match result {
                Ok((card, path)) => {
                    if is_build(&card.format) {
                        self.download_at = None;
                        match build_view::Preview::load(root, &card, &path) {
                            Ok(preview) => {
                                self.builds.insert(build_key(&card), Some(preview.clone()));
                                let mut preview = preview;
                                preview.source = self
                                    .history
                                    .iter()
                                    .any(|m| {
                                        m.direction == Direction::Incoming
                                            && matches!(&m.payload,Payload::Share(c) if c==&card)
                                    })
                                    .then(|| linked_replay(&self.history, &card))
                                    .flatten()
                                    .filter(|r| compatible(installed, r))
                                    .cloned();
                                self.preview = Some(preview);
                                self.status.clear();
                            }
                            Err(e) => self.status = e,
                        }
                    } else if compatible(installed, &card) {
                        self.status.clear();
                        return Some(OpenShared {
                            card,
                            path,
                            at_ms: self.download_at.take(),
                        });
                    } else {
                        self.status = "Install the matching plugin to view this recording.".into();
                    }
                }
                Err(e) => {
                    self.download_failed();
                    self.status = e;
                }
            }
        } else if abandoned {
            self.download_failed();
        }
        if let Some(preview) = &mut self.preview {
            if preview.show(
                ctx,
                theme,
                root,
                (self.device, self.glyphs),
                installed,
                &mut self.icons,
            ) {
                self.status = preview.status.clone();
                if preview.open_source
                    && let Some(source) = preview.source.take()
                    && let Some((peer, _)) = &self.peer
                {
                    self.progress = Default::default();
                    self.active_ref = source.recording_ref.clone();
                    match c.download_tracked(peer.clone(), source, self.progress.clone()) {
                        Ok(()) => {
                            self.downloading = true;
                            self.download_at = None;
                            self.status = "Opening original run…".into();
                        }
                        Err(e) => self.status = e.to_string(),
                    }
                }
                self.preview = None;
                ctx.request_repaint();
            }
            return None;
        }
        if self.offer.is_some() && !(self.notification_chat && self.peer.is_some()) {
            self.offer_dialog(ctx, root, c, theme);
            return None;
        }
        let Some((peer, name)) = self.peer.clone() else {
            return None;
        };
        if !c.snapshot().friends.contains_key(&peer) {
            self.peer = None;
            return None;
        }
        if Instant::now() >= self.next_history {
            self.next_history = Instant::now() + Duration::from_millis(300);
            if let Ok(messages) = c.chat_history(&peer) {
                if self.inline && self.history.last().map(|m| &m.id) == self.panel.selected.as_ref()
                {
                    self.panel.selected = messages.last().map(|m| m.id.clone());
                }
                for message in &messages {
                    if let Payload::Share(card) = &message.payload
                        && is_build(&card.format)
                        && card.size_bytes <= buddy_plugin_api::build::MAX as u64
                    {
                        self.builds.entry(build_key(card)).or_insert_with(|| {
                            let store = chat::Store::at(root.join("social/chat"));
                            let path = match message.direction {
                                Direction::Incoming => store.cached_share(&peer, card, true),
                                Direction::Outgoing => store.local_share(&peer, card, true),
                            }
                            .ok()??;
                            build_view::Preview::load(root, card, &path).ok()
                        });
                    }
                }
                self.history = messages;
            }
        }
        if self.inline {
            self.focused = ctx.input(|i| i.focused);
            if self.focused {
                self.mark_local_read(&peer,c);
            }
            self.conversation(ctx, c, &peer, &name, theme, installed);
            return None;
        }
        let title = format!("{name} · Buddy");
        let mut open = true;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of(("buddy-chat", &peer)),
            egui::ViewportBuilder::default()
                .with_title(&title)
                .with_inner_size([318., 340.])
                .with_min_inner_size([285., 245.]),
            |ctx, class| {
                self.focused = ctx.input(|i| i.focused);
                if self.focused {
                    self.mark_local_read(&peer,c);
                }
                if class == egui::ViewportClass::Embedded {
                    egui::Window::new(&title)
                        .open(&mut open)
                        .default_size([310., 320.])
                        .show(ctx, |ui| {
                            self.contents(ui, c, &peer, &name, theme, installed)
                        });
                } else {
                    if ctx.input(|i| i.viewport().close_requested()) {
                        open = false;
                    }
                    egui::CentralPanel::default()
                        .frame(theme.social_frame(&ctx.style()))
                        .show(ctx, |ui| {
                            self.contents(ui, c, &peer, &name, theme, installed)
                        });
                }
                ctx.request_repaint_after(Duration::from_millis(300));
            },
        );
        if !open {
            self.peer = None;
        }
        None
    }
    fn offer_dialog(&mut self, ctx: &egui::Context, root: &Path, c: &Controller, theme: &Theme) {
        if let Some(offer) = &self.offer {
            let s = c.snapshot();
            let action = self
                .recipient
                .show(ctx, theme, &s, &offer.draft, &self.status);
            match action {
                picker::Action::Wait => (),
                picker::Action::Save => {
                    self.status = build_view::save_draft(&offer.draft.path, &offer.plugin)
                }
                picker::Action::Cancel => {
                    let o = self.offer.take().unwrap();
                    let _ = std::fs::rename(&o.marker, o.marker.with_extension("dismissed"));
                }
                picker::Action::Send(peer) => {
                    let o = self.offer.take().unwrap();
                    let root = root.join("social/chat");
                    let (tx, rx) = mpsc::channel();
                    self.staged = Some(rx);
                    std::thread::spawn(move || {
                        let cells = o
                            .draft
                            .cells
                            .into_iter()
                            .map(|cell| ShareCell {
                                label: cell.label,
                                value: cell.value,
                                tooltip: (!cell.tooltip.is_empty()).then_some(cell.tooltip),
                                icon_key: None,
                                icon_png_hex: cell.icon_png.map(|bytes| {
                                    bytes.iter().map(|b| format!("{b:02x}")).collect()
                                }),
                            })
                            .collect();
                        let store = chat::Store::at(root);
                        let mut stats = o.draft.stats;
                        stats.retain(|(key, _)| key != "@source");
                        if is_build(&o.draft.format)
                            && stats.len() < 8
                            && let Some(digest) = o.source_blake3
                            && let Ok(history) = store.history(&peer)
                            && let Some(id) = source_id(&history, &o.plugin, &digest)
                        {
                            stats.push(("@source".into(), id.to_owned()));
                        }
                        let result = store.stage_share_with_inventory(
                            &o.dir,
                            &o.draft.path,
                            o.plugin,
                            o.draft.format,
                            o.draft.title,
                            stats,
                            cells,
                            o.draft.accent,
                            o.draft
                                .series
                                .into_iter()
                                .map(|s| chat::ShareSeries {
                                    label: s.label,
                                    unit: s.unit,
                                    points: s.points,
                                })
                                .collect(),
                            o.inventory,
                        );
                        let _ = tx.send((peer, o.marker, result));
                    });
                }
            }
        }
    }
    // Only the open action needs a matching installed viewer.
    fn draw_message(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        installed: &[Installed],
        highlight: bool,
    ) -> cards::MessageAction {
        let m = &self.history[index];
        ui.push_id(&m.id, |ui| match &m.payload {
            Payload::Text(t) => cards::draw_text(ui, m, t, None, &self.history, highlight),
            Payload::Reply { to, text } => {
                cards::draw_text(ui, m, text, Some(to), &self.history, highlight)
            }
            Payload::Share(card) => {
                if is_build(&card.format) {
                    let details = self
                        .builds
                        .get(&build_key(card))
                        .and_then(Option::as_ref)
                        .map(|p| &p.details);
                    return cards::build_card(
                        ui,
                        m,
                        card,
                        installed,
                        &mut self.icons,
                        details,
                        self.downloading,
                        highlight,
                    );
                }
                let end = card
                    .series
                    .iter()
                    .filter_map(|s| s.points.last().map(|p| p.0))
                    .chain(
                        card.inventory
                            .as_ref()
                            .and_then(|i| i.changes.last())
                            .map(|e| e.0),
                    )
                    .max()
                    .unwrap_or_default();
                let selected = self.at.entry(m.id.clone()).or_insert(end);
                cards::draw_card(
                    ui,
                    m,
                    card,
                    installed,
                    &mut self.icons,
                    selected,
                    self.downloading,
                    (self.downloading && card.recording_ref == self.active_ref).then(|| {
                        self.progress
                            .load(std::sync::atomic::Ordering::Relaxed)
                            .min(99)
                    }),
                    card.recording_ref == self.failed_ref,
                    highlight,
                )
            }
        })
        .inner
    }

    fn contents(
        &mut self,
        ui: &mut egui::Ui,
        c: &Controller,
        peer: &str,
        name: &str,
        theme: &Theme,
        installed: &[Installed],
    ) {
        theme.apply_social(ui);
        ui.spacing_mut().item_spacing.y = 2.;
        if self.inline {
            let color = if c.snapshot().online.contains(peer) {
                egui::Color32::from_rgb(99, 212, 182)
            } else {
                ui.visuals().weak_text_color()
            };
            let header = crate::social_ui::drawer::title_with_portrait(
                ui,
                name,
                color,
                "Details",
                self.portrait.as_ref(),
            );
            if ui
                .interact(header, ui.id().with("friend-details"), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
                || ui.input(|i| {
                    i.key_pressed(egui::Key::PageUp) || i.key_pressed(egui::Key::PageDown)
                })
            {
                self.friend_details = Some(peer.to_owned());
                self.profile_settings = true;
            }
        } else {
            ui.horizontal(|ui| {
                let online = c.snapshot().online.contains(peer);
                let (portrait, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(28.), egui::Sense::hover());
                crate::social_ui::drawer::paint_portrait(
                    ui,
                    portrait,
                    name,
                    self.portrait.as_ref(),
                );
                let (r, _) = ui.allocate_exact_size(egui::vec2(8., 12.), egui::Sense::hover());
                ui.painter().circle_filled(
                    r.center(),
                    3.,
                    if online {
                        egui::Color32::from_rgb(74, 180, 118)
                    } else {
                        ui.visuals().weak_text_color()
                    },
                );
                ui.add(
                    egui::Label::new(egui::RichText::new(name).heading().size(if self.inline {
                        24.
                    } else {
                        15.
                    }))
                    .truncate(),
                );
            });
            ui.separator();
        }
        let height = (ui.available_height()
            - self.reserve()
            - if self.reply_target.is_some() { 22. } else { 0. })
        .max(60.);
        let follow_latest = !self.inline
            || self.panel.selected.is_none()
            || self.history.last().map(|m| &m.id) == self.panel.selected.as_ref();
        egui::ScrollArea::vertical()
            .id_salt(("friend-history", peer))
            .stick_to_bottom(follow_latest && self.jump_target.is_none())
            .auto_shrink([false, false])
            .max_height(height)
            .show(ui, |ui| {
                if self.history.is_empty() {
                    ui.weak("No messages");
                }
                for index in 0..self.history.len() {
                    let m = &self.history[index];
                    let selected = self.inline
                        && self.panel.in_history()
                        && self.panel.selected.as_ref() == Some(&m.id);
                    let highlight = (selected && !self.pointer)
                        || self
                            .highlighted
                            .as_ref()
                            .is_some_and(|(id, until)| id == &m.id && Instant::now() < *until);
                    let action = self.draw_message(ui, index, installed, highlight);
                    let m = &self.history[index];
                    if self.jump_target.as_ref() == Some(&m.id) {
                        if let Some(rect) = action.rect {
                            ui.scroll_to_rect_animation(
                                rect,
                                Some(egui::Align::Center),
                                egui::style::ScrollAnimation::duration(if self.inline {
                                    0.
                                } else {
                                    0.13
                                }),
                            );
                            self.jump_target = None;
                            self.highlighted =
                                Some((m.id.clone(), Instant::now() + Duration::from_millis(650)));
                            ui.ctx().request_repaint();
                        }
                    }
                    if action.reply {
                        self.reply_target = Some(m.id.clone());
                        self.reply_focus = !self.inline || !self.gamepad;
                        ui.ctx().request_repaint();
                    }
                    if let Some(jump) = action.jump {
                        self.jump_target = Some(jump);
                        ui.ctx().request_repaint();
                    }
                    if action.view || selected && self.panel.open_card {
                        if let Payload::Share(card) = &m.payload {
                            if is_build(&card.format) {
                                if let Some(Some(preview)) = self.builds.get(&build_key(card)) {
                                    let mut preview = preview.clone();
                                    if m.direction == Direction::Incoming {
                                        preview.source = linked_replay(&self.history, card)
                                            .filter(|r| compatible(installed, r))
                                            .cloned();
                                    }
                                    self.preview = Some(preview);
                                    self.status.clear();
                                    ui.ctx().request_repaint();
                                    continue;
                                }
                                if m.direction == Direction::Outgoing {
                                    self.status = "Build is on the sending device".into();
                                    continue;
                                }
                            }
                            self.progress = Default::default();
                            self.active_ref = card.recording_ref.clone();
                            self.failed_ref.clear();
                            match c.download_tracked(
                                peer.to_owned(),
                                card.clone(),
                                self.progress.clone(),
                            ) {
                                Ok(()) => {
                                    self.downloading = true;
                                    self.download_at = self.at.get(&m.id).copied();
                                    self.status = "Downloading.".into();
                                }
                                Err(e) => self.status = e.to_string(),
                            }
                        }
                    }
                }
            });
        if self.inline {
            return;
        }
        if let Some(target) = self.reply_target.clone() {
            ui.horizontal(|ui| {
                let summary = cards::quote(&self.history, &target);
                let label = egui::Label::new(
                    egui::RichText::new(format!("Reply · {summary}"))
                        .size(11.)
                        .weak(),
                )
                .truncate()
                .sense(egui::Sense::click());
                if ui
                    .add_sized([(ui.available_width() - 25.).max(40.), 18.], label)
                    .on_hover_text("Jump to original")
                    .clicked()
                {
                    self.jump_target = Some(target);
                    ui.ctx().request_repaint();
                }
                if ui
                    .add(egui::Button::new("×").frame(false))
                    .on_hover_text("Cancel reply")
                    .clicked()
                {
                    self.reply_target = None;
                }
            });
        }
        ui.separator();
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), COMPOSER_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                let quick = ui.add_sized(
                    [55., COMPOSER_HEIGHT],
                    egui::Button::new(egui::RichText::new("Quick").size(15.)),
                );
                egui::Popup::menu(&quick).show(|ui| {
                    let card = self.history.iter().any(|m| {
                        Some(&m.id) == self.reply_target.as_ref()
                            && matches!(m.payload, Payload::Share(_))
                    });
                    for &phrase in couch::phrases(card, self.reply_target.is_some()) {
                        if ui
                            .add_enabled(self.text.is_empty(), egui::Button::new(phrase))
                            .clicked()
                        {
                            self.text = phrase.into();
                            ui.close();
                        }
                    }
                });
                let emoji = chat_action_icon(ui, "emoji", true).on_hover_text("Emoji");
                egui::Popup::menu(&emoji)
                    .frame(theme.social_frame(ui.style()))
                    .show(|ui| {
                        ui.horizontal(|ui| {
                            for &emoji in buddy_net::chat::MAX_EMOJI {
                                if cards::emoji_button(ui, emoji)
                                    && self.text.chars().count() < 1000
                                {
                                    self.text.push_str(emoji);
                                    ui.close();
                                }
                            }
                        });
                    });
                let width = ui.available_width() - ACTION_WIDTH - ui.spacing().item_spacing.x;
                let id=egui::Id::new(("floating-message",peer));
                let gate=buddy_widgets::keyboard::before_field(ui.ctx(),id,&mut self.text,false);
                let text = message_field(
                    ui,id,&mut self.text,width,true,
                );
                let keyboard=buddy_widgets::keyboard::after_field(ui,&text,&self.text,buddy_widgets::keyboard::Config::text(1000),gate);
                if std::mem::take(&mut self.reply_focus) {
                    text.request_focus();
                }
                let enter = !keyboard.active && keyboard.outcome.is_none() && text.has_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                let can_send = !self.text.trim().is_empty();
                if chat_action_icon(ui, "send", can_send && !keyboard.active)
                    .on_hover_text("Send message")
                    .clicked()
                    && can_send
                    || can_send && enter
                {
                    let text_value = self.text.trim().to_owned();
                    let payload = if let Some(to) = self.reply_target.clone() {
                        Payload::Reply {
                            to,
                            text: text_value,
                        }
                    } else {
                        Payload::Text(text_value)
                    };
                    match c.send_chat(peer.to_owned(), payload) {
                        Ok(()) => {
                            self.text.clear();
                            self.reply_target = None;
                            self.next_history = Instant::now();
                            self.status.clear();
                            text.request_focus();
                        }
                        Err(e) => self.status = e.to_string(),
                    }
                }
            },
        );
        if self.downloading {
            ui.add(egui::Spinner::new().size(12.))
                .on_hover_text("Downloading recording");
            if ui.small_button("Cancel").on_hover_text("Cancel recording download").clicked() {
                let _ = c.cancel_download();
                self.status="Cancelling recording.".into();
            }
        } else if !self.status.is_empty() {
            ui.label(
                egui::RichText::new("!")
                    .color(egui::Color32::LIGHT_RED)
                    .small(),
            )
            .on_hover_text(&self.status);
        }
    }
}
const COMPOSER_HEIGHT: f32 = 34.;
const ACTION_WIDTH: f32 = 32.;

fn message_field(
    ui: &mut egui::Ui,
    id: egui::Id,
    text: &mut String,
    width: f32,
    multiline: bool,
) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(width.max(64.), COMPOSER_HEIGHT),
        egui::Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, 5., ui.visuals().extreme_bg_color);
    let inner = rect.shrink(1.);
    let field = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                ui.shrink_clip_rect(inner);
                let edit = if multiline {
                    egui::TextEdit::multiline(text).desired_rows(1).return_key(
                        egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter),
                    )
                } else {
                    egui::TextEdit::singleline(text)
                }
                .id(id)
                .frame(false)
                .margin(egui::Margin::symmetric(7, 0))
                .hint_text("Message")
                .font(egui::FontId::proportional(16.))
                .vertical_align(egui::Align::Center)
                .min_size(egui::vec2(0., inner.height()))
                .desired_width(f32::INFINITY)
                .char_limit(1000);
                if multiline {
                    egui::ScrollArea::vertical()
                        .id_salt(id.with("draft"))
                        .max_height(inner.height())
                        .min_scrolled_height(0.)
                        .auto_shrink([false, false])
                        .show(ui, |ui| ui.add(edit))
                        .inner
                } else {
                    ui.add(edit)
                }
            },
        )
        .inner;
    let color = if field.has_focus() {
        ui.visuals().hyperlink_color
    } else {
        ui.visuals().weak_text_color().gamma_multiply(0.55)
    };
    ui.painter().rect_stroke(
        rect,
        5.,
        egui::Stroke::new(1_f32, color),
        egui::StrokeKind::Inside,
    );
    field
}

fn chat_action_icon(ui: &mut egui::Ui, icon: &str, enabled: bool) -> egui::Response {
    let (r, response) = ui.allocate_exact_size(
        egui::vec2(ACTION_WIDTH, COMPOSER_HEIGHT),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let c = r.center();
    let p = ui.painter();
    let color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let stroke = egui::Stroke::new(1.5_f32, color);
    if response.hovered() && enabled {
        p.rect_filled(r, 4., ui.visuals().widgets.hovered.bg_fill);
    }
    if icon == "send" {
        let a = c + egui::vec2(-10., -7.);
        let b = c + egui::vec2(11., 0.);
        let d = c + egui::vec2(-10., 7.);
        p.line_segment([a, b], stroke);
        p.line_segment([b, d], stroke);
        p.line_segment([d, c + egui::vec2(-5., 0.)], stroke);
        p.line_segment([c + egui::vec2(-5., 0.), a], stroke);
        p.line_segment([c + egui::vec2(-5., 0.), b], stroke);
    } else {
        p.circle_stroke(c, 9., stroke);
        p.circle_filled(c + egui::vec2(-3., -2.), 1.1, color);
        p.circle_filled(c + egui::vec2(3., -2.), 1.1, color);
        p.line_segment([c + egui::vec2(-4., 2.), c + egui::vec2(0., 4.5)], stroke);
        p.line_segment([c + egui::vec2(0., 4.5), c + egui::vec2(4., 2.)], stroke);
    }
    response
}
fn build_key(card: &ShareCard) -> String {
    format!(
        "{}:{}:{}:{}",
        card.plugin_id, card.recording_ref, card.blake3, card.title
    )
}
fn is_build(format: &str) -> bool {
    format == buddy_plugin_api::build::FORMAT
}

fn can_view(
    installed: &[Installed],
    direction: Direction,
    card: &ShareCard,
    downloading: bool,
) -> bool {
    (direction == Direction::Incoming || is_build(&card.format))
        && !downloading
        && if is_build(&card.format) {
            card.size_bytes <= buddy_plugin_api::build::MAX as u64
        } else {
            compatible(installed, card)
        }
}

pub fn accepts(cap: &Capability, format: &str) -> bool {
    cap.format == format || (cap.format == "dota-match-v2" && format == "dota-match-v1")
}
#[test]
fn disconnected_download_restores_retry() {
    let mut ui = ChatUi::default();
    ui.active_ref = "example".into();
    ui.downloading = true;
    ui.download_at = Some(300);
    ui.download_failed();
    assert!(!ui.downloading && ui.download_at.is_none());
    assert_eq!(ui.failed_ref, "example");
}
fn compatible(installed: &[Installed], card: &ShareCard) -> bool {
    installed.iter().any(|p| {
        p.manifest.id == card.plugin_id
            && capability(p).is_some_and(|cap| accepts(&cap, &card.format))
    })
}
fn decode_icon(hex: &str) -> Option<egui::ColorImage> {
    if hex.len() > 2048 || hex.len() % 2 != 0 || !hex.is_ascii() {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    decode_png(&bytes, 32)
}

fn decode_png(bytes: &[u8], side: u32) -> Option<egui::ColorImage> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(64 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?.into_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    ))
}

/// An opt-in embedded replay or a standalone game viewer. Never launch the recording until
/// the selected installed plugin matches its capability and the cache path is
/// verified inside this profile. No remote command or arbitrary path.
pub fn launch_viewer(
    ctx: &egui::Context,
    root: &Path,
    plugin: &Installed,
    open: OpenShared,
) -> anyhow::Result<Option<crate::embedded::ChatReplay>> {
    anyhow::ensure!(
        plugin.manifest.id == open.card.plugin_id
            && capability(plugin).is_some_and(|c| accepts(&c, &open.card.format)),
        "Missing compatible viewer"
    );
    let path = open.path.canonicalize()?;
    let cache = root.join("social/chat").canonicalize()?;
    anyhow::ensure!(
        path.starts_with(&cache) && open.path.symlink_metadata()?.is_file(),
        "Invalid shared recording"
    );
    if crate::embedded::window(plugin).is_some_and(|w| w.chat_replay_v1) {
        return crate::embedded::ChatReplay::open(plugin, ctx, root, &path, open.at_ms)
            .map(|view| Some(view.with_card(open.card)));
    }
    let mut command = std::process::Command::new(plugin.dir.join(&plugin.manifest.entrypoint));
    command
        .current_dir(&plugin.dir)
        .env("BUDDY_DATA_DIR", root)
        .env(
            "BUDDY_SHARE_INBOX",
            path.parent()
                .ok_or_else(|| anyhow::anyhow!("Missing cache parent"))?,
        )
        .arg("--buddy-open-share")
        .arg(&path);
    if let Some(at) = open.at_ms {
        command.arg("--buddy-share-at").arg(at.to_string());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command.spawn()?;
    Ok(None)
}
fn format_clock(ms: u32) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
fn nearest(series: &chat::ShareSeries, time: u32) -> Option<(u32, i32)> {
    // Do not guess missing values before recording actually measured them.
    let first = series.points.first()?;
    if time < first.0 {
        return None;
    }
    series
        .points
        .iter()
        .min_by_key(|p| p.0.abs_diff(time))
        .copied()
}
#[test]
fn preview_cursor_does_not_invent_pre_sample_values() {
    let series = chat::ShareSeries {
        label: "Kills".into(),
        unit: "".into(),
        points: vec![(1000, 0), (2000, 1), (3000, 2)],
    };
    assert_eq!(nearest(&series, 0), None);
    assert_eq!(nearest(&series, 2800), Some((3000, 2)));
}

#[test]
fn one_friend_history_renders_across_games_without_any_plugins() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let peer = buddy_net::social::Store::at(dir.path().join("friend")).id()?;
    let store = chat::Store::at(dir.path().join("chat"));
    let share = |plugin: &str, format: &str, title: &str| {
        Payload::Share(ShareCard {
            inventory: None,
            plugin_id: plugin.into(),
            format: format.into(),
            title: title.into(),
            recording_ref: "same-ref".into(),
            blake3: "1".repeat(64),
            size_bytes: 4096,
            stats: vec![],
            cells: vec![],
            accent: None,
            series: vec![],
        })
    };
    let items = [
        Payload::Text("Ready?".into()),
        share("ravenswatch", "run-v1", "Piper"),
        share("example", "buddybuild-v1", "Guard"),
        Payload::Reply {
            to: format!("{:032x}", 2),
            text: "Nice!".into(),
        },
    ];
    for (i, payload) in items.into_iter().enumerate() {
        store.receive(
            &peer,
            chat::WireMessage {
                id: format!("{i:032x}"),
                created: 1 + i as u64,
                payload,
            },
            true,
        )?;
    }
    let history = store.history(&peer)?;
    assert_eq!(history.len(), 4);
    assert_eq!(
        cards::quote(&history, &history[2].id),
        "example · Build · Guard"
    );
    let ctx = egui::Context::default();
    let mut chat = ChatUi {
        history,
        ..Default::default()
    };
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(440., 640.),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for i in 0..chat.history.len() {
                    let action = chat.draw_message(ui, i, &[], false);
                    assert!(action.rect.is_some() && !action.view);
                }
            });
        },
    );
    assert_eq!(chat.at.len(), 1, "Only replays have a time cursor");
    let text = output
        .shapes
        .into_iter()
        .filter_map(|s| match s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "Ready?",
        "Ravenswatch",
        "Full replay:",
        "Piper",
        "example",
        "·  Build",
        "Guard",
        "Nice!",
    ] {
        assert!(text.contains(expected), "{expected} missing from {text}");
    }
    assert_eq!(text.matches("Preview only").count(), 1);
    Ok(())
}

#[test]
fn floating_composer_stays_inside_small_windows() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let controller = Controller::start(buddy_net::social::Store::at(tmp.path().join("social")))?;
    let ctx = egui::Context::default();
    let theme = Theme::default();
    let mut chat = ChatUi::default();
    for size in [egui::vec2(285., 245.), egui::vec2(380., 450.)] {
        for draft in ["".to_owned(), "Long draft\n".repeat(80)] {
            chat.text = draft;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            let output = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(theme.social_frame(&ctx.style()))
                    .show(ctx, |ui| {
                        let bounds = ui.max_rect();
                        chat.contents(ui, &controller, "fixture", "Example", &theme, &[]);
                        assert!(
                            bounds.expand(0.5).contains_rect(ui.min_rect()),
                            "{:?} outside {bounds:?}",
                            ui.min_rect()
                        );
                    });
            });
            if chat.text.is_empty() {
                let center = |label: &str| {
                    output
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text() == label => {
                                Some(t.pos.y + t.galley.size().y / 2.)
                            }
                            _ => None,
                        })
                        .expect("visible composer label")
                };
                assert!((center("Message") - center("Quick")).abs() <= 1.);
            }
        }
    }
    Ok(())
}

#[test]
fn build_link_is_scoped_to_the_conversation_direction_and_game() {
    fn message(direction: Direction, format: &str) -> Message {
        serde_json::from_value(serde_json::json!({
            "id":"a".repeat(32),"peer":"recipient","direction":direction,"created":1,
            "payload":{"Share":{"plugin_id":"example","format":format,"title":"Review",
                "stats":[],"recording_ref":"opaque","size_bytes":10,"blake3":"1".repeat(64)}},
            "delivered":true
        }))
        .unwrap()
    }
    let out = [message(Direction::Outgoing, "example-replay")];
    let incoming = [message(Direction::Incoming, "example-replay")];
    let digest = "1".repeat(64);
    let id = source_id(&out, "example", &digest).unwrap();
    assert_eq!(id, out[0].id);
    assert!(source_id(&[], "example", &digest).is_none());
    assert!(source_id(&incoming, "example", &digest).is_none());
    assert!(source_id(&out, "other", &digest).is_none());
    assert!(source_id(&out, "example", &"2".repeat(64)).is_none());
    let Payload::Share(mut build) =
        message(Direction::Incoming, buddy_plugin_api::build::FORMAT).payload
    else {
        unreachable!()
    };
    assert!(linked_replay(&incoming, &build).is_none());
    build.stats.push(("@source".into(), id.to_owned()));
    assert_eq!(
        linked_replay(&incoming, &build).unwrap().recording_ref,
        "opaque"
    );
    assert!(linked_replay(&out, &build).is_none());
    assert!(linked_replay(&[], &build).is_none());
    assert!(
        linked_replay(
            &[message(
                Direction::Incoming,
                buddy_plugin_api::build::FORMAT
            )],
            &build
        )
        .is_none()
    );
    build.plugin_id = "other".into();
    assert!(linked_replay(&incoming, &build).is_none());
}
