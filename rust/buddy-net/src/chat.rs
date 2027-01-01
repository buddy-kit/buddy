//! Durable, bounded host chat storage. Wire messages never carry a sender,
//! device identity, path, credentials, or recording contents. The social
//! protocol must supply the authenticated, approved profile ID to receive/ack.
use crate::{canonical_id, invites};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

pub const MAX_TEXT_BYTES: usize = 2048;
pub const MAX_EMOJI: &[&str] = &["\u{1f44d}", "\u{1f44e}", "\u{2764}", "\u{263a}", "\u{2639}"];
const MAX_MESSAGES: usize = 512;
const MAX_PENDING: usize = 64;
const MAX_CHATS: usize = 256;
const MAX_STORE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_WIRE_BYTES: usize = 24 * 1024;
const MAX_INVENTORY_BYTES: usize = 8 * 1024;
const MAX_CARD_BYTES: usize = MAX_WIRE_BYTES + MAX_INVENTORY_BYTES;
#[path = "chat_replica.rs"]
pub(crate) mod replication;
pub const MAX_SHARE_BYTES: u64 = 128 * 1024 * 1024;
pub(crate) const WIDE_BYTES: usize = 48 * SHARE_CHUNK_BYTES;
pub const SHARE_CHUNK_BYTES: usize = 12 * 1024;

fn printable(s: &str, bytes: usize, chars: usize) -> bool {
    !s.trim().is_empty()
        && s.len() <= bytes
        && s.chars().count() <= chars
        && !s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}
fn token(s: &str, max: usize, lowercase: bool) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes().all(|b| {
            b.is_ascii_digit()
                || b.is_ascii_lowercase()
                || (!lowercase && b.is_ascii_uppercase())
                || b == b'-'
                || b == b'_'
        })
}
fn valid_message_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
pub fn new_message_id() -> Result<String> {
    message_id()
}
fn message_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Could not generate message ID"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareCard {
    pub plugin_id: String,
    pub format: String,
    pub title: String,
    /// Small game-independent metadata; no external URLs or executable links.
    pub stats: Vec<(String, String)>,
    /// Opaque identifier in the source plugin. Never interpreted as a file
    /// path. Opening or transferring a recording requires separate consent.
    pub recording_ref: String,
    pub size_bytes: u64,
    pub blake3: String,
    #[serde(default)]
    pub cells: Vec<ShareCell>,
    #[serde(default)]
    pub accent: Option<[u8; 3]>,
    #[serde(default)]
    pub series: Vec<ShareSeries>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory: Option<InventoryTimeline>,
}
impl ShareCard {
    pub fn legacy(&self) -> Self {
        let mut card = self.clone();
        card.inventory = None;
        card
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(token(&self.plugin_id, 64, true), "Invalid plugin ID");
        ensure!(token(&self.format, 64, true), "Invalid recording format");
        ensure!(
            (1..=MAX_SHARE_BYTES).contains(&self.size_bytes) && valid_digest(&self.blake3),
            "Invalid recording size or digest"
        );
        ensure!(printable(&self.title, 240, 120), "Invalid card title");
        ensure!(
            token(&self.recording_ref, 128, false),
            "Invalid opaque recording reference"
        );
        ensure!(self.stats.len() <= 8, "Too many card stats");
        ensure!(
            self.stats
                .iter()
                .all(|(key, val)| printable(key, 64, 24) && printable(val, 128, 48)),
            "Invalid card metadata"
        );
        ensure!(self.cells.len() <= 7, "Too many card cells");
        let mut icon_total = 0usize;
        for cell in &self.cells {
            ensure!(
                printable(&cell.label, 64, 24) && printable(&cell.value, 128, 48),
                "Invalid card cell"
            );
            if let Some(tooltip) = &cell.tooltip {
                ensure!(printable(tooltip, 360, 120), "Invalid card tooltip");
            }
            if let Some(key) = &cell.icon_key {
                ensure!(token(key, 64, true), "Invalid icon key");
            }
            if let Some(data) = &cell.icon_png_hex {
                icon_total += png_icon_bytes(data)?;
            }
        }
        ensure!(icon_total <= 5120, "Too many icon bytes");
        ensure!(self.series.len() <= 2, "Too many chart series");
        for series in &self.series {
            series.validate()?;
        }
        if let Some(inventory) = &self.inventory {
            inventory.validate()?;
            ensure!(!self.series.is_empty(), "Inventory requires a chart cursor");
        }
        Ok(())
    }
}

