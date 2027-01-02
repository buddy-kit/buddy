//! Native recording replication for plugins running outside the combined host.
//! Each directory is private to one game protocol. Legacy follows and shares remain directional.
#[path = "replica_catalog.rs"]
mod catalog;
#[path = "replica_objects.rs"]
mod objects;
pub use objects::Objects;
#[path = "devices.rs"]
mod devices;
#[path = "pairing.rs"]
mod pairing;
#[path = "personal.rs"]
mod personal;
#[path = "replica_profile.rs"]
mod profile_sync;
#[path = "retention.rs"]
mod retention;
pub use retention::Retention;
use crate::{
    Transport, assets, canonical_id,
    recordings::{self, Library},
};
use anyhow::{Result, ensure};
pub use catalog::Catalog;
pub use devices::DeviceStore;
pub use pairing::PairRequest;
#[path = "device_pairing.rs"]
mod device_pairing;
pub use device_pairing::DevicePairing;
pub(crate) use device_pairing::{PAIRING_ALPN, LEGACY_PAIRING_ALPN};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Copy)]
pub enum Access {
    Pair,
    Share,
    Follow,
    Forget,
}

#[derive(Clone)]
pub struct Replica {
    dir: PathBuf,
    devices: Option<DeviceStore>,
    personal: bool,
    library: Library,
    catalog: Option<Catalog>,
    objects: Option<Objects>,
    retention: Option<Retention>,
    assets: Option<assets::Factory>,
    service: Option<&'static PeerService>,
    local_name: Option<fn() -> String>,
    local_kind: Option<&'static str>,
}

const SERVICE: &[u8] = b"peer-settings-v1:";

/// Small, plugin-validated preferences requests on the existing authenticated session.
pub struct PeerService {
    pairing: std::sync::Mutex<pairing::Inbox>,
    active: std::sync::Mutex<Option<Transport>>,
    reply: fn(&str, &[u8]) -> Result<Vec<u8>>,
}

impl PeerService {
    pub const fn new(reply: fn(&str, &[u8]) -> Result<Vec<u8>>) -> Self {
        Self { pairing: std::sync::Mutex::new(pairing::Inbox::new()), active: std::sync::Mutex::new(None), reply }
    }

    pub async fn request(&self, replica: &Replica, id: &str, body: &[u8]) -> Result<Vec<u8>> {
        ensure!(replica.confirmed_pairs().contains(id), "Pairing incomplete");
        ensure!(body.len() <= 1024, "Invalid request");
        let net = self.active.lock().unwrap().clone().ok_or_else(|| anyhow::anyhow!("Sync unavailable"))?;
        ensure!(net.local_id() == replica.id()?, "Wrong device");
        let response = net.request(id, [SERVICE, body].concat()).await?;
        ensure!(response.len() <= 1024 && replica.confirmed_pairs().contains(id), "Invalid response");
        Ok(response)
    }
}

fn ids(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| canonical_id(e.file_name().to_str()?).ok())
        .collect()
}

// Hold the existing grant across the pull. A late reply cannot recreate a
// forgotten grant or confirm a subsequent pairing with the same device.
fn pending_grant(path: &Path) -> Option<fs::File> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() != 0 {
        return None;
    }
    fs::File::options().write(true).open(path).ok()
}

fn confirm_grant(grant: Option<fs::File>) {
    use std::io::Write;
    if let Some(mut file) = grant {
        let _ = file.write_all(b"1");
    }
}

