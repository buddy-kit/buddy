//! Optional shared stars and owner-authorized retention for paired libraries.
use super::{Replica, Transport, devices::DeviceStore};
use crate::{
    canonical_id,
    recordings::{self, Library},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) const PREFIX: &[u8] = b"buddy-retention/1:";

/// Archive names are relative to the recordings directory. Only the local
/// plugin may choose a limit and partition originals into oldest-first runs.
#[derive(Clone, Copy)]
pub struct Retention {
    pub legacy_stars: fn(&Library, Option<&str>) -> Result<BTreeSet<String>>,
    pub groups: fn(&Library) -> Result<Vec<Vec<String>>>,
    /// Zero means Unlimited.
    pub limit: fn() -> Result<usize>,
}

// Per-installation counters. Odd = added, even = observed and removed.
// An unstar never removes a concurrent, unseen star on another device.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Stars(BTreeMap<String, BTreeMap<u64, u64>>);

impl Stars {
    fn contains(&self, name: &str) -> bool {
        self.0
            .get(name)
            .is_some_and(|votes| votes.values().any(|v| v % 2 == 1))
    }

    fn set(&mut self, name: String, author: u64, starred: bool) -> Result<()> {
        if starred {
            let v = self.0.entry(name).or_default().entry(author).or_default();
            if *v % 2 == 0 {
                *v = v.checked_add(1).context("Star counter overflow")?;
            }
        } else if let Some(votes) = self.0.get_mut(&name) {
            for v in votes.values_mut().filter(|v| **v % 2 == 1) {
                *v = v.checked_add(1).context("Star counter overflow")?;
            }
        }
        Ok(())
    }

    fn merge(&mut self, lib: &Library, other: Self) -> Result<()> {
        for (name, votes) in other.0 {
            ensure!(recordings::allowed(lib, &name), "Invalid favorite");
            let local = self.0.entry(name).or_default();
            for (id, value) in votes {
                let v = local.entry(id).or_default();
                *v = (*v).max(value);
            }
        }
        Ok(())
    }
}

type Removal = BTreeMap<String, String>;

#[derive(Serialize, Deserialize)]
struct State {
    author: u64,
    stars: Stars,
    pending: Option<u64>,
    retiring: Option<Removal>,
    removed: Vec<Removal>,
    received: usize,
}

#[derive(Serialize, Deserialize)]
enum Request {
    Push(Stars),
    Exchange { stars: Stars, after: Option<String> },
    Remove { offset: usize, groups: Vec<Removal> },
}

#[derive(Serialize, Deserialize)]
struct Page {
    stars: Stars,
    more: bool,
    version: String,
    offset: usize,
}

impl Stars {
    fn page(&self, after: Option<&String>) -> Result<(Stars, bool)> {
        use std::ops::Bound::{Excluded, Unbounded};
        let mut bytes = 0;
        let mut page = Stars::default();
        for (name, votes) in self
            .0
            .range::<String, _>((after.map_or(Unbounded, Excluded), Unbounded))
        {
            bytes += name.len() + serde_json::to_vec(votes)?.len() + 4;
            if bytes > crate::MAX_BYTES - 512 {
                ensure!(!page.0.is_empty(), "Oversized vote");
                return Ok((page, true));
            }
            page.0.insert(name.clone(), votes.clone());
        }
        Ok((page, false))
    }
}

fn nonce() -> Result<u64> {
    getrandom::u64().map_err(|e| anyhow::anyhow!("{e}"))
}

fn digest(path: &Path) -> Result<String> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file() && meta.len() <= 64 << 20, "Invalid archive");
    let mut hash = blake3::Hasher::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(hash.finalize().to_hex().to_string())
}

struct Locked {
    _lock: fs::File,
    path: PathBuf,
    state: State,
}

impl Locked {
    // Only resume a recorded decision, never infer cleanup from a missing file.
    fn finish(&mut self, lib: &Library) -> Result<()> {
        let Some(group) = self.state.retiring.take() else {
            return Ok(());
        };
        for (name, expected) in &group {
            ensure!(recordings::allowed(lib, name), "Invalid pending archive");
            let path = lib.originals.join(name);
            if self.state.stars.contains(name)
                || (path.try_exists()? && digest(&path)? != *expected)
            {
                return self.save();
            }
        }
        for name in group.keys() {
            match fs::remove_file(lib.originals.join(name)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                other => other?,
            }
        }
        self.state.removed.push(group);
        self.save()
    }