/// Dictionary-indexed six-slot changes, strictly ordered by (time, slot).
/// None clears a slot. The first state contains only observed occupied slots.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryTimeline {
    pub items: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub icons: BTreeMap<u8, String>,
    pub changes: Vec<(u32, u8, Option<u8>)>,
}
impl InventoryTimeline {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.items.len() <= 64 && self.changes.len() <= 384,
            "Inventory exceeds bounds"
        );
        ensure!(
            self.items.iter().all(|s| printable(s, 64, 32)),
            "Invalid inventory label"
        );
        ensure!(
            self.items.iter().collect::<BTreeSet<_>>().len() == self.items.len(),
            "Duplicate inventory item"
        );
        ensure!(
            self.icons.len() <= self.items.len(),
            "Too many inventory icons"
        );
        for (index, png) in &self.icons {
            ensure!(usize::from(*index) < self.items.len(), "Invalid icon index");
            png_icon_bytes(png)?;
        }
        let mut slots = [None; 6];
        let mut last = None;
        for &(time, slot, item) in &self.changes {
            ensure!(
                time <= 604_800_000 && slot < 6,
                "Invalid inventory position"
            );
            ensure!(last.is_none_or(|old| old < (time, slot)), "Inventory order");
            ensure!(
                item.is_none_or(|i| usize::from(i) < self.items.len()),
                "Invalid inventory index"
            );
            ensure!(
                slots[usize::from(slot)] != item,
                "Redundant inventory change"
            );
            slots[usize::from(slot)] = item;
            last = Some((time, slot));
        }
        ensure!(
            serde_json::to_vec(self)?.len() <= MAX_INVENTORY_BYTES,
            "Inventory exceeds wire budget"
        );
        Ok(())
    }
    pub fn at(&self, ms: u32) -> [Option<u8>; 6] {
        let mut slots = [None; 6];
        for &(time, slot, item) in &self.changes {
            if time > ms {
                break;
            }
            if let Some(s) = slots.get_mut(usize::from(slot)) {
                *s = item;
            }
        }
        slots
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Payload {
    Text(String),
    Reply { to: String, text: String },
    Share(ShareCard),
}
impl Payload {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Text(text) => {
                ensure!(
                    !text.trim().is_empty()
                        && text.len() <= MAX_TEXT_BYTES
                        && text.chars().count() <= 1000,
                    "Message is empty or too long"
                );
                ensure!(
                    text.chars().filter(|&c| c == '\n').count() <= 12,
                    "Too many message lines"
                );
                ensure!(
                    !text
                        .chars()
                        .any(|c| ((c.is_control()) && !matches!(c, '\n' | '\t'))
                            || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')),
                    "Invalid message characters"
                );
                Ok(())
            }
            Self::Reply { to, text } => {
                ensure!(valid_message_id(to), "Invalid reply reference");
                Self::Text(text.clone()).validate()
            }
            Self::Share(card) => card.validate(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireMessage {
    pub id: String,
    pub created: u64,
    pub payload: Payload,
}
impl WireMessage {
    pub fn legacy(&self) -> Self {
        let mut wire = self.clone();
        if let Payload::Share(card) = &mut wire.payload {
            card.inventory = None;
        }
        wire
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(valid_message_id(&self.id), "Invalid message ID");
        ensure!(
            self.created > 0 && self.created <= invites::now().saturating_add(300),
            "Invalid message time"
        );
        self.payload.validate()?;
        ensure!(
            serde_json::to_vec(&self.legacy())?.len() <= MAX_WIRE_BYTES,
            "Message exceeds wire limit"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Direction {
    Outgoing,
    Incoming,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub id: String,
    pub peer: String,
    pub direction: Direction,
    pub created: u64,
    pub payload: Payload,
    pub delivered: bool,
    #[serde(default)]
    grant_local: bool,
}
impl Message {
    fn wire(&self) -> WireMessage {
        WireMessage {
            id: self.id.clone(),
            created: self.created,
            payload: self.payload.clone(),
        }
    }
}

/// Small, plugin-provided integer series for a generic interactive preview.
/// Time is elapsed milliseconds, strictly increasing, with no executable UI.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareSeries {
    pub label: String,
    pub unit: String,
    pub points: Vec<(u32, i32)>,
}
impl ShareSeries {
    pub fn validate(&self) -> Result<()> {
        ensure!(printable(&self.label, 64, 24), "Invalid chart label");
        ensure!(
            self.unit.is_empty() || printable(&self.unit, 48, 12),
            "Invalid chart unit"
        );
        ensure!(
            (2..=64).contains(&self.points.len()),
            "Invalid chart point count"
        );
        ensure!(
            self.points
                .iter()
                .all(|&(ms, v)| ms <= 604_800_000 && (-1_000_000_000..=1_000_000_000).contains(&v)),
            "Chart value outside bounds"
        );
        ensure!(
            self.points.windows(2).all(|w| w[0].0 < w[1].0),
            "Chart times must increase"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareCell {
    pub label: String,
    pub value: String,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub icon_key: Option<String>,
    #[serde(default)]
    pub icon_png_hex: Option<String>,
}

fn hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for &b in data {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 15) as usize] as char);
    }
    out
}
fn unhex(text: &str, max_bytes: usize) -> Result<Vec<u8>> {
    ensure!(
        text.len() % 2 == 0 && text.len() <= max_bytes * 2,
        "Invalid hex data"
    );
    fn nibble(b: u8) -> Result<u8> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            _ => anyhow::bail!("Invalid hex data"),
        }
    }
    text.as_bytes()
        .chunks_exact(2)
        .map(|p| Ok((nibble(p[0])? << 4) | nibble(p[1])?))
        .collect()
}
fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn png_icon_bytes(s: &str) -> Result<usize> {
    let data = unhex(s, 1024)?;
    ensure!(
        data.len() >= 33
            && data.starts_with(b"\x89PNG\r\n\x1a\n")
            && data[8..12] == 13u32.to_be_bytes()
            && &data[12..16] == b"IHDR",
        "Invalid icon PNG"
    );
    let w = u32::from_be_bytes(data[16..20].try_into()?);
    let h = u32::from_be_bytes(data[20..24].try_into()?);
    ensure!(
        (1..=32).contains(&w) && (1..=32).contains(&h),
        "Icon dimensions exceed limit"
    );
    Ok(data.len())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareChunk {
    pub recording_ref: String,
    pub offset: u64,
    pub bytes_hex: String,
}

pub struct Download {
    card: ShareCard,
    temp: tempfile::NamedTempFile,
    dest: PathBuf,
    offset: u64,
    digest: blake3::Hasher,
}
impl Download {
    pub fn offset(&self) -> u64 {
        self.offset
    }
    pub fn append(&mut self, chunk: ShareChunk) -> Result<()> {
        ensure!(
            chunk.recording_ref == self.card.recording_ref && chunk.offset == self.offset,
            "Unexpected recording chunk"
        );
        self.append_with_limit(chunk, SHARE_CHUNK_BYTES)
    }
    pub(crate) fn append_with_limit(&mut self, chunk: ShareChunk, limit: usize) -> Result<()> {
        ensure!(
            chunk.recording_ref == self.card.recording_ref && chunk.offset == self.offset,
            "Unexpected recording chunk"
        );
        let bytes = unhex(&chunk.bytes_hex, limit)?;
        let expected = (self.card.size_bytes.saturating_sub(self.offset)).min(limit as u64);
        ensure!(
            expected > 0 && bytes.len() as u64 == expected,
            "Invalid recording chunk length"
        );
        self.temp.write_all(&bytes)?;
        self.digest.update(&bytes);
        self.offset += bytes.len() as u64;
        Ok(())
    }
    pub fn finish(mut self) -> Result<PathBuf> {
        ensure!(self.offset == self.card.size_bytes, "Incomplete recording");
        ensure!(
            self.digest.finalize().to_hex().as_str() == self.card.blake3,
            "Recording digest mismatch"
        );
        self.temp.flush()?;
        self.temp.as_file().sync_all()?;
        self.temp.persist(&self.dest)?;
        Ok(self.dest)
    }
}

#[derive(Clone, Debug)]
pub struct Store(PathBuf);
impl Store {
    pub fn at(root: PathBuf) -> Self {
        Self(root)
    }
    fn lock(&self) -> Result<fs::File> {
        fs::create_dir_all(&self.0)?;
        let lock_path = self.0.join("chat.lock");
        ensure!(!lock_path.is_symlink(), "Invalid chat lock");
        let lock = fs::File::options()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)?;
        lock.lock()?;
        Ok(lock)
    }
    fn path(&self, peer: &str) -> Result<PathBuf> {
        let id = canonical_id(peer)?;
        Ok(self.0.join(format!("{id}.json")))
    }
    fn read(&self, peer: &str) -> Result<Vec<Message>> {
        let path = self.path(peer)?;
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= MAX_STORE_BYTES,
            "Invalid chat history file"
        );
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(MAX_STORE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_STORE_BYTES,
            "Chat history too large"
        );
        let messages: Vec<Message> = serde_json::from_slice(&bytes)?;
        ensure!(
            messages.len() <= MAX_MESSAGES
                && messages
                    .iter()
                    .all(|m| m.peer == peer && valid_message_id(&m.id)),
            "Invalid chat history"
        );
        Ok(messages)
    }
    fn put(&self, peer: &str, messages: &[Message]) -> Result<()> {
        ensure!(messages.len() <= MAX_MESSAGES, "Chat history full");
        let path = self.path(peer)?;
        if !path.exists() {
            let count = fs::read_dir(&self.0)?
                .filter_map(std::result::Result::ok)
                .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                .take(MAX_CHATS)
                .count();
            ensure!(count < MAX_CHATS, "Too many chats");
        }
        let data = serde_json::to_vec(messages)?;
        ensure!(data.len() as u64 <= MAX_STORE_BYTES, "Chat history full");
        let mut f = tempfile::NamedTempFile::new_in(&self.0)?;
        f.write_all(&data)?;
        f.flush()?;
        f.as_file().sync_all()?;
        f.persist(&path)
            .with_context(|| "Could not save chat history")?;
        Ok(())
    }
    /// Caller must establish friendship with this exact profile ID first.
    /// Persists before network transmission so a restart never loses queued text.
    pub fn queue(
        &self,
        peer: &str,
        payload: Payload,
        is_confirmed_friend: bool,
    ) -> Result<WireMessage> {
        self.queue_id(peer, message_id()?, payload, is_confirmed_friend, false)
    }

    /// An authenticated own-device RPC carries its unique request ID. If the
    /// private acknowledgment was lost, return the originally queued wire
    /// message rather than adding a second message or changing its timestamp.
    pub fn queue_forwarded(
        &self,
        peer: &str,
        id: &str,
        payload: Payload,
        is_confirmed_friend: bool,
    ) -> Result<WireMessage> {
        ensure!(
            matches!(payload, Payload::Text(_) | Payload::Reply { .. }),
            "Only text can be forwarded from an own device"
        );
        self.queue_id(peer, id.to_owned(), payload, is_confirmed_friend, true)
    }
    fn queue_id(
        &self,
        peer: &str,
        id: String,
        payload: Payload,
        is_confirmed_friend: bool,
        allow_duplicate: bool,
    ) -> Result<WireMessage> {
        ensure!(is_confirmed_friend, "Not a confirmed friend");
        let peer = canonical_id(peer)?;
        payload.validate()?;
        let wire = WireMessage {
            id,
            created: invites::now(),
            payload,
        };
        wire.validate()?;
        let _guard = self.lock()?;
        if let Payload::Share(card) = &wire.payload {
            ensure!(
                *card == self.staged_card(&card.recording_ref)?,
                "Unstaged recording or metadata mismatch"
            );
        }
        let mut messages = self.read(&peer)?;
        if let Some(existing) = messages.iter().find(|m| m.id == wire.id) {
            ensure!(
                allow_duplicate
                    && existing.direction == Direction::Outgoing
                    && existing.payload == wire.payload,
                "Message ID collision"
            );
            return Ok(existing.wire());
        }
        ensure!(messages.len() < MAX_MESSAGES, "Chat history full");
        ensure!(
            messages
                .iter()
                .filter(|m| m.direction == Direction::Outgoing
                    && !m.delivered
                    && (!matches!(m.payload, Payload::Share(_)) || m.grant_local))
                .count()
                < MAX_PENDING,
            "Too many queued messages"
        );
        messages.push(Message {
            id: wire.id.clone(),
            peer: peer.clone(),
            direction: Direction::Outgoing,
            created: wire.created,
            payload: wire.payload.clone(),
            delivered: false,
            grant_local: true,
        });
        self.put(&peer, &messages)?;
        if let Payload::Share(card) = &wire.payload {
            let _ = self.cache_grant(&peer, card);
        }
        Ok(wire)
    }

    /// Only the transport layer supplies authenticated_profile; never use an
    /// ID provided by the remote in the payload. Duplicate deliveries are
    /// idempotent, but same-ID different contents are rejected.
    pub fn receive(
        &self,
        authenticated_profile: &str,
        wire: WireMessage,
        is_confirmed_friend: bool,
    ) -> Result<()> {
        ensure!(is_confirmed_friend, "Not a confirmed friend");
        let peer = canonical_id(authenticated_profile)?;
        wire.validate()?;
        let _guard = self.lock()?;
        let mut messages = self.read(&peer)?;
        if let Some(existing) = messages
            .iter()
            .find(|m| m.direction == Direction::Incoming && m.id == wire.id)
        {
            ensure!(
                existing.wire().legacy() == wire.legacy()
                    && (wire == wire.legacy() || existing.wire() == wire),
                "Conflicting duplicate chat message"
            );
            return Ok(());
        }
        ensure!(messages.len() < MAX_MESSAGES, "Chat history full");
        messages.push(Message {
            id: wire.id,
            peer: peer.clone(),
            direction: Direction::Incoming,
            created: wire.created,
            payload: wire.payload,
            delivered: true,
            grant_local: false,
        });
        self.put(&peer, &messages)?;
        Ok(())
    }
    /// Optional enhancement may only attach to the same authenticated incoming
    /// recording, never creating a message or authorizing a different replay.
    pub fn attach_inventory(
        &self,
        peer: &str,
        id: &str,
        reference: &str,
        inventory: InventoryTimeline,
        confirmed: bool,
    ) -> Result<()> {
        ensure!(
            confirmed && valid_message_id(id),
            "Invalid inventory sender or message"
        );
        let peer = canonical_id(peer)?;
        inventory.validate()?;
        let _guard = self.lock()?;
        let mut messages = self.read(&peer)?;
        let m = messages
            .iter_mut()
            .find(|m| m.direction == Direction::Incoming && m.id == id)
            .context("No incoming share")?;
        let Payload::Share(card) = &mut m.payload else {
            anyhow::bail!("Not a share")
        };
        ensure!(
            card.recording_ref == reference,
            "Inventory recording mismatch"
        );
        if let Some(old) = &card.inventory {
            ensure!(*old == inventory, "Conflicting inventory extension");
            return Ok(());
        }
        card.inventory = Some(inventory);
        card.validate()?;
        self.put(&peer, &messages)
    }
    /// Acknowledgment is associated with sender's outgoing message to this
    /// exact authenticated profile only. Cannot ack other chats or incoming.
    pub fn ack(&self, peer: &str, id: &str, is_confirmed_friend: bool) -> Result<()> {
        ensure!(is_confirmed_friend, "Not a confirmed friend");
        ensure!(valid_message_id(id), "Invalid message ID");
        let peer = canonical_id(peer)?;
        let _guard = self.lock()?;
        let mut messages = self.read(&peer)?;
        let m = messages
            .iter_mut()
            .find(|m| m.direction == Direction::Outgoing && m.id == id)
            .context("Unknown outgoing chat message")?;
        if !m.delivered {
            m.delivered = true;
            self.put(&peer, &messages)?;
        }
        Ok(())
    }

    fn grant_path(&self, peer: &str, reference: &str) -> Result<PathBuf> {
        let peer = canonical_id(peer)?;
        ensure!(
            token(reference, 128, false),
            "Invalid opaque recording reference"
        );
        Ok(self
            .0
            .join("grants")
            .join(peer)
            .join(format!("{reference}.json")))
    }
    fn grant(&self, peer: &str, reference: &str) -> Result<ShareCard> {
        let path = self.grant_path(peer, reference)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                ensure!(
                    meta.is_file()
                        && !meta.file_type().is_symlink()
                        && meta.len() <= MAX_CARD_BYTES as u64,
                    "Invalid recording grant"
                );
                let mut bytes = Vec::new();
                fs::File::open(&path)?
                    .take((MAX_CARD_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)?;
                ensure!(bytes.len() <= MAX_CARD_BYTES, "Invalid recording grant");
                let card: ShareCard = serde_json::from_slice(&bytes)?;
                card.validate()?;
                ensure!(card.recording_ref == reference, "Recording grant mismatch");
                Ok(card)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Recovery if the process stopped after persisting a message
                // but before writing its index. The outgoing history remains
                // the authoritative event and grants no other profile access.
                let card = self
                    .read(peer)?
                    .into_iter()
                    .find_map(|m| match m.payload {
                        Payload::Share(card)
                            if m.direction == Direction::Outgoing
                                && m.grant_local
                                && card.recording_ref == reference =>
                        {
                            Some(card)
                        }
                        _ => None,
                    })
                    .context("No recording grant for this friend")?;
                let _ = self.cache_grant(peer, &card);
                Ok(card)
            }
            Err(e) => Err(e.into()),
        }
    }
    fn cache_grant(&self, peer: &str, card: &ShareCard) -> Result<()> {
        let path = self.grant_path(peer, &card.recording_ref)?;
        let dir = path.parent().context("Invalid recording grant directory")?;
        fs::create_dir_all(dir)?;
        ensure!(!dir.is_symlink(), "Invalid recording grant directory");
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, card)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }

    fn staged(&self, reference: &str) -> Result<(PathBuf, PathBuf)> {
        ensure!(
            token(reference, 128, false),
            "Invalid opaque recording reference"
        );
        let root = self.0.join("staged");
        Ok((
            root.join(format!("{reference}.bin")),
            root.join(format!("{reference}.json")),
        ))
    }
    fn staged_card(&self, reference: &str) -> Result<ShareCard> {
        let (_, manifest) = self.staged(reference)?;
        let meta = fs::symlink_metadata(&manifest)?;
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= MAX_CARD_BYTES as u64,
            "Invalid staged manifest"
        );
        let mut data = Vec::new();
        fs::File::open(&manifest)?
            .take((MAX_CARD_BYTES + 1) as u64)
            .read_to_end(&mut data)?;
        ensure!(data.len() <= MAX_CARD_BYTES, "Invalid staged manifest");
        let card: ShareCard = serde_json::from_slice(&data)?;
        card.validate()?;
        ensure!(card.recording_ref == reference, "Staged reference mismatch");
        Ok(card)
    }
    /// Stage exactly the regular file the host selected, within its trusted
    /// plugin export directory. Does not publish metadata or authorize anyone.
    pub fn stage_share(
        &self,
        export_root: &Path,
        source: &Path,
        plugin_id: String,
        format: String,
        title: String,
        stats: Vec<(String, String)>,
        cells: Vec<ShareCell>,
        accent: Option<[u8; 3]>,
        series: Vec<ShareSeries>,
    ) -> Result<ShareCard> {
        self.stage_share_with_inventory(
            export_root,
            source,
            plugin_id,
            format,
            title,
            stats,
            cells,
            accent,
            series,
            None,
        )
    }
    pub fn stage_share_with_inventory(
        &self,
        export_root: &Path,
        source: &Path,
        plugin_id: String,
        format: String,
        title: String,
        stats: Vec<(String, String)>,
        cells: Vec<ShareCell>,
        accent: Option<[u8; 3]>,
        series: Vec<ShareSeries>,
        inventory: Option<InventoryTimeline>,
    ) -> Result<ShareCard> {
        let root = export_root.canonicalize()?;
        ensure!(root.is_dir(), "Invalid plugin export directory");
        let meta = fs::symlink_metadata(source)?;
        ensure!(
            meta.is_file()
                && !meta.file_type().is_symlink()
                && (1..=MAX_SHARE_BYTES).contains(&meta.len()),
            "Invalid recording export"
        );
        let source = source.canonicalize()?;
        ensure!(
            source.starts_with(&root) && source != root,
            "Recording outside plugin export directory"
        );
        let mut card = ShareCard {
            plugin_id,
            format,
            title,
            stats,
            cells,
            accent,
            series,
            inventory,
            recording_ref: message_id()?,
            size_bytes: meta.len(),
            blake3: "0".repeat(64),
        };
        card.validate()?;
        let _guard = self.lock()?;
        let (body, manifest) = self.staged(&card.recording_ref)?;
        let dir = body.parent().context("Invalid staging directory")?;
        fs::create_dir_all(dir)?;
        ensure!(!dir.is_symlink(), "Invalid staging directory");
        let mut total = 0u64;
        let mut count = 0usize;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.path().extension().is_some_and(|x| x == "bin") {
                total = total.saturating_add(entry.metadata()?.len());
                count += 1;
            }
        }
        ensure!(
            count < 16 && total.saturating_add(card.size_bytes) <= 512 * 1024 * 1024,
            "Recording staging full"
        );
        let mut input = fs::File::open(source)?.take(MAX_SHARE_BYTES + 1);
        let mut staging = tempfile::NamedTempFile::new_in(dir)?;
        let mut digest = blake3::Hasher::new();
        let mut size = 0u64;
        let mut buf = [0u8; 65536];
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            size = size.saturating_add(n as u64);
            ensure!(size <= MAX_SHARE_BYTES, "Recording too large");
            staging.write_all(&buf[..n])?;
            digest.update(&buf[..n]);
        }
        ensure!(size == card.size_bytes, "Recording changed during export");
        card.blake3 = digest.finalize().to_hex().to_string();
        staging.flush()?;
        staging.as_file().sync_all()?;
        staging.persist_noclobber(&body)?;
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut staged, &card)?;
        staged.flush()?;
        staged.as_file().sync_all()?;
        staged.persist_noclobber(&manifest)?;
        Ok(card)
    }
    /// Byte-range service accepts only an actual outgoing card to the exact
    /// authenticated, still-confirmed friend. No path is accepted from the wire.
    pub fn serve_share_chunk(
        &self,
        authenticated_peer: &str,
        recording_ref: &str,
        offset: u64,
        is_confirmed_friend: bool,
    ) -> Result<ShareChunk> {
        self.serve_range(
            authenticated_peer,
            recording_ref,
            offset,
            is_confirmed_friend,
            false,
        )
    }
    pub(crate) fn serve_range(
        &self,
        authenticated_peer: &str,
        recording_ref: &str,
        offset: u64,
        is_confirmed_friend: bool,
        wide: bool,
    ) -> Result<ShareChunk> {
        ensure!(is_confirmed_friend, "Not a confirmed friend");
        let peer = canonical_id(authenticated_peer)?;
        let _guard = self.lock()?;
        let card = self.grant(&peer, recording_ref)?;
        ensure!(
            card == self.staged_card(recording_ref)?,
            "Recording reference mismatch"
        );
        ensure!(
            offset < card.size_bytes && offset % (SHARE_CHUNK_BYTES as u64) == 0,
            "Invalid chunk offset"
        );
        let (body, _) = self.staged(recording_ref)?;
        let meta = fs::symlink_metadata(&body)?;
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink() && meta.len() == card.size_bytes,
            "Staged recording changed"
        );
        let mut input = fs::File::open(body)?;
        input.seek(SeekFrom::Start(offset))?;
        let n = (card.size_bytes - offset)
            .min(if wide { WIDE_BYTES } else { SHARE_CHUNK_BYTES } as u64) as usize;
        let mut data = vec![0u8; n];
        input.read_exact(&mut data)?;
        Ok(ShareChunk {
            recording_ref: recording_ref.into(),
            offset,
            bytes_hex: hex(&data),
        })
    }

    fn cache_path(&self, peer: &str, card: &ShareCard) -> Result<PathBuf> {
        let peer = canonical_id(peer)?;
        card.validate()?;
        Ok(self
            .0
            .join("downloads")
            .join(peer)
            .join(&card.plugin_id)
            .join(format!("{}.bin", card.recording_ref)))
    }
    fn exact_incoming(&self, peer: &str, card: &ShareCard) -> Result<()> {
        ensure!(
            self.read(peer)?
                .iter()
                .any(|m| m.direction == Direction::Incoming
                    && matches!(&m.payload,Payload::Share(c) if c==card || (card.inventory.is_none() && c.legacy()==*card))),
            "No received recording card"
        );
        Ok(())
    }
    fn verified_file(path: &Path, card: &ShareCard) -> Result<bool> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != card.size_bytes {
            return Ok(false);
        }
        let mut reader = fs::File::open(path)?.take(MAX_SHARE_BYTES + 1);
        let mut digest = blake3::Hasher::new();
        let mut buf = [0u8; 65536];
        let mut count = 0u64;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            count = count.saturating_add(n as u64);
            if count > card.size_bytes {
                return Ok(false);
            }
            digest.update(&buf[..n]);
        }
        Ok(count == card.size_bytes && digest.finalize().to_hex().as_str() == card.blake3)
    }
    /// Open a previously sent recording from local staging. No network access.
    pub fn local_share(
        &self,
        peer: &str,
        card: &ShareCard,
        is_confirmed_friend: bool,
    ) -> Result<Option<PathBuf>> {
        ensure!(is_confirmed_friend, "Not a confirmed friend");
        let peer = canonical_id(peer)?;
        card.validate()?;
        let _guard = self.lock()?;
        ensure!(
            self.grant(&peer, &card.recording_ref)? == *card,
            "No matching outgoing card"
        );
        let (body, _) = self.staged(&card.recording_ref)?;
        Ok(Self::verified_file(&body, card)?.then_some(body))
    }
    /// Return a complete, digest-verified received cache, if present. Only the
    /// explicit View path should call it; no automatic remote transfer.
    pub fn cached_share(
        &self,
        peer: &str,
        card: &ShareCard,
        is_confirmed_friend: bool,
    ) -> Result<Option<PathBuf>> {
        ensure!(is_confirmed_friend, "Not a confirmed friend");
        let peer = canonical_id(peer)?;
        card.validate()?;
        let _guard = self.lock()?;
        self.exact_incoming(&peer, card)?;
        let path = self.cache_path(&peer, card)?;
        Ok(Self::verified_file(&path, card)?.then_some(path))
    }

    /// The host calls only after explicit View and matching plugin support.
    /// A received metadata card does not trigger a download by itself.
    pub fn begin_download(
        &self,
        peer: &str,
        card: &ShareCard,
        is_confirmed_friend: bool,
    ) -> Result<Download> {
        ensure!(is_confirmed_friend, "Not a confirmed friend");
        let peer = canonical_id(peer)?;
        card.validate()?;
        let _guard = self.lock()?;
        ensure!(
            self.read(&peer)?
                .iter()
                .any(|m| m.direction == Direction::Incoming
                    && matches!(&m.payload,Payload::Share(c) if c==card || (card.inventory.is_none() && c.legacy()==*card))),
            "No received recording card"
        );
        let root = self.0.join("downloads").join(&peer).join(&card.plugin_id);
        fs::create_dir_all(&root)?;
        ensure!(!root.is_symlink(), "Invalid recording cache");
        let temp = tempfile::NamedTempFile::new_in(&root)?;
        let dest = root.join(format!("{}.bin", card.recording_ref));
        Ok(Download {
            card: card.clone(),
            temp,
            dest,
            offset: 0,
            digest: blake3::Hasher::new(),
        })
    }

    /// Private own-device synchronization only. The social protocol supplies
    /// the currently authenticated, confirmed profile set. No recording bytes,
    /// stage paths, transfer grants, device keys, or local authorization flags
    /// leave this store. Full history or an explicit bounded-size error.
    // A personal replica never retries another device's unsent messages or
    // receives a local recording grant. Retain the newest delivered items.
    pub(crate) fn recent(
        &self,
        peers: &BTreeSet<String>,
        budget: usize,
    ) -> Result<serde_json::Value> {
        ensure!(peers.len() <= MAX_CHATS, "Too many conversations");
        let mut history = BTreeMap::new();
        let limit = budget / peers.len().max(1);
        for id in peers {
            let mut recent = Vec::new();
            let mut left = limit.saturating_sub(id.len() + 8);
            for mut msg in self.history(id)?.into_iter().rev().filter(|m| m.delivered) {
                msg.grant_local = false;
                let len = serde_json::to_vec(&msg)?.len() + 1;
                if len > left {
                    continue;
                }
                left -= len;
                recent.push(msg);
            }
            if !recent.is_empty() {
                recent.reverse();
                history.insert(id.clone(), recent);
            }
        }
        Ok(serde_json::to_value(history)?)
    }
    pub fn export_history(
        &self,
        confirmed: &BTreeSet<String>,
        max_bytes: usize,
    ) -> Result<serde_json::Value> {
        ensure!(
            (2..=MAX_STORE_BYTES as usize).contains(&max_bytes),
            "Invalid chat sync size"
        );
        ensure!(confirmed.len() <= MAX_CHATS, "Too many synchronized chats");
        let _guard = self.lock()?;
        let mut out: BTreeMap<String, Vec<Message>> = BTreeMap::new();
        let mut bytes = 2usize;
        for id in confirmed {
            let peer = canonical_id(id)?;
            ensure!(peer == *id, "Noncanonical chat profile");
            let mut messages = self.read(&peer)?;
            if messages.is_empty() {
                continue;
            }
            for m in &mut messages {
                m.grant_local = false;
            }
            bytes = bytes
                .saturating_add(serde_json::to_vec(&messages)?.len())
                .saturating_add(peer.len() + 6);
            ensure!(
                bytes <= max_bytes,
                "Chat history exceeds private sync limit"
            );
            out.insert(peer, messages);
        }
        let value = serde_json::to_value(out)?;
        ensure!(
            serde_json::to_vec(&value)?.len() <= max_bytes,
            "Chat history exceeds private sync limit"
        );
        Ok(value)
    }
    pub fn import_history(
        &self,
        value: serde_json::Value,
        confirmed: &BTreeSet<String>,
    ) -> Result<()> {
        ensure!(
            serde_json::to_vec(&value)?.len() as u64 <= MAX_STORE_BYTES,
            "Chat history exceeds private sync limit"
        );
        let incoming: BTreeMap<String, Vec<Message>> = serde_json::from_value(value)?;
        ensure!(incoming.len() <= MAX_CHATS, "Too many synchronized chats");
        let _guard = self.lock()?;
        // Validate and merge all conversations before durable writes. A torn
        // multi-file write can be retried with the same monotonic merge.
        let mut merged = BTreeMap::new();
        for (peer, messages) in incoming {
            ensure!(
                canonical_id(&peer)? == peer && confirmed.contains(&peer),
                "Unapproved synchronized chat profile"
            );
            ensure!(messages.len() <= MAX_MESSAGES, "Chat history full");
            let mut local = self.read(&peer)?;
            let mut seen = BTreeSet::new();
            let mut dirty = false;
            for mut msg in messages {
                ensure!(
                    msg.peer == peer && msg.wire().validate().is_ok(),
                    "Invalid synchronized chat message"
                );
                ensure!(
                    seen.insert((msg.id.clone(), msg.direction as u8)),
                    "Duplicate message in synchronized history"
                );
                ensure!(
                    msg.direction != Direction::Incoming || msg.delivered,
                    "Invalid incoming delivery state"
                );
                // A remote own device cannot create a transfer grant on this
                // installation merely by syncing an outgoing metadata card.
                msg.grant_local = false;
                if let Some(old) = local
                    .iter_mut()
                    .find(|m| m.id == msg.id && m.direction == msg.direction)
                {
                    // The public legacy card and its optional inventory attachment
                    // are the same message. A smaller/older replica must not roll
                    // back a verified extension; competing full extensions fail.
                    ensure!(old.wire().legacy() == msg.wire().legacy(), "Conflicting synchronized message");
                    if let (Payload::Share(old_card), Payload::Share(new_card)) =
                        (&mut old.payload, &msg.payload)
                    {
                        match (&old_card.inventory, &new_card.inventory) {
                            (Some(a), Some(b)) => ensure!(a == b, "Conflicting synchronized inventory"),
                            (None, Some(b)) => {
                                old_card.inventory = Some(b.clone());
                                dirty = true;
                            }
                            _ => {}
                        }
                    }
                    dirty |= !old.delivered && msg.delivered;
                    old.delivered |= msg.delivered;
                } else {
                    ensure!(local.len() < MAX_MESSAGES, "Chat history full");
                    dirty = true;
                    local.push(msg);
                }
            }
            ensure!(
                local
                    .iter()
                    .filter(|m| m.direction == Direction::Outgoing
                        && !m.delivered
                        && (!matches!(m.payload, Payload::Share(_)) || m.grant_local))
                    .count()
                    <= MAX_PENDING,
                "Too many queued messages"
            );
            if dirty {
                merged.insert(peer, local);
            }
        }
        for (peer, messages) in merged {
            self.put(&peer, &messages)?;
        }
        Ok(())
    }

    pub fn history(&self, peer: &str) -> Result<Vec<Message>> {
        let peer = canonical_id(peer)?;
        let _guard = self.lock()?;
        let mut messages = self.read(&peer)?;
        messages.sort_by(|a, b| {
            a.created
                .cmp(&b.created)
                .then(a.id.cmp(&b.id))
                .then_with(|| (a.direction as u8).cmp(&(b.direction as u8)))
        });
        Ok(messages)
    }
    pub fn pending(&self, peer: &str) -> Result<Vec<WireMessage>> {
        Ok(self
            .history(peer)?
            .iter()
            .filter(|m| {
                m.direction == Direction::Outgoing
                    && !m.delivered
                    && (!matches!(m.payload, Payload::Share(_)) || m.grant_local)
            })
            .map(Message::wire)
            .collect())
    }
}

