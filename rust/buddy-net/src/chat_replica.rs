//! Private own-device anti-entropy. This module is never serialized into
//! the public friend protocol. Read markers are separate from Message/WireMessage,
//! delivery acknowledgements and recording grants.
use super::*;

pub const ENTRY_LIMIT: usize = MAX_CARD_BYTES + 1024;
pub const CHUNK_BYTES: usize = 12 * 1024;
pub const INDEX_PAGE: usize = 48;
pub const CONTACT_PAGE: usize = 16;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub key: String,
    pub digest: String,
    pub size: usize,
    pub read: bool,
}
impl Entry {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_key(&self.key)
                && valid_digest(&self.digest)
                && (1..=ENTRY_LIMIT).contains(&self.size)
                && (!self.read || self.key.starts_with('i')),
            "Invalid private chat entry"
        );
        Ok(())
    }
}
fn valid_key(key: &str) -> bool {
    key.len() == 33 && matches!(key.as_bytes()[0], b'i' | b'o') && valid_message_id(&key[1..])
}
fn key(msg: &Message) -> String {
    format!(
        "{}{}",
        if msg.direction == Direction::Incoming {
            "i"
        } else {
            "o"
        },
        msg.id
    )
}
fn wire(msg: &Message) -> Result<Vec<u8>> {
    ensure!(msg.delivered, "Undelivered private chat entry");
    msg.wire().validate()?;
    let mut copy = msg.clone();
    copy.grant_local = false;
    let bytes = serde_json::to_vec(&copy)?;
    ensure!(
        bytes.len() <= ENTRY_LIMIT,
        "Private chat entry exceeds budget"
    );
    Ok(bytes)
}
fn hash(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Contact {
    pub peer: String,
    pub digest: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Call {
    Catalog {
        after: Option<String>,
    },
    Index {
        peer: String,
        after: Option<String>,
    },
    Fetch {
        peer: String,
        entry: Entry,
        offset: usize,
    },
}
impl Call {
    pub fn validate(&self) -> Result<()> {
        let canonical = |id: &str| canonical_id(id).is_ok_and(|v| v == id);
        match self {
            Self::Catalog { after } => ensure!(
                after.as_deref().is_none_or(canonical),
                "Invalid private catalog cursor"
            ),
            Self::Index { peer, after } => ensure!(
                canonical(peer) && after.as_deref().is_none_or(valid_key),
                "Invalid private index request"
            ),
            Self::Fetch {
                peer,
                entry,
                offset,
            } => {
                entry.validate()?;
                ensure!(
                    canonical(peer) && *offset < entry.size,
                    "Invalid private entry range"
                );
            }
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Reply {
    Catalog {
        contacts: Vec<Contact>,
        next: Option<String>,
    },
    Index {
        entries: Vec<Entry>,
        next: Option<String>,
    },
    Chunk {
        offset: usize,
        bytes: String,
    },
}
impl Reply {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Catalog { contacts, next } => {
                ensure!(
                    contacts.len() <= CONTACT_PAGE
                        && contacts.windows(2).all(|p| p[0].peer < p[1].peer),
                    "Invalid private catalog page"
                );
                for v in contacts {
                    ensure!(
                        canonical_id(&v.peer)? == v.peer && valid_digest(&v.digest),
                        "Invalid contact digest"
                    );
                }
                ensure!(
                    next.as_ref()
                        .is_none_or(|k| contacts.last().is_some_and(|c| &c.peer == k)),
                    "Invalid private catalog cursor"
                );
            }
            Self::Index { entries, next } => {
                ensure!(
                    entries.len() <= INDEX_PAGE && entries.windows(2).all(|p| p[0].key < p[1].key),
                    "Invalid private index page"
                );
                for v in entries {
                    v.validate()?;
                }
                ensure!(
                    next.as_ref()
                        .is_none_or(|k| entries.last().is_some_and(|e| &e.key == k)),
                    "Invalid private index cursor"
                );
            }
            Self::Chunk { offset, bytes } => {
                ensure!(
                    *offset < ENTRY_LIMIT && !bytes.is_empty(),
                    "Invalid private chat chunk"
                );
                let _ = unhex(bytes, CHUNK_BYTES)?;
            }
        }
        Ok(())
    }
}
pub(crate) fn decode_chunk(bytes: &str) -> Result<Vec<u8>> {
    unhex(bytes, CHUNK_BYTES)
}
pub(crate) fn encode_recording_chunk(bytes: &[u8]) -> String {
    hex(bytes)
}

impl Store {
    /// A sibling may request only a card already received from the exact
    /// confirmed friend; no arbitrary local path or outgoing grant.
    pub(crate) fn received_card(
        &self,
        peer: &str,
        reference: &str,
        digest: &str,
        size: u64,
    ) -> Result<ShareCard> {
        let _lock = self.lock()?;
        self.read(peer)?
            .into_iter()
            .find_map(|m| match m.payload {
                Payload::Share(card)
                    if m.direction == Direction::Incoming
                        && m.delivered
                        && card.recording_ref == reference
                        && card.blake3 == digest
                        && card.size_bytes == size =>
                {
                    Some(card)
                }
                _ => None,
            })
            .context("No matching received recording")
    }
    fn read_marker_path(&self, peer: &str) -> Result<PathBuf> {
        Ok(self
            .0
            .join("read-v1")
            .join(format!("{}.json", canonical_id(peer)?)))
    }
    fn read_markers_unlocked(&self, peer: &str) -> Result<BTreeSet<String>> {
        let path = self.read_marker_path(peer)?;
        let meta = match path.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= 24 * 1024,
            "Invalid private read markers"
        );
        let ids: BTreeSet<String> = serde_json::from_slice(&fs::read(path)?)?;
        ensure!(
            ids.len() <= MAX_MESSAGES && ids.iter().all(|id| valid_message_id(id)),
            "Invalid private read IDs"
        );
        Ok(ids)
    }
    pub(crate) fn read_markers(&self, peer: &str) -> Result<BTreeSet<String>> {
        let _lock = self.lock()?;
        self.read_markers_unlocked(peer)
    }
    /// Monotonic, exact incoming IDs only. Never creates a marker for an
    /// outgoing/absent message or overwrites a concurrent read on a sibling.
    pub(crate) fn mark_read(&self, peer: &str, ids: &BTreeSet<String>) -> Result<()> {
        ensure!(
            ids.len() <= MAX_MESSAGES && ids.iter().all(|id| valid_message_id(id)),
            "Invalid read IDs"
        );
        let _lock = self.lock()?;
        let incoming = self
            .read(peer)?
            .into_iter()
            .filter(|m| m.direction == Direction::Incoming)
            .map(|m| m.id)
            .collect::<BTreeSet<_>>();
        let mut existing = self.read_markers_unlocked(peer)?;
        let old = existing.clone();
        existing.retain(|id| incoming.contains(id));
        existing.extend(ids.intersection(&incoming).cloned());
        if existing != old {
            let path = self.read_marker_path(peer)?;
            let dir = path.parent().context("Missing read marker directory")?;
            ensure!(!dir.is_symlink(), "Linked read marker directory");
            fs::create_dir_all(dir)?;
            ensure!(!dir.is_symlink(), "Linked read marker directory");
            let mut f = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(&mut f, &existing)?;
            f.flush()?;
            f.as_file().sync_all()?;
            f.persist(&path)
                .context("Could not save private read markers")?;
        }
        Ok(())
    }
    pub(crate) fn private_entries(&self, peer: &str) -> Result<BTreeMap<String, Entry>> {
        let _lock = self.lock()?;
        let markers = self.read_markers_unlocked(peer)?;
        let mut entries = BTreeMap::new();
        for msg in self.read(peer)?.into_iter().filter(|m| m.delivered) {
            let bytes = wire(&msg)?;
            let key = key(&msg);
            let e = Entry {
                key: key.clone(),
                digest: hash(&bytes),
                size: bytes.len(),
                read: msg.direction == Direction::Incoming && markers.contains(&msg.id),
            };
            ensure!(
                entries.insert(key, e).is_none(),
                "Duplicate local private message"
            );
        }
        Ok(entries)
    }
    pub(crate) fn private_digest(&self, peer: &str) -> Result<String> {
        Ok(hash(&serde_json::to_vec(&self.private_entries(peer)?)?))
    }
    pub(crate) fn private_reply(&self, call: Call, confirmed: &BTreeSet<String>) -> Result<Reply> {
        ensure!(confirmed.len() <= MAX_CHATS, "Too many confirmed friends");
        call.validate()?;
        match call {
            Call::Catalog { after } => {
                let mut selected = confirmed
                    .iter()
                    .filter(|peer| after.as_ref().is_none_or(|a| *peer > a))
                    .take(CONTACT_PAGE + 1)
                    .collect::<Vec<_>>();
                let extra = selected.len() > CONTACT_PAGE;
                if extra {
                    selected.pop();
                }
                let contacts = selected
                    .iter()
                    .map(|peer| {
                        Ok(Contact {
                            peer: (**peer).clone(),
                            digest: self.private_digest(peer)?,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                let next = if extra {
                    contacts.last().map(|c| c.peer.clone())
                } else {
                    None
                };
                Ok(Reply::Catalog { contacts, next })
            }
            Call::Index { peer, after } => {
                ensure!(confirmed.contains(&peer), "Unconfirmed private chat");
                let mut entries = self
                    .private_entries(&peer)?
                    .into_values()
                    .filter(|v| after.as_ref().is_none_or(|a| &v.key > a))
                    .take(INDEX_PAGE + 1)
                    .collect::<Vec<_>>();
                let extra = entries.len() > INDEX_PAGE;
                if extra {
                    entries.pop();
                }
                let next = if extra {
                    entries.last().map(|e| e.key.clone())
                } else {
                    None
                };
                Ok(Reply::Index { entries, next })
            }
            Call::Fetch {
                peer,
                entry,
                offset,
            } => {
                ensure!(confirmed.contains(&peer), "Unconfirmed private chat");
                let _lock = self.lock()?;
                let msg = self
                    .read(&peer)?
                    .into_iter()
                    .find(|m| m.delivered && key(m) == entry.key)
                    .context("Private message unavailable")?;
                let bytes = wire(&msg)?;
                ensure!(
                    bytes.len() == entry.size && hash(&bytes) == entry.digest,
                    "Private message changed; retry"
                );
                let end = offset.saturating_add(CHUNK_BYTES).min(bytes.len());
                Ok(Reply::Chunk {
                    offset,
                    bytes: hex(&bytes[offset..end]),
                })
            }
        }
    }
    pub(crate) fn private_import(&self, peer: &str, entry: &Entry, data: &[u8]) -> Result<()> {
        entry.validate()?;
        ensure!(
            data.len() == entry.size && hash(data) == entry.digest,
            "Private message digest mismatch"
        );
        let msg: Message = serde_json::from_slice(data)?;
        ensure!(
            key(&msg) == entry.key && msg.peer == peer && msg.delivered && !msg.grant_local,
            "Invalid private message metadata"
        );
        let value = serde_json::to_value(BTreeMap::from([(peer.to_owned(), vec![msg])]))?;
        self.import_history(value, &BTreeSet::from([peer.to_owned()]))?;
        if entry.read {
            self.mark_read(peer, &BTreeSet::from([entry.key[1..].to_owned()]))?;
        }
        Ok(())
    }
}