    fn save(&self) -> Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer(&mut tmp, &self.state)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path)?;
        Ok(())
    }
}

impl Retention {
    fn open(&self, lib: &Library, owner: Option<&str>) -> Result<Locked> {
        let key = owner
            .map(canonical_id)
            .transpose()?
            .unwrap_or_else(|| "local".into());
        let root = lib.originals.parent().context("Missing library")?;
        let dir = root.join(".retention-v1");
        ensure!(!root.is_symlink() && !dir.is_symlink(), "Linked library");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{key}.json"));
        let lock = path.with_extension("lock");
        ensure!(
            !path.is_symlink() && !lock.is_symlink(),
            "Linked star state"
        );
        let file = fs::File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock)?;
        file.lock()?;
        if path.try_exists()? {
            let state = serde_json::from_slice(&fs::read(&path)?)?;
            return Ok(Locked {
                _lock: file,
                path,
                state,
            });
        }
        let author = nonce()?;
        let mut stars = Stars::default();
        for name in (self.legacy_stars)(lib, owner)? {
            ensure!(recordings::allowed(lib, &name), "Invalid legacy star");
            stars.set(name, author, true)?;
        }
        let db = Locked {
            _lock: file,
            path,
            state: State {
                author,
                stars,
                pending: None,
                retiring: None,
                removed: vec![],
                received: 0,
            },
        };
        db.save()?;
        Ok(db)
    }

    /// None selects originals. A peer ID selects only that owner's cached library.
    pub fn stars(&self, lib: &Library, owner: Option<&str>) -> Result<BTreeSet<String>> {
        let stars = self.open(lib, owner)?.state.stars;
        Ok(stars
            .0
            .keys()
            .filter(|name| stars.contains(name))
            .cloned()
            .collect())
    }

    pub fn set_star(
        &self,
        lib: &Library,
        owner: Option<&str>,
        names: &[String],
        starred: bool,
    ) -> Result<()> {
        let mut db = self.open(lib, owner)?;
        for name in names {
            ensure!(recordings::allowed(lib, name), "Invalid recording");
            db.state.stars.set(name.clone(), db.state.author, starred)?;
        }
        db.save()
    }

    fn answer(&self, lib: &Library, peer: &str, request: Request) -> Result<Vec<u8>> {
        let mut db = self.open(lib, Some(peer))?;
        match request {
            Request::Push(_) | Request::Exchange { .. } => {
                let (remote, after, push) = match request {
                    Request::Push(remote) => (remote, None, true),
                    Request::Exchange { stars, after } => (stars, after, false),
                    _ => unreachable!(),
                };
                let before = db.state.stars.clone();
                db.state.stars.merge(lib, remote)?;
                if before != db.state.stars {
                    db.save()?;
                }
                if push {
                    return Ok(vec![1]);
                }
                let (stars, more) = db.state.stars.page(after.as_ref())?;
                let version = blake3::hash(&serde_json::to_vec(&db.state.stars)?)
                    .to_hex()
                    .to_string();
                Ok(serde_json::to_vec(&Page {
                    stars,
                    more,
                    version,
                    offset: db.state.received,
                })?)
            }
            Request::Remove { offset, groups } => {
                ensure!(
                    offset == db.state.received && !groups.is_empty(),
                    "Invalid cleanup cursor"
                );
                let folder = recordings::cache_folder(lib, peer)?;
                for group in &groups {
                    ensure!(!group.is_empty(), "Missing cleanup entries");
                    for (name, hash) in group {
                        ensure!(
                            recordings::allowed(lib, name) && blake3::Hash::from_hex(hash).is_ok(),
                            "Invalid cleanup entry"
                        );
                    }
                    // A star made after the owner committed still protects the viewer's copy.
                    if group.keys().any(|name| db.state.stars.contains(name)) {
                        continue;
                    }
                    for (name, hash) in group {
                        let path = folder.join(name);
                        if path.try_exists()? && digest(&path)? == *hash {
                            fs::remove_file(path)?;
                        }
                    }
                }
                db.state.received += groups.len();
                db.save()?;
                Ok(serde_json::to_vec(&db.state.received)?)
            }
        }
    }

    fn cleanup(&self, lib: &Library, pending: u64) -> Result<()> {
        let mut db = self.open(lib, None)?;
        if db.state.pending != Some(pending) {
            return Ok(());
        }
        let limit = (self.limit)()?;
        if limit != 0 {
            ensure!(!lib.originals.is_symlink(), "Linked originals");
            db.finish(lib)?;
            let groups = (self.groups)(lib)?;
            let mut kept = 0;
            for group in groups.into_iter().rev() {
                if group.is_empty() || group.iter().any(|n| db.state.stars.contains(n)) {
                    continue;
                }
                kept += 1;
                if kept <= limit {
                    continue;
                }
                let mut receipt = Removal::new();
                for name in group {
                    ensure!(recordings::allowed(lib, &name), "Invalid original");
                    receipt.insert(name.clone(), digest(&lib.originals.join(name))?);
                }
                ensure!(
                    serde_json::to_vec(&receipt)?.len() < crate::MAX_BYTES - 128,
                    "Run too large for shared cleanup"
                );
                db.state.retiring = Some(receipt);
                db.save()?;
                db.finish(lib)?;
            }
        }
        db.state.retiring = None;
        db.state.pending = None;
        db.save()
    }
}

