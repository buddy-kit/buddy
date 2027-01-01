//! Private collections ride the same authenticated game connection as archives.
use super::Replica;
use crate::{
    Transport,
    collections::{Collection, MAX},
};
use anyhow::{Result, ensure};
use std::sync::Arc;
use tokio::time::{Duration, timeout};

pub(super) const PREFIX: &[u8] = b"buddy-objects-v1:";
const PAGE: usize = 30 * 1024;
type Apply = dyn Fn(Option<Collection>) -> Result<Collection> + Send + Sync;
#[derive(Clone)]
pub struct Objects {
    prefix: Vec<u8>,
    apply: Arc<Apply>,
}
impl Objects {
    /// Scope to the plugin, object type and schema. The callback commits a
    /// validated merge atomically, or snapshots local changes on None.
    pub fn new(
        plugin: &str,
        kind: &str,
        schema: u16,
        apply: impl Fn(Option<Collection>) -> Result<Collection> + Send + Sync + 'static,
    ) -> Result<Self> {
        for key in [plugin, kind] {
            ensure!(
                (1..=64).contains(&key.len())
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "Invalid collection key"
            );
        }
        ensure!(schema > 0, "Invalid schema");
        Ok(Self {
            prefix: format!("{plugin}/{kind}/{schema}:").into_bytes(),
            apply: Arc::new(apply),
        })
    }
    pub(super) fn refresh(&self) -> Result<Snapshot> {
        let c = (self.apply)(None)?;
        c.validate()?;
        let bytes = serde_json::to_vec(&c)?;
        Ok(Snapshot {
            digest: blake3::hash(&bytes),
            bytes,
        })
    }
    pub(super) fn page(&self, req: &[u8], snap: &Snapshot) -> Option<Vec<u8>> {
        let index =
            u16::from_le_bytes(req.strip_prefix(self.prefix.as_slice())?.try_into().ok()?) as usize;
        let mut reply = snap.digest.as_bytes().to_vec();
        reply.extend(snap.bytes.get(index * PAGE..)?.iter().take(PAGE));
        Some(reply)
    }
    pub(super) async fn pull(
        &self,
        r: Replica,
        net: Transport,
        peer: String,
        known: Option<[u8; 32]>,
    ) -> Result<[u8; 32]> {
        let mut bytes = Vec::new();
        let mut digest = None;
        for i in 0..=MAX / PAGE {
            ensure!(r.object_allowed(&peer), "Device unavailable");
            let req = [PREFIX, &self.prefix, &(i as u16).to_le_bytes()].concat();
            let reply = timeout(Duration::from_secs(8), net.request(&peer, req)).await??;
            ensure!(
                (32..=32 + PAGE).contains(&reply.len()),
                "Bad collection page"
            );
            let (key, body) = reply.split_at(32);
            let hash: [u8; 32] = key.try_into()?;
            if i == 0 && known == Some(hash) {
                return Ok(hash);
            }
            ensure!(
                digest.get_or_insert(hash) == &hash && bytes.len() + body.len() <= MAX,
                "Collection changed"
            );
            bytes.extend_from_slice(body);
            if body.len() < PAGE {
                ensure!(
                    blake3::hash(&bytes).as_bytes() == &hash,
                    "Incomplete collection"
                );
                let collection: Collection = serde_json::from_slice(&bytes)?;
                collection.validate()?;
                ensure!(r.object_allowed(&peer), "Device removed");
                (self.apply)(Some(collection))?;
                return Ok(hash);
            }
        }
        anyhow::bail!("Incomplete collection")
    }
}
pub(super) struct Snapshot {
    digest: blake3::Hash,
    bytes: Vec<u8>,
}

impl Replica {
    pub fn with_objects(mut self, objects: Objects) -> Self {
        self.objects = Some(objects);
        self
    }
    pub(super) fn object_allowed(&self, peer: &str) -> bool {
        self.personal && self.settings_editors().contains(peer)
    }
}

#[test]
fn collection_pages_require_the_declared_schema_and_namespace() -> Result<()> {
    let c = Objects::new("example", "plans", 1, |_| Ok(Collection::default()))?;
    let snap = c.refresh()?;
    assert!(c.page(b"example/plans/1:\0\0", &snap).is_some());
    for req in [
        b"example/plans/2:\0\0".as_slice(),
        b"other/plans/1:\0\0",
        b"example/plans/1:\xff\xff",
    ] {
        assert!(c.page(req, &snap).is_none());
    }
    Ok(())
}