// Full histories are preserved rather than silently dropping unacked or old
// message IDs and allowing delayed duplicates to reappear. A future retention
// operation must persist deduplication tombstones before deleting messages.
#[cfg(test)]
mod tests {
    use super::*;
    fn profile() -> String {
        iroh::SecretKey::generate().public().to_string()
    }
    #[test]
    fn durable_authorized_queue_delivery_retry_and_exact_ack() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = profile();
        let b = profile();
        let stranger = profile();
        let send = Store::at(tmp.path().join("a"));
        let recv = Store::at(tmp.path().join("b"));
        let payload = Payload::Text("Hello 🎮".into());
        assert!(send.queue(&b, payload.clone(), false).is_err());
        let wire = send.queue(&b, payload.clone(), true)?;
        assert_eq!(send.pending(&b)?, vec![wire.clone()]);
        assert!(recv.receive(&a, wire.clone(), false).is_err());
        recv.receive(&a, wire.clone(), true)?;
        recv.receive(&a, wire.clone(), true)?; // retry after lost acknowledgment
        let mut conflict = wire.clone();
        conflict.payload = Payload::Text("Different".into());
        assert!(recv.receive(&a, conflict, true).is_err());
        assert!(send.ack(&stranger, &wire.id, true).is_err());
        assert!(send.ack(&b, &wire.id, false).is_err());
        assert!(recv.ack(&a, &wire.id, true).is_err()); // incoming does not match outgoing
        let again = Store::at(tmp.path().join("a"));
        assert_eq!(again.pending(&b)?, vec![wire.clone()]);
        again.ack(&b, &wire.id, true)?;
        again.ack(&b, &wire.id, true)?;
        assert!(again.pending(&b)?.is_empty());
        assert_eq!(again.history(&b)?[0].payload, payload);
        assert!(again.history(&b)?[0].delivered);
        assert_eq!(recv.history(&a)?.len(), 1);
        Ok(())
    }
    #[test]
    fn out_of_order_and_game_metadata_are_bounded() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let peer = profile();
        let store = Store::at(tmp.path().join("chat"));
        let card = ShareCard {
            inventory: None,
            plugin_id: "ravenswatch".into(),
            format: "ravenswatch-run-v1".into(),
            title: "A good run".into(),
            stats: vec![("Duration".into(), "30 min".into())],
            recording_ref: "opaque_run_123".into(),
            size_bytes: 1,
            blake3: "0".repeat(64),
            cells: vec![],
            accent: None,
            series: vec![],
        };
        let now = invites::now();
        let newer = WireMessage {
            id: message_id()?,
            created: now,
            payload: Payload::Share(card.clone()),
        };
        let older = WireMessage {
            id: message_id()?,
            created: now - 2,
            payload: Payload::Text("First".into()),
        };
        store.receive(&peer, newer.clone(), true)?;
        store.receive(&peer, older.clone(), true)?;
        assert_eq!(
            store
                .history(&peer)?
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec![older.id.as_str(), newer.id.as_str()]
        );
        let mut bad = card.clone();
        bad.recording_ref = "../recordings/private.zip".into();
        assert!(bad.validate().is_err());
        let mut bad = card.clone();
        bad.plugin_id = "https://evil".into();
        assert!(bad.validate().is_err());
        let mut bad = card;
        bad.stats = vec![("x".into(), "y".into()); 8];
        assert!(bad.validate().is_ok());
        bad.stats.push(("z".into(), "v".into()));
        assert!(bad.validate().is_err());
        assert!(
            Payload::Text("x".repeat(MAX_TEXT_BYTES + 1))
                .validate()
                .is_err()
        );
        assert!(Payload::Text("\u{202e}spoof".into()).validate().is_err());
        assert!(store.history("../x").is_err());
        Ok(())
    }

    #[test]
    fn inventory_extension_is_bounded_exact_and_lazy() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = profile();
        let b = profile();
        let other = profile();
        let send = Store::at(tmp.path().join("send"));
        let recv = Store::at(tmp.path().join("recv"));
        let export = tmp.path().join("export");
        fs::create_dir(&export)?;
        let file = export.join("run");
        fs::write(&file, b"real recording")?;
        let inventory = InventoryTimeline {
            items: vec!["Boots".into(), "Blink".into()],
            icons: BTreeMap::new(),
            changes: vec![(1000, 0, Some(0)), (2000, 1, Some(1)), (3000, 0, None)],
        };
        assert_eq!(inventory.at(999), [None; 6]);
        assert_eq!(inventory.at(1000)[0], Some(0));
        assert_eq!(inventory.at(2000)[1], Some(1));
        assert_eq!(inventory.at(3000)[0], None);
        let card = send.stage_share_with_inventory(
            &export,
            &file,
            "dota2".into(),
            "native".into(),
            "Match".into(),
            vec![],
            vec![],
            None,
            vec![ShareSeries {
                label: "GPM".into(),
                unit: "gold/min".into(),
                points: vec![(0, 100), (4000, 200)],
            }],
            Some(inventory.clone()),
        )?;
        let wire = send.queue(&b, Payload::Share(card.clone()), true)?;
        let legacy = wire.legacy();
        assert!(!serde_json::to_string(&legacy)?.contains("inventory"));
        recv.receive(&a, legacy.clone(), true)?;
        assert!(
            recv.attach_inventory(
                &other,
                &wire.id,
                &card.recording_ref,
                inventory.clone(),
                true
            )
            .is_err()
        );
        assert!(
            recv.attach_inventory(&a, &wire.id, "wrong", inventory.clone(), true)
                .is_err()
        );
        assert!(
            recv.attach_inventory(&a, &wire.id, &card.recording_ref, inventory.clone(), false)
                .is_err()
        );
        recv.attach_inventory(&a, &wire.id, &card.recording_ref, inventory.clone(), true)?;
        recv.attach_inventory(&a, &wire.id, &card.recording_ref, inventory.clone(), true)?;
        recv.receive(&a, legacy, true)?;
        assert_eq!(recv.history(&a)?[0].payload, Payload::Share(card.clone()));
        assert!(recv.cached_share(&a, &card, true)?.is_none());
        let mut bad = inventory.clone();
        bad.changes.push((3001, 0, None));
        assert!(bad.validate().is_err());
        let mut bad = inventory.clone();
        bad.changes[0].2 = Some(99);
        assert!(bad.validate().is_err());
        let mut bad = inventory.clone();
        bad.items = vec!["x".repeat(65)];
        assert!(bad.validate().is_err());
        let mut conflicting = inventory;
        conflicting.items[0] = "Other".into();
        assert!(
            recv.attach_inventory(&a, &wire.id, &card.recording_ref, conflicting, true)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn recording_transfer_only_explicit_granted_card_and_verified_bytes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = profile();
        let b = profile();
        let other = profile();
        let send = Store::at(tmp.path().join("send"));
        let recv = Store::at(tmp.path().join("recv"));
        let export = tmp.path().join("plugin-export");
        fs::create_dir(&export)?;
        let file = export.join("run");
        let data = vec![37u8; SHARE_CHUNK_BYTES * 2 + 19];
        fs::write(&file, &data)?;
        let outside = tmp.path().join("private");
        fs::write(&outside, b"private")?;
        let make = |source: &Path| {
            send.stage_share(
                &export,
                source,
                "ravenswatch".into(),
                "ravenswatch-run-v1".into(),
                "Run".into(),
                vec![],
                vec![],
                None,
                vec![],
            )
        };
        assert!(make(&outside).is_err());
        let card = make(&file)?;
        assert_eq!(card.size_bytes, data.len() as u64);
        assert_eq!(card.blake3, blake3::hash(&data).to_hex().to_string());
        assert!(
            send.serve_share_chunk(&b, &card.recording_ref, 0, true)
                .is_err()
        );
        let mut altered = card.clone();
        altered.title = "Modified".into();
        assert!(send.queue(&b, Payload::Share(altered), true).is_err());
        let wire = send.queue(&b, Payload::Share(card.clone()), true)?;
        assert!(
            send.serve_share_chunk(&other, &card.recording_ref, 0, true)
                .is_err()
        );
        assert!(
            send.serve_share_chunk(&b, &card.recording_ref, 0, false)
                .is_err()
        );
        assert!(send.serve_share_chunk(&b, "../private", 0, true).is_err());
        assert!(
            send.serve_share_chunk(&b, &card.recording_ref, 1, true)
                .is_err()
        );
        assert!(recv.begin_download(&a, &card, true).is_err());
        recv.receive(&a, wire, true)?;
        assert!(!recv.0.join("downloads").exists());
        assert!(recv.cached_share(&a, &card, true)?.is_none());
        assert!(send.local_share(&b, &card, true)?.is_some());
        assert!(send.local_share(&other, &card, true).is_err());
        assert!(recv.begin_download(&a, &card, false).is_err());
        let mut corrupt = recv.begin_download(&a, &card, true)?;
        let mut chunk = send.serve_share_chunk(&b, &card.recording_ref, 0, true)?;
        chunk.bytes_hex.replace_range(0..2, "ff");
        corrupt.append(chunk)?;
        while corrupt.offset() < card.size_bytes {
            corrupt.append(send.serve_share_chunk(
                &b,
                &card.recording_ref,
                corrupt.offset(),
                true,
            )?)?;
        }
        assert!(corrupt.finish().is_err());
        let mut download = recv.begin_download(&a, &card, true)?;
        assert!(
            download
                .append(send.serve_share_chunk(
                    &b,
                    &card.recording_ref,
                    SHARE_CHUNK_BYTES as u64,
                    true
                )?)
                .is_err()
        );
        while download.offset() < card.size_bytes {
            let chunk = send.serve_share_chunk(&b, &card.recording_ref, download.offset(), true)?;
            assert!(serde_json::to_vec(&chunk)?.len() < 32 * 1024);
            download.append(chunk)?;
        }
        let output = download.finish()?;
        assert_eq!(recv.cached_share(&a, &card, true)?, Some(output.clone()));
        assert_eq!(fs::read(output)?, data);
        Ok(())
    }

    #[test]
    fn preview_series_validation_and_private_history_handoff() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let friend = profile();
        let untrusted = profile();
        let old = Store::at(tmp.path().join("old"));
        let new = Store::at(tmp.path().join("new"));
        let series = ShareSeries {
            label: "Gold".into(),
            unit: "g".into(),
            points: vec![(0, -20), (30000, 15), (60000, 100)],
        };
        series.validate()?;
        let mut bad = series.clone();
        bad.points[1].0 = 0;
        assert!(bad.validate().is_err());
        let mut bad = series.clone();
        bad.points[1].1 = i32::MAX;
        assert!(bad.validate().is_err());
        let pending = old.queue(&friend, Payload::Text("queued".into()), true)?;
        let root = tmp.path().join("export");
        fs::create_dir(&root)?;
        let file = root.join("run");
        fs::write(&file, b"example run")?;
        let card = old.stage_share(
            &root,
            &file,
            "dota2".into(),
            "dota-match-v1".into(),
            "Match".into(),
            vec![],
            vec![],
            None,
            vec![series],
        )?;
        old.queue(&friend, Payload::Share(card.clone()), true)?;
        old.queue(&untrusted, Payload::Text("not sync".into()), true)?;
        let ids = BTreeSet::from([friend.clone()]);
        let bundle = old.export_history(&ids, 16 * 1024)?;
        assert!(old.export_history(&ids, 32).is_err());
        assert!(
            new.import_history(bundle.clone(), &BTreeSet::new())
                .is_err()
        );
        new.import_history(bundle.clone(), &ids)?;
        new.import_history(bundle, &ids)?;
        assert_eq!(new.history(&friend)?.len(), 2);
        assert!(new.history(&untrusted)?.is_empty());
        assert_eq!(new.pending(&friend)?, vec![pending.clone()]);
        assert!(
            new.serve_share_chunk(&friend, &card.recording_ref, 0, true)
                .is_err()
        );
        new.ack(&friend, &pending.id, true)?;
        new.import_history(old.export_history(&ids, 16 * 1024)?, &ids)?;
        assert!(new.pending(&friend)?.is_empty()); // sync never regresses acknowledgment
        assert!(
            old.serve_share_chunk(&friend, &card.recording_ref, 0, true)
                .is_ok()
        );
        Ok(())
    }

    #[test]
    fn forwarded_text_retry_preserves_exact_id_and_time() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let peer = profile();
        let store = Store::at(tmp.path().join("chat"));
        let id = new_message_id()?;
        let payload = Payload::Text("from own device".into());
        assert!(
            store
                .queue_forwarded(&peer, &id, payload.clone(), false)
                .is_err()
        );
        let first = store.queue_forwarded(&peer, &id, payload.clone(), true)?;
        assert_eq!(first.id, id);
        assert_eq!(store.queue_forwarded(&peer, &id, payload, true)?, first);
        assert!(
            store
                .queue_forwarded(&peer, &id, Payload::Text("different".into()), true)
                .is_err()
        );
        assert_eq!(store.pending(&peer)?.len(), 1);
        Ok(())
    }

    #[test]
    fn pending_limit_preserves_existing_queue_without_silent_loss() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let peer = profile();
        let store = Store::at(tmp.path().join("chat"));
        for _ in 0..MAX_PENDING {
            store.queue(&peer, Payload::Text("queued".into()), true)?;
        }
        assert!(
            store
                .queue(&peer, Payload::Text("overflow".into()), true)
                .is_err()
        );
        let pending = store.pending(&peer)?;
        assert_eq!(pending.len(), MAX_PENDING);
        store.ack(&peer, &pending[0].id, true)?;
        store.queue(&peer, Payload::Text("now room".into()), true)?;
        assert_eq!(store.pending(&peer)?.len(), MAX_PENDING);
        Ok(())
    }
}

#[test]
fn reply_preserves_only_opaque_reference_and_valid_text() -> Result<()> {
    let reply = Payload::Reply {
        to: "a".repeat(32),
        text: "Nice run".into(),
    };
    assert!(reply.validate().is_ok());
    let json = serde_json::to_string(&reply)?;
    assert_eq!(serde_json::from_str::<Payload>(&json)?, reply);
    assert!(
        Payload::Reply {
            to: "../outside".into(),
            text: "x".into()
        }
        .validate()
        .is_err()
    );
    assert!(
        Payload::Reply {
            to: "a".repeat(32),
            text: " ".into()
        }
        .validate()
        .is_err()
    );
    Ok(())
}