async fn send(net: &Transport, peer: &str, request: &Request) -> Result<Vec<u8>> {
    let mut bytes = PREFIX.to_vec();
    serde_json::to_writer(&mut bytes, request)?;
    net.request(peer, bytes).await
}

impl Replica {
    pub fn with_retention(mut self, retention: Retention) -> Self {
        self.retention = Some(retention);
        self
    }

    fn roster(&self) -> Result<BTreeSet<String>> {
        let mut peers = match &self.devices {
            Some(store) => store.retention_members()?,
            None => self.confirmed_pairs(),
        };
        peers.extend(self.paired());
        Ok(peers)
    }

    /// Queue a fresh pass. Never use cached acknowledgements to delete an original.
    pub fn request_cleanup(&self) -> Result<()> {
        let policy = self.retention.context("Retention disabled")?;
        let pending = nonce()?;
        {
            let mut db = policy.open(&self.library, None)?;
            db.state.pending = Some(pending);
            db.save()?;
        }
        let _registry = self.devices.as_ref().map(DeviceStore::lock).transpose()?;
        if self.roster()?.is_empty() {
            policy.cleanup(&self.library, pending)?;
        }
        Ok(())
    }

    fn authorized(&self, peer: &str) -> Result<()> {
        ensure!(
            self.confirmed_pairs().contains(peer) && self.trusted_devices()?.contains(peer),
            "Unconfirmed device"
        );
        Ok(())
    }

    pub(super) fn retention_reply(&self, peer: &str, bytes: &[u8]) -> Result<Vec<u8>> {
        let policy = self.retention.context("Retention disabled")?;
        self.authorized(peer)?;
        policy.answer(&self.library, peer, serde_json::from_slice(bytes)?)
    }

