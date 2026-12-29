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
pub fn offer(mut draft: Draft) -> io::Result<()> {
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
    let bytes = serde_json::to_vec(&draft).map_err(io::Error::other)?;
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