impl Replica {
    pub(crate) async fn local_request(&self, id: &str, body: &[u8]) -> Result<Vec<u8>> {
        self.service.ok_or_else(|| anyhow::anyhow!("No service"))?
            .request(self, id, body).await
    }
    pub(crate) fn asset_grant(&self, id: &str) -> bool {
        canonical_id(id).is_ok_and(|id| {
            self.dir.join("pair").join(id).symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == 1)
        })
    }

    /// Peers that returned a validated catalog during this pairing.
    pub fn confirmed_pairs(&self) -> BTreeSet<String> {
        let dir = self.dir.join("pair");
        self.paired().into_iter()
            .filter(|id| dir.join(id).symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == 1))
            .collect()
    }

    pub fn new(dir: PathBuf, library: Library) -> Self {
        Self {
            dir,
            devices: None,
            personal: false,
            library,
            catalog: None,
            objects: None,
            retention: None,
            assets: None,
            service: None,
            local_name: None,
            local_kind: None,
        }
    }
    /// Personal groups allow every confirmed device. Legacy replicas require an explicit grant.
    pub fn settings_editors(&self) -> BTreeSet<String> {
        if self.personal {
            return self
                .confirmed_pairs()
                .intersection(&self.trusted_devices().unwrap_or_default())
                .cloned()
                .collect();
        }
        self.confirmed_pairs()
            .into_iter()
            .filter(|id| fs::read(self.dir.join("pair").join(id)).is_ok_and(|v| v == b"W"))
            .collect()
    }

    pub fn allow_settings(&self, id: &str, allow: bool) -> Result<()> {
        use std::io::Write;
        ensure!(self.confirmed_pairs().contains(id), "Pairing incomplete");
        let mut grant = fs::File::options().write(true).open(self.dir.join("pair").join(id))?;
        grant.write_all(if allow { b"W" } else { b"1" })?;
        Ok(())
    }

    /// Exchange display names only over private, mutually authorized connections.
    pub fn with_device_name(mut self, name: fn() -> String) -> Self {
        self.local_name = Some(name);
        self
    }

    pub fn device_name(&self, id: &str) -> Option<String> {
        let id = canonical_id(id).ok()?;
        let path = self.network_dir().join("names").join(id);
        crate::device_identity::normalize(&fs::read_to_string(path).ok()?).ok()
    }

    fn remember(&self, peer: &str, name: &str) -> Result<()> {
        use std::io::Write;
        ensure!(self.paired().contains(peer), "Unknown device");
        if self.device_name(peer).as_deref() != Some(name) {
            let dir = self.network_dir().join("names");
            fs::create_dir_all(&dir)?;
            let mut file = tempfile::NamedTempFile::new_in(&dir)?;
            file.write_all(name.as_bytes())?;
            file.persist(dir.join(peer))?;
        }
        Ok(())
    }

    pub fn with_service(mut self, service: &'static PeerService) -> Self {
        self.service = Some(service);
        self
    }
    /// Enable missing-only asset sync after reciprocal catalog confirmation.
    pub fn with_assets(
        mut self, discover: impl Fn() -> Result<assets::Assets> + Send + Sync + 'static,
    ) -> Self {
        self.assets = Some(std::sync::Arc::new(discover));
        self
    }

    pub fn with_catalog(mut self, catalog: Catalog) -> Self {
        self.catalog = Some(catalog);
        self
    }
    pub fn paired(&self) -> BTreeSet<String> {
        ids(&self.dir.join("pair"))
    }
    pub fn id(&self) -> Result<String> {
        fs::create_dir_all(self.network_dir())?;
        Ok(crate::identity(self.network_dir())?.public().to_string())
    }
    /// Publish only on user request. This does not grant recording access.
    pub async fn publish_invite(&self) -> Result<crate::invites::Published> {
        fs::create_dir_all(self.network_dir())?;
        let identity = crate::identity(self.network_dir())?;
        crate::invites::publish(crate::invites::Scope::Device, &identity).await
    }
    pub fn configured(&self) -> bool {
        !self.followed().is_empty() || !self.readers().is_empty() || self.profile_configured()
    }
    pub fn readers(&self) -> BTreeSet<String> {
        ids(&self.dir.join("share"))
            .union(&self.paired())
            .cloned()
            .collect()
    }
    pub fn followed(&self) -> BTreeSet<String> {
        ids(&self.dir.join("follow"))
            .union(&self.paired())
            .cloned()
            .collect()
    }
    pub fn set(&self, raw: &str, action: Access) -> Result<()> {
        let id = canonical_id(raw)?;
        ensure!(id != self.id()?, "Cannot pair this device with itself");
        let _lock = self.devices.as_ref().map(DeviceStore::lock).transpose()?;
        self.set_scoped(&id, action)
    }

    fn set_scoped(&self, id: &str, action: Access) -> Result<()> {
        if matches!(action, Access::Forget) {
            for mode in ["pair", "share", "follow", "names"] {
                match fs::remove_file(self.dir.join(mode).join(id)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
        } else {
            let folder = self.dir.join(if matches!(action, Access::Pair) {
                "pair"
            } else if matches!(action, Access::Share) {
                "share"
            } else {
                "follow"
            });
            fs::create_dir_all(&folder)?;
            fs::File::options()
                .create(true)
                .write(true)
                .truncate(false)
                .open(folder.join(id))?;
        }
        Ok(())
    }

    fn lock(&self) -> Result<fs::File> {
        fs::create_dir_all(self.network_dir())?;
        Ok(fs::File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.network_dir().join("worker.lock"))?)
    }

    /// Download once without accepting inbound requests.
    pub async fn sync(&self) -> Result<(usize, usize)> {
        let peers = self.followed();
        ensure!(!peers.is_empty(), "No followed devices");
        let lock = self.lock()?;
        lock.try_lock()?;
        let (net, rx) =
            Transport::open_protocol(self.network_dir(), self.library.protocol, "buddy-runs").await?;
        drop(rx);
        let mut jobs = tokio::task::JoinSet::new();
        for peer in peers {
            let net = net.clone();
            let lib = self.library.clone();
            let catalog = self.catalog.filter(|_| self.paired().contains(&peer));
            let grant = self.dir.join("pair").join(&peer);
            jobs.spawn(async move {
                let live = recordings::pull_live(&net, &peer, &lib).await;
                let archives = recordings::pull(&net, &peer, &lib).await;
                let details = if let Some(c)=catalog {
                    let pending = pending_grant(&grant);
                    let result = catalog::pull(&net,&peer,&lib,c).await;
                    if result.is_ok() { confirm_grant(pending); }
                    result
                } else {Ok(())};
                (peer,live,archives,details)
            });
        }
        let mut live = 0;
        let mut archives = 0;
        let mut failures = Vec::new();
        while let Some(job) = jobs.join_next().await {
            let (peer, rows, history, details) = job?;
            if let Err(e)=details {failures.push(format!("{} catalog ({e})",&peer[..8]));}
            for (kind, result, total) in [
                ("live", rows, &mut live),
                ("history", history, &mut archives),
            ] {
                match result {
                    Ok(n) => *total += n,
                    Err(e) => failures.push(format!("{} {kind} ({e})", &peer[..8])),
                }
            }
        }
        if let Some(load) = self.assets.clone()
            && !self.confirmed_pairs().is_empty()
            && let Ok(Ok(assets)) = tokio::task::spawn_blocking(move || load()).await
        {
            let _ = std::sync::Arc::new(assets).sync(self, &net).await;
        }
        self.retention_round(&net).await?;
        net.close().await;
        ensure!(
            failures.is_empty(),
            "Synced {live} live updates and {archives} archives. Failed requests: {}",
            failures.join(", ")
        );
        Ok((live, archives))
    }

    /// One worker per identity. A second process can take over when the first exits.
    pub async fn serve(&self) -> Result<()> {
        let lock = self.lock()?;
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) => {
                    tokio::time::sleep(Duration::from_secs(2)).await
                }
                Err(e) => return Err(e.into()),
            }
        }
        if !self.configured() && !self.pairing_active() {
            return Ok(());
        }
        let (net, mut incoming) =
            Transport::open_protocol(self.network_dir(), self.library.protocol, "buddy-runs").await?;
        if let Some(service) = self.service {
            *service.active.lock().unwrap() = Some(net.clone());
        }
        let mut jobs = HashMap::<String, tokio::task::JoinHandle<()>>::new();
        let mut object_snapshot = None;
        let mut object_jobs = tokio::task::JoinSet::new();
        let mut revisions = HashMap::new();
        let mut artwork = assets::Worker::default();
        let mut refresh_at = tokio::time::Instant::now();
        let (send, mut updates) = tokio::sync::mpsc::channel(1);
        let mut snapshot: Option<catalog::Snapshot> = None;
        let mut generating = false;
        let mut names = HashMap::<String, tokio::task::JoinHandle<()>>::new();
        let mut pulls = HashMap::<String, tokio::task::JoinHandle<()>>::new();
        let mut cleanup = tokio::task::JoinSet::new();
        let mut next_cleanup = tokio::time::Instant::now();
        let mut profile_job:Option<tokio::task::JoinHandle<()>>=None;
        let mut tick = tokio::time::interval(Duration::from_secs(3));
        loop {
            tokio::select! {
                Some(result) = updates.recv() => {
                    generating = false;
                    match result {
                        Ok(value) => snapshot = Some(value),
                        Err(e) => eprintln!("Catalog: {e}"),
                    }
                }
                msg = incoming.recv() => {
                    let Some(msg) = msg else { break };
                    if let Some(body) = msg.bytes.strip_prefix(objects::PREFIX) {
                        let bytes = self.objects.as_ref().zip(object_snapshot.as_ref())
                            .filter(|_| self.object_allowed(&msg.peer))
                            .and_then(|(c,s)| c.page(body,s)).unwrap_or_default();
                        let _ = msg.reply.send(bytes);
                        continue;
                    }
                    if let Some(body) = msg.bytes.strip_prefix(retention::PREFIX) {
                        if let Ok(reply) = self.retention_reply(&msg.peer, body) {
                            let _ = msg.reply.send(reply);
                        }
                        continue;
                    }
                    if msg.bytes.starts_with(assets::PREFIX) || msg.bytes == assets::PROBE {
                        artwork.respond(self, msg);
                        continue;
                    }
                    if let Some(body)=msg.bytes.strip_prefix(personal::AVATAR_PREFIX) {
                        if let Ok(reply)=self.personal_avatar_response(&msg.peer,body){let _=msg.reply.send(reply);}
                        continue;
                    }
                    if let Some(body)=msg.bytes.strip_prefix(personal::PREFIX) {
                        if let Ok(reply)=self.personal_response(&msg.peer,body){let _=msg.reply.send(reply);}
                        continue;
                    }
                    if let Some(body)=msg.bytes.strip_prefix(crate::profile::PREFIX) {
                        if self.personal { continue; }
                        let reply=self.profile_response(&msg.peer,body);
                        let _=msg.reply.send(reply);
                        continue;
                    }
                    if let Some(body) = msg.bytes.strip_prefix(pairing::PREFIX) {
                        if let Some(service) = self.service {
                            let reply = service.pairing.lock().unwrap().receive(self, &msg.peer, body);
                            let _ = msg.reply.send(reply.to_vec());
                        }
                        continue;
                    }
                    if let Some(name) = crate::device_identity::decode(&msg.bytes) {
                        if let (Ok(name), Some(local)) = (name, self.local_name)
                            && self.paired().contains(&msg.peer)
                            && let Ok(bytes) = crate::device_identity::encode(&local())
                        {
                            let _ = self.remember(&msg.peer, &name);
                            let _ = msg.reply.send(bytes);
                        }
                        continue;
                    }
                    if let Some(body) = msg.bytes.strip_prefix(SERVICE) {
                        if let Some(service) = self.service
                            && body.len() <= 1024
                            && self.confirmed_pairs().contains(&msg.peer)
                            && let Ok(bytes) = (service.reply)(&msg.peer, body)
                            && bytes.len() <= 1024
                        {
                            let _ = msg.reply.send(bytes);
                        }
                        continue;
                    }
                    if let Some(bytes) = snapshot.as_ref().and_then(|s| s.reply(&msg.bytes)) {
                        if self.paired().contains(&msg.peer) { let _ = msg.reply.send(bytes); }
                        continue;
                    }
                    if let Ok(bytes) = recordings::reply_authorized(
                        &self.library, &msg.peer, &self.readers(), &msg.bytes
                    ) {
                        let _ = msg.reply.send(bytes);
                    }
                }
                _ = tick.tick() => {
                    if self.retention.is_some() && tokio::time::Instant::now() >= next_cleanup {
                        while let Some(result) = cleanup.try_join_next() {
                            if let Ok(Err(e)) = result { eprintln!("Run sync: {e}"); }
                        }
                        if cleanup.is_empty() {
                            let (r, net) = (self.clone(), net.clone());
                            cleanup.spawn(async move { r.retention_round(&net).await });
                            next_cleanup = tokio::time::Instant::now() + Duration::from_secs(12);
                        }
                    }
                    if profile_job.as_ref().is_none_or(|t|t.is_finished()) {
                        let replica=self.clone();let net=net.clone();
                        profile_job=Some(tokio::spawn(async move{if replica.personal { let _=replica.personal_tick(&net).await; } else {let _=replica.profile_tick(&net).await;}}));
                    }
                    if let Some(objects) = &self.objects {
                        while let Some(done) = object_jobs.try_join_next() {
                            if let Ok((id,Ok(hash))) = done { revisions.insert(id,hash); }
                        }
                        let peers = self.settings_editors();
                        revisions.retain(|id,_| peers.contains(id));
                        if self.personal && !peers.is_empty() && object_jobs.is_empty() {
                            object_snapshot = objects.refresh().ok();
                            for peer in peers {
                                let (r,net,c)=(self.clone(),net.clone(),objects.clone());
                                let known = revisions.get(&peer).copied();
                                object_jobs.spawn(async move {
                                    let result=c.pull(r,net,peer.clone(),known).await;
                                    (peer,result)
                                });
                            }
                        }
                    }
                    if let Some(load) = &self.assets {
                        artwork.tick(self, &net, load);
                    }
                    if let Some(c) = self.catalog {
                        let paired = self.paired();
                        if !generating && !paired.is_empty() && tokio::time::Instant::now() >= refresh_at {
                            generating = true;
                            refresh_at = tokio::time::Instant::now() + Duration::from_secs(30);
                            let root = self.library.originals.clone();
                            let send = send.clone();
                            tokio::task::spawn_blocking(move || {
                                let result = (c.export)(&root).and_then(catalog::Snapshot::new);
                                let _ = send.blocking_send(result);
                            });
                        }
                        pulls.retain(|id, task| {
                            if !paired.contains(id) { task.abort(); return false }
                            !task.is_finished()
                        });
                        names.retain(|id, task| {
                            if !paired.contains(id) { task.abort(); return false }
                            !task.is_finished()
                        });
                        for id in paired {
                            if let Some(local) = self.local_name {
                                names.entry(id.clone()).or_insert_with(|| {
                                    let (replica, net, id) = (self.clone(), net.clone(), id.clone());
                                    tokio::spawn(async move {
                                        loop {
                                            let result = crate::device_identity::exchange(&net, &id, &local()).await;
                                            let delay = if let Ok(name) = result {
                                                let _ = replica.remember(&id, &name);
                                                30
                                            } else { 5 };
                                            tokio::time::sleep(Duration::from_secs(delay)).await
                                        }
                                    })
                                });
                            }
                            pulls.entry(id.clone()).or_insert_with(|| {
                                let (net, lib) = (net.clone(), self.library.clone());
                                let grant = self.dir.join("pair").join(&id);
                                tokio::spawn(async move {
                                    loop {
                                        let pending = pending_grant(&grant);
                                        let result = catalog::pull(&net, &id, &lib, c).await;
                                        let delay = if result.is_ok() { confirm_grant(pending); 30 } else { 5 };
                                        tokio::time::sleep(Duration::from_secs(delay)).await
                                    }
                                })
                            });
                        }
                    }
                    let peers = self.followed();
                    jobs.retain(|id, task| {
                        if !peers.contains(id) { task.abort(); return false }
                        !task.is_finished()
                    });
                    if peers.is_empty() && self.readers().is_empty() && !self.pairing_active() && !self.profile_configured() { break }
                    for peer in peers {
                        jobs.entry(peer.clone()).or_insert_with(|| {
                            tokio::spawn(follow(net.clone(), peer, self.library.clone()))
                        });
                    }
                }
            }
        }
        if let Some(job)=profile_job{job.abort();}
        if let Some(service) = self.service {
            *service.active.lock().unwrap() = None;
        }
        for task in jobs.into_values().chain(pulls.into_values()).chain(names.into_values()) {
            task.abort()
        }
        net.close().await;
        Ok(())
    }
}

