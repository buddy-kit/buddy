//! Private asset cache. Only local plugin code supplies names, paths and decoders.
use crate::{Transport, replica::Replica};
use anyhow::{Result, ensure};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::time::{Duration, Instant};

type Id = [u8; 32];
pub(crate) const PREFIX: &[u8] = b"assets-v1:";
const QUERY: u8 = 0;
const READ: u8 = 1;
const PAGE: usize = 512;
const BLOCK: usize = 30 * 1024;

/// A plugin-specific allowlist. Use stable logical names across installs and
/// change the name when an incompatible encoding replaces an existing asset.
pub struct Assets {
    cache: PathBuf,
    entries: BTreeMap<Id, Option<PathBuf>>,
    limit: usize,
    validate: fn(&[u8]) -> bool,
}

impl Assets {
    pub fn new(cache: PathBuf, limit: usize, validate: fn(&[u8]) -> bool) -> Result<Self> {
        ensure!(
            (1..=4 * 1024 * 1024).contains(&limit),
            "Invalid asset limit"
        );
        Ok(Self {
            cache,
            entries: BTreeMap::new(),
            limit,
            validate,
        })
    }

    /// Register a wanted asset. Only a valid original may be offered to peers.
    pub fn register(&mut self, name: &str, original: Option<PathBuf>) -> Result<()> {
        ensure!(
            !name.is_empty() && self.entries.len() < 4096,
            "Invalid asset catalog"
        );
        let id = *blake3::hash(name.as_bytes()).as_bytes();
        let original = original.filter(|path| self.read(path).is_ok());
        let slot = self.entries.entry(id).or_default();
        if slot.is_none() {
            *slot = original;
        }
        Ok(())
    }

    /// Filename under the shared cache directory, also usable by a separate viewer.
    pub fn cache_name(name: &str) -> String {
        blake3::hash(name.as_bytes()).to_hex().to_string()
    }

    fn path(&self, id: &Id) -> PathBuf {
        self.cache
            .join(blake3::Hash::from_bytes(*id).to_hex().as_str())
    }

    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= self.limit as u64,
            "Invalid asset file"
        );
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(self.limit as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(self.valid(&bytes), "Invalid asset data");
        Ok(bytes)
    }

    fn valid(&self, data: &[u8]) -> bool {
        !data.is_empty() && data.len() <= self.limit && (self.validate)(data)
    }

    fn missing(&self) -> Vec<Id> {
        self.entries
            .iter()
            .filter_map(|(id, source)| {
                (source.is_none() && self.read(&self.path(id)).is_err()).then_some(*id)
            })
            .collect()
    }

    fn store(&self, id: &Id, bytes: &[u8]) -> Result<()> {
        ensure!(
            matches!(self.entries.get(id), Some(None)) && self.valid(bytes),
            "Rejected asset"
        );
        let mut tmp = tempfile::NamedTempFile::new_in(&self.cache)?;
        tmp.write_all(bytes)?;
        tmp.persist(self.path(id))?;
        Ok(())
    }

    pub(crate) fn reply(&self, packet: &[u8]) -> Option<Vec<u8>> {
        let (&kind, body) = packet.strip_prefix(PREFIX)?.split_first()?;
        match kind {
            QUERY if (32..=32 * PAGE).contains(&body.len()) && body.len().is_multiple_of(32) => {
                Some(
                    body.as_chunks::<32>()
                        .0
                        .iter()
                        .map(|id| u8::from(matches!(self.entries.get(id), Some(Some(_)))))
                        .collect(),
                )
            }
            READ if body.len() == 34 => {
                let (id, index) = body.split_at(32);
                let file = self.entries.get(id)?.as_ref()?;
                let start = usize::from(u16::from_le_bytes(index.try_into().ok()?)) * BLOCK;
                if start >= self.limit {
                    return None;
                }
                let data = self.read(file).ok()?;
                let chunk = data.get(start..data.len().min(start + BLOCK))?;
                if chunk.is_empty() {
                    return None;
                }
                let mut out = blake3::hash(&data).as_bytes().to_vec();
                out.extend((data.len() as u32).to_le_bytes());
                out.extend(chunk);
                Some(out)
            }
            _ => None,
        }
    }
}

// An empty archive cursor cannot match a filename. Older workers return []
// without closing the multiplexed connection on an unknown RPC.
pub(crate) const PROBE: &[u8] = br#"{"List":""}"#;

impl Assets {
    async fn fetch<F, Fut>(&self, id: &Id, request: &F) -> Result<Vec<u8>>
    where
        F: Fn(Vec<u8>) -> Fut,
        Fut: Future<Output = Result<Vec<u8>>>,
    {
        let mut bytes = Vec::new();
        let mut revision = None;
        for page in 0..self.limit.div_ceil(BLOCK) {
            let packet = [PREFIX, &[READ], id, &(page as u16).to_le_bytes()].concat();
            let reply = request(packet).await?;
            ensure!(reply.len() > 36, "Missing asset page");
            let (header, block) = reply.split_at(36);
            let size = u32::from_le_bytes(header[32..].try_into()?) as usize;
            ensure!(
                size <= self.limit && block.len() == size.saturating_sub(bytes.len()).min(BLOCK),
                "Bad asset size"
            );
            ensure!(
                revision.get_or_insert_with(|| header.to_vec()) == header,
                "Asset changed"
            );
            bytes.extend_from_slice(block);
            if bytes.len() == size {
                ensure!(
                    blake3::hash(&bytes).as_bytes() == &header[..32],
                    "Incomplete asset"
                );
                return Ok(bytes);
            }
        }
        anyhow::bail!("Incomplete asset")
    }