    async fn exchange(
        &self,
        net: &Transport,
        peer: &str,
        policy: Retention,
        stars: Stars,
    ) -> Result<Stars> {
        self.authorized(peer)?;
        let mut after = None;
        let mut outgoing = loop {
            let (page, more) = stars.page(after.as_ref())?;
            if !more {
                break page;
            }
            after = page.0.keys().next_back().cloned();
            ensure!(
                send(net, peer, &Request::Push(page)).await? == [1],
                "Interrupted star upload"
            );
        };
        let mut votes = Stars::default();
        let mut version = None;
        let offset = loop {
            let reply = send(
                net,
                peer,
                &Request::Exchange {
                    stars: std::mem::take(&mut outgoing),
                    after: votes.0.keys().next_back().cloned(),
                },
            )
            .await?;
            let page: Page = serde_json::from_slice(&reply)?;
            ensure!(
                version.get_or_insert(page.version.clone()) == &page.version,
                "Stars changed during sync"
            );
            let previous = votes.0.len();
            votes.merge(&self.library, page.stars)?;
            if !page.more {
                ensure!(
                    blake3::hash(&serde_json::to_vec(&votes)?).to_hex().as_str() == page.version,
                    "Incomplete favorite list"
                );
                break page.offset;
            }
            ensure!(
                votes.0.len() > previous && votes.0.len() <= 65536,
                "Invalid favorite cursor"
            );
        };
        self.authorized(peer)?;
        let state = policy.open(&self.library, None)?.state;
        ensure!(offset <= state.removed.len(), "Unknown cleanup generation");
        if let Some(pending) = state.removed.get(offset..)
            && !pending.is_empty()
        {
            let mut groups = vec![];
            let mut bytes = 0;
            for group in pending {
                bytes += serde_json::to_vec(group)?.len() + 1;
                if bytes > crate::MAX_BYTES - 128 {
                    break;
                }
                groups.push(group.clone());
            }
            ensure!(!groups.is_empty(), "Oversized cleanup group");
            let end = offset + groups.len();
            let reply = send(net, peer, &Request::Remove { offset, groups }).await?;
            ensure!(
                serde_json::from_slice::<usize>(&reply)? == end,
                "Cleanup interrupted"
            );
        }
        Ok(votes)
    }

