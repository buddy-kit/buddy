//! Local host/plugin share offer contract. This never performs a network send:
//! the host asks the player which friend should receive the selected recording.
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Write},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
const MAX_FILE: u64 = 128 * 1024 * 1024;
static SERIAL: AtomicU64 = AtomicU64::new(0);
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cell {
    pub label: String,
    pub value: String,
    pub tooltip: String,
    pub icon_png: Option<Vec<u8>>,
}
/// Plugin-defined small, chronological preview. Times are milliseconds.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Series {
    pub label: String,
    pub unit: String,
    pub points: Vec<(u32, i32)>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Draft {
    pub title: String,
    pub stats: Vec<(String, String)>,
    pub cells: Vec<Cell>,
    #[serde(default)]
    pub series: Vec<Series>,
    #[serde(default)]
    pub accent: Option<[u8; 3]>,
    pub format: String,
    pub path: PathBuf,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Capability {
    pub version: u32,
    pub format: String,
}
fn invalid(e: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, e)
}
fn slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}
fn root() -> io::Result<PathBuf> {
    let p = PathBuf::from(
        std::env::var_os("BUDDY_SHARE_DIR").ok_or_else(|| invalid("Share requires Buddy host"))?,
    );
    if !p.is_absolute() || p.is_symlink() {
        return Err(invalid("Invalid share directory"));
    }
    p.canonicalize()
}
fn nonce() -> String {
    format!(
        "{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    )
}
pub fn available() -> bool {
    root().is_ok()
}
pub fn new_export(ext: &str) -> io::Result<PathBuf> {
    if !slug(ext) || ext.len() > 16 {
        return Err(invalid("Invalid recording extension"));
    }
    Ok(root()?.join(format!("recording-{}.{}", nonce(), ext)))
}
pub fn offer(draft: Draft) -> io::Result<()> {
    publish(draft, None, None)
}
/// Bounded, dictionary-indexed changes in a six-slot inventory. Times are ms.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryTimeline {
    pub items: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub icons: std::collections::BTreeMap<u8, String>,
    pub changes: Vec<(u32, u8, Option<u8>)>,
}
fn publish(
    mut draft: Draft,
    source_blake3: Option<String>,
    inventory: Option<InventoryTimeline>,
) -> io::Result<()> {
    let root = root()?;
    if !slug(&draft.format)
        || draft.title.trim().is_empty()
        || draft.title.chars().count() > 120
        || draft.stats.len() > 8
        || draft.cells.len() > 7
    {
        return Err(invalid("Invalid share metadata"));
    }
    let meta = draft.path.symlink_metadata()?;
    let path = draft.path.canonicalize()?;
    if !path.starts_with(&root) || !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FILE {
        return Err(invalid(
            "Recording must be a regular export inside Buddy share directory",
        ));
    }
    draft.path = path;
    let mut offer = serde_json::to_value(&draft).map_err(io::Error::other)?;
    if let Some(digest) = source_blake3 {
        if digest.len() != 64
            || !digest.bytes().all(|b| b.is_ascii_hexdigit())
            || draft.stats.len() >= 8
        {
            return Err(invalid("Invalid source digest or no space for reference"));
        }
        offer["source_blake3"] = digest.into();
    }
    if let Some(inventory) = inventory {
        if serde_json::to_vec(&inventory)
            .map_err(io::Error::other)?
            .len()
            > 8192
        {
            return Err(invalid("Inventory timeline too large"));
        }
        offer["inventory"] = serde_json::to_value(inventory).map_err(io::Error::other)?;
    }
    let bytes = serde_json::to_vec(&offer).map_err(io::Error::other)?;
    if bytes.len() > 64 * 1024 {
        return Err(invalid("Share metadata too large"));
    }
    let id = nonce();
    let tmp = root.join(format!("{id}.tmp"));
    let target = root.join(format!("{id}.offer.json"));
    let mut f = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(tmp, target)
}
#[test]
fn format_slugs_are_not_paths() {
    assert!(slug("ravenswatch-run-v1"));
    assert!(!slug("../escape"));
    assert!(!slug("http://x"));
}

/// Optional layout hints. They share the existing eight-stat budget and never
/// carry paths, executable actions, or permission to fetch another attachment.
#[derive(Default, Debug)]
pub struct CardView<'a> {
    /// Object keys in display order, with player-facing section names.
    pub groups: &'a [(&'a str, &'a str)],
    /// Scalar field used as the local icon catalog namespace.
    pub scope: Option<&'a str>,
    /// Cell label identifying the title and portrait.
    pub lead: Option<&'a str>,
    /// Fixed inventory positions, even when some slots are empty.
    pub slots: Option<u8>,
    /// Digest of the exact sanitized replay export. Only visible to the local host.
    pub source_blake3: Option<String>,
}

impl CardView<'_> {
    pub fn offer(self, draft: Draft) -> io::Result<()> {
        self.offer_with_inventory(draft, None)
    }
    pub fn offer_with_inventory(
        self,
        mut draft: Draft,
        inventory: Option<InventoryTimeline>,
    ) -> io::Result<()> {
        for &(key, title) in self.groups {
            if !slug(key)
                || key.len() > 17
                || title.trim().is_empty()
                || title.len() > 48
                || title.chars().any(char::is_control)
            {
                return Err(invalid("Invalid card group"));
            }
            draft.stats.push((format!("@group:{key}"), title.into()));
        }
        if let Some(key) = self.scope {
            if !slug(key) || key.len() > 48 {
                return Err(invalid("Invalid card namespace"));
            }
            draft.stats.push(("@scope".into(), key.into()));
        }
        if let Some(lead) = self.lead {
            if lead.is_empty() || lead.len() > 48 || lead.chars().any(char::is_control) {
                return Err(invalid("Invalid lead label"));
            }
            draft.stats.push(("@lead".into(), lead.into()));
        }
        if let Some(n) = self.slots {
            if !(1..=6).contains(&n) {
                return Err(invalid("Invalid slot count"));
            }
            draft.stats.push(("@slots".into(), n.to_string()));
        }
        publish(draft, self.source_blake3, inventory)
    }
}

/// A viewer may offer a derived plan to this local replay session only.
pub fn replay_plan(plan: &crate::build::Build) -> io::Result<()> {
    let Some(path) = std::env::var_os("BUDDY_REPLAY_PLAN").map(PathBuf::from) else {
        return Ok(());
    };
    let bytes = serde_json::to_vec(plan).map_err(io::Error::other)?;
    crate::build::Build::parse(&bytes, &plan.plugin).map_err(|_| invalid("Invalid replay plan"))?;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)?;
    f.write_all(&bytes)?;
    drop(f);
    std::fs::rename(tmp, path)
}