    async fn pull<F, Fut>(&self, missing: &mut Vec<Id>, request: F) -> Result<()>
    where
        F: Fn(Vec<u8>) -> Fut,
        Fut: Future<Output = Result<Vec<u8>>>,
    {
        if missing.is_empty()
            || tokio::time::timeout(Duration::from_secs(4), request(PROBE.to_vec())).await??
                != PREFIX
        {
            return Ok(());
        }
        for ids in missing.chunks(PAGE) {
            let flags = request([PREFIX, &[QUERY], ids.as_flattened()].concat()).await?;
            ensure!(flags.len() == ids.len(), "Invalid asset inventory");
            for (id, flag) in ids.iter().zip(flags) {
                if flag == 1 && self.read(&self.path(id)).is_err() {
                    let bytes = self.fetch(id, &request).await?;
                    self.store(id, &bytes)?;
                }
            }
        }
        missing.retain(|id| self.read(&self.path(id)).is_err());
        Ok(())
    }

    pub(crate) async fn sync(
        self: &Arc<Self>,
        replica: &crate::replica::Replica,
        net: &crate::Transport,
    ) -> Result<bool> {
        let this = self.clone();
        let mut missing = tokio::task::spawn_blocking(move || this.missing()).await?;
        if missing.is_empty() {
            return Ok(true);
        }
        fs::create_dir_all(&self.cache)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.cache.join(".sync.lock"))?;
        lock.try_lock()?;
        // A single writer across all peers. A partial fetch leaves completed files usable.
        for peer in replica.confirmed_pairs() {
            if missing.is_empty() {
                break;
            }
            let request = |packet| async {
                ensure!(replica.asset_grant(&peer), "Device removed");
                let bytes = net.request(&peer, packet).await?;
                ensure!(replica.asset_grant(&peer), "Device removed");
                Ok(bytes)
            };
            if self.pull(&mut missing, request).await.is_err() {
                missing.retain(|id| self.read(&self.path(id)).is_err());
            }
        }
        Ok(missing.is_empty())
    }
}

pub(crate) type Factory = Arc<dyn Fn() -> Result<Assets> + Send + Sync>;

/// Keep discovery and disk work off the live replication loop.
#[derive(Default)]
pub(crate) struct Worker {
    active: tokio::task::JoinSet<Result<bool>>,
    source: Option<Arc<Assets>>,
    loading: tokio::task::JoinSet<Result<Assets>>,
    next: Option<Instant>,
    retry: u64,
    refresh: Option<Instant>,
    peers: std::collections::BTreeSet<String>,
}

impl Worker {
    pub fn respond(&self, replica: &Replica, msg: crate::IncomingRequest) {
        if let Some(source) = self.source.clone()
            && replica.asset_grant(&msg.peer)
        {
            if msg.bytes == PROBE {
                let _ = msg.reply.send(PREFIX.to_vec());
            } else {
                tokio::task::spawn_blocking(move || {
                    let _ = msg.reply.send(source.reply(&msg.bytes).unwrap_or_default());
                });
            }
        } else {
            let _ = msg.reply.send(if msg.bytes == PROBE {
                b"[]".to_vec()
            } else {
                Vec::new()
            });
        }
    }

    pub fn tick(&mut self, replica: &Replica, net: &Transport, factory: &Factory) {
        while let Some(done) = self.active.try_join_next() {
            let delay = match done {
                Ok(Ok(true)) => 300,
                Ok(Ok(false)) => self.retry,
                Ok(Err(e)) => {
                    eprintln!("Asset cache: {e}");
                    60
                }
                Err(e) => {
                    eprintln!("Asset sync: {e}");
                    60
                }
            };
            self.next = Some(Instant::now() + Duration::from_secs(delay));
            self.retry = (self.retry * 2).min(60);
        }
        let peers = replica.confirmed_pairs();
        if peers.is_empty() {
            self.peers.clear();
            return;
        }
        let now = Instant::now();
        if let Some(result) = self.loading.try_join_next() {
            match result {
                Ok(Ok(assets)) => self.source = Some(Arc::new(assets)),
                Ok(Err(e)) => eprintln!("Asset discovery: {e}"),
                Err(e) => eprintln!("Asset worker: {e}"),
            }
        }
        if self.loading.is_empty() && self.refresh.is_none_or(|t| t <= now) {
            let load = factory.clone();
            self.loading.spawn_blocking(move || load());
            self.refresh = Some(now + Duration::from_secs(300));
        }
        if !self.active.is_empty() || (peers == self.peers && self.next.is_some_and(|t| t > now)) {
            return;
        }
        if self.peers != peers {
            self.retry = 3;
            self.peers = peers;
        }
        let (replica, net) = (replica.clone(), net.clone());
        let Some(source) = self.source.clone() else {
            return;
        };
        self.active
            .spawn(async move { source.sync(&replica, &net).await });
    }
}

#[cfg(test)]
#[path = "asset_tests.rs"]
mod tests;