    pub(super) async fn retention_round(&self, net: &Transport) -> Result<()> {
        let Some(policy) = self.retention else {
            return Ok(());
        };
        let peers = self.roster()?;
        let state = policy.open(&self.library, None)?.state;
        let mut jobs = tokio::task::JoinSet::new();
        for peer in &peers {
            let (r, net, peer, stars) =
                (self.clone(), net.clone(), peer.clone(), state.stars.clone());
            jobs.spawn(async move {
                tokio::time::timeout(
                    Duration::from_secs(8),
                    r.exchange(&net, &peer, policy, stars),
                )
                .await?
            });
        }
        let mut complete = true;
        while let Some(answer) = jobs.join_next().await {
            if let Ok(Ok(remote)) = answer {
                let mut db = policy.open(&self.library, None)?;
                let before = db.state.stars.clone();
                db.state.stars.merge(&self.library, remote)?;
                if before != db.state.stars {
                    db.save()?;
                }
            } else {
                complete = false;
            }
        }
        if complete && let Some(pending) = state.pending {
            let replica = self.clone();
            tokio::task::spawn_blocking(move || -> Result<()> {
                let _registry = replica
                    .devices
                    .as_ref()
                    .map(DeviceStore::lock)
                    .transpose()?;
                if replica.roster()? == peers && peers.is_subset(&replica.confirmed_pairs()) {
                    policy.cleanup(&replica.library, pending)?;
                }
                Ok(())
            })
            .await??;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{loopback, replica::Access};
    use iroh::{SecretKey, address_lookup::memory::MemoryLookup};

    fn test_replica(root: &Path) -> Result<Replica> {
        let originals = root.join("originals");
        fs::create_dir_all(&originals)?;
        Ok(Replica::new(
            root.join("replica"),
            Library {
                originals,
                cache: root.join("cache"),
                protocol: b"retention-test",
                accept: |n| n.ends_with(".run"),
                validate: |_| Ok(()),
                live: None,
            },
        )
        .with_retention(Retention {
            legacy_stars: |_, owner| {
                Ok(if owner.is_none() {
                    (0..19).map(|i| format!("{i:02}.run")).collect()
                } else {
                    BTreeSet::new()
                })
            },
            groups: |lib| {
                let mut runs = vec![];
                for f in fs::read_dir(&lib.originals)? {
                    let name = f?.file_name().to_str().unwrap().to_string();
                    if name.ends_with(".run") {
                        runs.push(vec![name]);
                    }
                }
                runs.sort();
                Ok(runs)
            },
            limit: || Ok(10),
        }))
    }
    fn pair(r: &Replica, id: &str) -> Result<()> {
        r.set(id, Access::Pair)?;
        fs::write(r.dir.join("pair").join(id), b"1")?;
        Ok(())
    }

    #[tokio::test]
    async fn offline_star_precedes_cleanup_and_only_explicit_owner_receipts_prune_caches()
    -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = test_replica(&tmp.path().join("a"))?;
        let b = test_replica(&tmp.path().join("b"))?;
        let policy = a.retention.unwrap();
        let routes = MemoryLookup::new();
        let (net, _) = loopback::open(SecretKey::generate(), routes.clone()).await?;
        let aid = net.local_id();
        let key = SecretKey::generate();
        let bid = key.public().to_string();
        pair(&a, &bid)?;
        pair(&b, &aid)?;
        let cache = recordings::cache_folder(&b.library, &aid)?;
        for i in 0..32 {
            let name = format!("{i:02}.run");
            fs::write(a.library.originals.join(&name), b"recording")?;
            fs::write(cache.join(name), b"recording")?;
        }
        fs::write(cache.join("absent.run"), b"manual")?;
        fs::write(cache.join("20.run"), b"different bytes")?;
        fs::write(b.library.originals.join("21.run"), b"recording")?;
        a.request_cleanup()?;
        a.retention_round(&net).await?;
        assert_eq!(fs::read_dir(&a.library.originals)?.count(), 32);
        policy.set_star(&b.library, Some(&aid), &["19.run".into()], true)?;
        let (receiver, mut messages) = loopback::open(key, routes).await?;
        let viewer = b.clone();
        let server = tokio::spawn(async move {
            while let Some(req) = messages.recv().await {
                let data = req.bytes.strip_prefix(PREFIX).unwrap();
                let _ = req
                    .reply
                    .send(viewer.retention_reply(&req.peer, data).unwrap());
            }
        });
        for _ in 0..3 {
            a.retention_round(&net).await?;
        }
        assert_eq!(policy.stars(&a.library, None)?.len(), 20);
        assert_eq!(policy.stars(&b.library, Some(&aid))?.len(), 20);
        assert_eq!(fs::read_dir(&a.library.originals)?.count(), 30);
        assert!(a.library.originals.join("19.run").exists());
        assert!(a.library.originals.join("22.run").exists());
        assert!(!cache.join("21.run").exists());
        assert!(b.library.originals.join("21.run").exists());
        assert!(cache.join("20.run").exists() && cache.join("absent.run").exists());
        let many: Vec<_> = (0..1200).map(|i| format!("later-{i}.run")).collect();
        policy.set_star(&a.library, None, &many, true)?;
        policy.set_star(&b.library, Some(&aid), &["19.run".into()], false)?;
        a.retention_round(&net).await?;
        assert!(!policy.stars(&a.library, None)?.contains("19.run"));
        assert_eq!(policy.stars(&b.library, Some(&aid))?.len(), 1219);
        server.abort();
        receiver.close().await;
        net.close().await;
        Ok(())
    }

    #[test]
    fn concurrent_star_survives_a_stale_unstar_and_replay() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let lib = test_replica(tmp.path())?.library;
        let mut a = Stars::default();
        let mut b = Stars::default();
        a.set("x.run".into(), 1, true)?;
        b.set("x.run".into(), 2, true)?;
        a.set("x.run".into(), 1, false)?;
        a.merge(&lib, b.clone())?;
        assert!(a.contains("x.run"));
        a.set("x.run".into(), 1, false)?;
        a.merge(&lib, b)?;
        assert!(!a.contains("x.run"));
        Ok(())
    }

    #[test]
    fn cleanup_requires_a_confirmed_pair_and_protects_the_whole_group() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let r = test_replica(tmp.path())?;
        let peer = SecretKey::generate().public().to_string();
        let folder = recordings::cache_folder(&r.library, &peer)?;
        let name = folder.join("a.run");
        fs::write(&name, b"recording")?;
        let request = |key: &str| {
            serde_json::to_vec(&Request::Remove {
                offset: 0,
                groups: vec![BTreeMap::from([
                    (key.to_owned(), digest(&name).unwrap()),
                    ("b.run".into(), digest(&name).unwrap()),
                ])],
            })
            .unwrap()
        };
        r.set(&peer, Access::Follow)?;
        assert!(r.retention_reply(&peer, &request("a.run")).is_err());
        pair(&r, &peer)?;
        assert!(r.retention_reply(&peer, &request("../a.run")).is_err());
        r.retention
            .unwrap()
            .set_star(&r.library, Some(&peer), &["b.run".into()], true)?;
        r.retention_reply(&peer, &request("a.run"))?;
        assert!(name.exists());
        Ok(())
    }
}