async fn follow(net: Transport, peer: String, lib: Library) {
    // Serialize cache changes and skip missed ticks after disconnects.
    let mut history = tokio::time::interval(Duration::from_secs(30));
    let mut live = tokio::time::interval(Duration::from_secs(3));
    history.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    live.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = live.tick() => { let _ = recordings::pull_live(&net,&peer,&lib).await; }
            _ = history.tick() => { let _ = recordings::pull(&net,&peer,&lib).await; }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trust_is_directional_persistent_and_revocable() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let r = Replica::new(
            root.join("device"),
            Library {
                protocol: b"test",
                originals: root.join("runs"),
                cache: root.join("cache"),
                accept: |_| false,
                validate: |_| Ok(()),
                live: None,
            },
        );
        assert!(!r.configured());
        assert!(!root.join("device").exists());
        assert!(r.set("../folder", Access::Share).is_err());
        assert!(r.set(&r.id()?, Access::Follow).is_err());
        let peer = iroh::SecretKey::generate().public().to_string();
        r.set(&peer, Access::Follow)?;
        assert!(r.followed().contains(&peer));
        assert!(r.readers().is_empty());
        r.set(&peer, Access::Share)?;
        assert!(r.readers().contains(&peer));
        assert!(r.paired().is_empty());
        r.set(&peer, Access::Forget)?;
        r.set(&peer, Access::Pair)?;
        assert!(
            r.readers().contains(&peer)
                && r.followed().contains(&peer)
                && r.paired().contains(&peer)
        );
        let grant = r.dir.join("pair").join(&peer);
        assert!(r.confirmed_pairs().is_empty());
        assert!(r.allow_settings(&peer, true).is_err());
        confirm_grant(pending_grant(&grant));
        assert!(r.confirmed_pairs().contains(&peer));
        assert!(r.settings_editors().is_empty());
        r.allow_settings(&peer, true)?;
        assert!(r.settings_editors().contains(&peer));
        r.allow_settings(&peer, false)?;
        assert!(r.settings_editors().is_empty());
        r.allow_settings(&peer, true)?;
        r.set(&peer, Access::Forget)?;
        assert!(!r.configured());
        r.set(&peer, Access::Pair)?;
        assert!(r.confirmed_pairs().is_empty());
        assert!(r.settings_editors().is_empty());
        let late = pending_grant(&grant);
        r.set(&peer, Access::Forget)?;
        confirm_grant(late);
        assert!(!r.configured());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn settings_require_verified_exchange_and_stop_after_forget() -> Result<()> {
        static A: PeerService = PeerService::new(|_, data| Ok(data.to_vec()));
        static B: PeerService = PeerService::new(|_, data| Ok(data.to_vec()));
        let tmp = tempfile::tempdir()?;
        let make = |name: &str, service| {
            let root = tmp.path().join(name);
            Replica::new(root.join("device"), Library {
                protocol: b"test-settings/1",
                originals: root.join("runs"),
                cache: root.join("cache"),
                accept: |_| false,
                validate: |_| Ok(()),
                live: None,
            }).with_catalog(Catalog {
                export: |_| Ok(vec![1]),
                validate: |_| Ok(()),
            }).with_service(service).with_device_name(|| "Living room".into())
        };
        let a = make("a", &A);
        let b = make("b", &B);
        let (aid, bid) = (a.id()?, b.id()?);
        a.set(&bid, Access::Pair)?;
        assert!(A.request(&a, &bid, b"read").await.is_err());
        b.set(&aid, Access::Pair)?;
        for replica in [a.clone(), b.clone()] {
            tokio::spawn(async move { replica.serve().await });
        }
        tokio::time::timeout(Duration::from_secs(30), async {
            while a.confirmed_pairs().is_empty() || b.confirmed_pairs().is_empty()
                || a.device_name(&bid).is_none() || b.device_name(&aid).is_none() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await?;
        assert_eq!(A.request(&a, &bid, b"read").await?, b"read");
        assert!(A.request(&a, &bid, &[0; 1025]).await.is_err());
        assert_eq!(b.device_name(&aid).as_deref(), Some("Living room"));
        b.set(&aid, Access::Forget)?;
        assert!(b.device_name(&aid).is_none());
        assert!(A.request(&a, &bid, b"read").await.is_err());
        Ok(())
    }
}
