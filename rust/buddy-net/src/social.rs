//! Host-global, explicitly approved friendships. Friend trust is independent
//! from device pairing, recording grants and every game's private protocol.
use crate::{
    Transport, canonical_id, chat, device_identity,
    invites::{self, Published, Scope},
    profile,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::mpsc,
    task::JoinSet,
    time::{Instant, timeout},
};

mod avatar;
pub(crate) use avatar::SharedAvatar;
pub use avatar::{AVATAR_SIDE, Avatar, AvatarVersion};
mod directory;
mod host_avatar;
pub(crate) use directory::Directory;
const PROTOCOL: &[u8] = b"buddy/social/2";
const MAX_GAMES: usize = 32;
const RECEIPT_TTL: u64 = 600;
// Presence is recent authenticated reachability, never merely a saved contact.
const PRESENCE_TTL: u64 = 18;
const MAX_PRESENCE_PROBES: usize = 4;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Friend {
    pub name: String,
    #[serde(default)]
    pub game_peers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_version: Option<AvatarVersion>,
}

fn game_key(game: &str) -> bool {
    !game.is_empty()
        && game.len() <= 64
        && game
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}
impl Friend {
    fn validate(mut self) -> Result<Self> {
        self.name = device_identity::normalize(&self.name)?;
        ensure!(self.game_peers.len() <= MAX_GAMES, "Too many game peers");
        for (game, id) in &mut self.game_peers {
            ensure!(game_key(game), "Invalid game identifier");
            *id = canonical_id(id)?;
        }
        ensure!(
            self.avatar_digest
                .as_deref()
                .is_none_or(avatar::valid_digest),
            "Invalid portrait digest"
        );
        if let Some(version) = &self.avatar_version {
            version.validate()?;
            ensure!(
                self.avatar_digest.is_some(),
                "Avatar revision without portrait"
            );
        }
        Ok(self)
    }
    /// An absent avatar is an observation failure or an older peer, not a
    /// deletion. Versioned positive updates outrank older/legacy updates.
    fn preserve_newer_avatar(&mut self, old: &Friend) {
        let keep = self.avatar_digest.is_none()
            || old.avatar_version.as_ref().is_some_and(|version| {
                self.avatar_version
                    .as_ref()
                    .is_none_or(|incoming| incoming <= version)
            });
        if keep && old.avatar_digest.is_some() {
            self.avatar_digest = old.avatar_digest.clone();
            self.avatar_version = old.avatar_version.clone();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub name: String,
    // The code binds the approval to the actual invite, not a later one.
    code: String,
    proof: profile::Proof,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Receipt {
    code: String,
    expires: u64,
}
#[derive(Default, Serialize, Deserialize)]
struct Roster {
    #[serde(default)]
    changes: BTreeMap<String, (u64, bool)>,
    #[serde(default)]
    link_versions: BTreeMap<String, u64>,
    #[serde(default)]
    links: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    active: BTreeMap<String, String>,
    #[serde(default)]
    friends: BTreeMap<String, Friend>,
    #[serde(default)]
    receipts: BTreeMap<String, Receipt>,
    #[serde(default)]
    routes: BTreeMap<String, profile::Proof>,
}
#[derive(Clone)]
pub struct Store(PathBuf);
fn read<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}
fn put<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let root = path.parent().context("Missing parent")?;
    fs::create_dir_all(root)?;
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(&mut file, value)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
impl Store {
    pub fn at(root: PathBuf) -> Self {
        Self(root)
    }
    /// Matches Buddy's platform profile, including portable/demo profiles.
    pub fn current() -> Result<Self> {
        let root = match std::env::var_os("BUDDY_DATA_DIR") {
            Some(p) => PathBuf::from(p),
            None => directories::ProjectDirs::from("io", "Buddy", "Buddy")
                .context("No Buddy data directory")?
                .data_local_dir()
                .join("platform-v1"),
        };
        Ok(Self::at(root.join("social")))
    }
    fn lock(&self) -> Result<fs::File> {
        fs::create_dir_all(&self.0)?;
        let lock = fs::File::options()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(self.0.join("registry.lock"))?;
        lock.lock()?;
        Ok(lock)
    }
    fn owner_lock(&self) -> Result<fs::File> {
        fs::create_dir_all(&self.0)?;
        let lock = fs::File::options()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(self.0.join("worker.lock"))?;
        lock.try_lock()
            .context("Social networking already running")?;
        Ok(lock)
    }
    pub fn id(&self) -> Result<String> {
        self.identity().id()
    }
    pub fn authoritative(&self) -> Result<bool> {
        self.identity().authoritative()
    }
    pub fn eligible(&self) -> Result<bool> {
        self.identity().eligible()
    }
    pub fn route_id(&self) -> Result<String> {
        let _lock = self.lock()?;
        Ok(crate::identity(&self.0)?.public().to_string())
    }
    #[cfg(test)]
    pub(crate) fn test_confirm_friend(&self, friend: &Store) -> Result<()> {
        self.add(&friend.id()?, friend.profile()?, None, friend.proof()?)
    }
    fn chat(&self) -> chat::Store {
        chat::Store::at(self.0.join("chat"))
    }
    fn identity(&self) -> profile::Store {
        profile::Store::at(self.0.clone())
    }
    fn proof(&self) -> Result<profile::Proof> {
        self.identity().proof(&self.route_id()?)
    }
    fn route(&self, id: &str) -> Result<String> {
        let r = self.roster()?;
        if let Some(route) = r.active.get(id)
            && r.links
                .get(id)
                .is_some_and(|v| v.values().any(|a| a == route))
        {
            return Ok(route.clone());
        }
        Ok(r.routes
            .get(id)
            .map(|p| p.route.clone())
            .unwrap_or_else(|| id.into()))
    }
    pub(crate) fn from_devices(dir: &Path) -> Option<Self> {
        if dir.file_name()?.to_str()? != "devices" {
            return None;
        }
        Some(Self::at(dir.parent()?.join("social")))
    }
    pub(crate) fn bind_device(&self, id: &str) -> Result<()> {
        self.identity().bind(id, &self.route_id()?)
    }
    pub(crate) fn can_join_private(&self) -> Result<bool> {
        Ok(self.identity().fresh()? && self.roster()?.friends.is_empty())
    }
    /// Obtain an archive-bound profile authorization without publishing any private membership.
    pub async fn authorize_report(
        &self,
        request: crate::ReportRequest,
    ) -> Result<crate::ReportClaim> {
        request.validate()?;
        if self.authoritative()? {
            self.sign_report(None, request)
        } else {
            let client = local_profile_client(self).await?;
            let claim = client.authorize_report(request.clone()).await?;
            claim.verify(&request)?;
            ensure!(claim.id() == self.id()?, "Report claim has wrong profile");
            Ok(claim)
        }
    }
    pub(crate) fn sign_report(
        &self,
        requester: Option<&str>,
        request: crate::ReportRequest,
    ) -> Result<crate::ReportClaim> {
        let _lock = self.lock()?;
        self.identity()
            .report_claim(requester, request, self.name())
    }
    pub(crate) fn private_member(&self) -> Result<profile::Member> {
        self.identity().member(&self.route_id()?)
    }
    pub(crate) fn private_members(&self) -> Result<Vec<String>> {
        self.identity().members()
    }
    fn private_history(&self, roster: &Roster) -> Result<serde_json::Value> {
        let ids = roster
            .friends
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        let roster_bytes = serde_json::to_vec(roster)?.len();
        let budget = (crate::MAX_BYTES.saturating_sub(roster_bytes + 14000)).min(12 * 1024);
        self.chat().export_history(&ids, budget)
    }
    pub(crate) fn private_bundle(&self) -> Result<profile::Bundle> {
        let _lock = self.lock()?;
        let roster = self.roster()?;
        let history = self.private_history(&roster).ok();
        let mut bundle = self
            .identity()
            .bundle(serde_json::to_value(roster)?, self.name())?;
        bundle.chat_history = history;
        bundle.presence = self.presence_map()?;
        bundle.avatar_sync = true;
        bundle.avatar_version = self
            .shared_avatar_unlocked()
            .ok()
            .flatten()
            .map(|value| value.version);
        Ok(bundle)
    }
    pub(crate) fn private_head(&self) -> Result<Option<String>> {
        self.identity().head()
    }
    pub(crate) fn has_private_member(&self, id: &str) -> Result<bool> {
        self.identity().has_member(id)
    }
    pub(crate) fn private_call(&self, peer: &str, call: profile::Call) -> Result<profile::Bundle> {
        let _lock = self.lock()?;
        let roster = self.roster()?;
        // Refuse a handoff that cannot carry the complete bounded chat
        // metadata before committing the departing authority's signature.
        let history = if matches!(&call, profile::Call::Remove(_)) {
            Some(self.private_history(&roster)?)
        } else {
            self.private_history(&roster).ok()
        };
        let mut bundle =
            self.identity()
                .handle(peer, call, serde_json::to_value(roster)?, self.name())?;
        bundle.chat_history = history;
        bundle.presence = self.presence_map()?;
        bundle.avatar_sync = true;
        bundle.avatar_version = self
            .shared_avatar_unlocked()
            .ok()
            .flatten()
            .map(|value| value.version);
        Ok(bundle)
    }
    pub(crate) fn private_accept(
        &self,
        source: &str,
        local: &str,
        bundle: &profile::Bundle,
        join: bool,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let mut roster: Roster = serde_json::from_value(bundle.roster.clone())?;
        let name = device_identity::normalize(&bundle.name)?;
        for (id, friend) in &roster.friends {
            ensure!(canonical_id(id)? == *id, "Invalid friend ID");
            friend.clone().validate()?;
        }
        self.identity().accept(
            source,
            local,
            bundle,
            join,
            self.roster()?.friends.is_empty(),
        )?;
        let old_roster = self.roster()?;
        for (id, friend) in &mut roster.friends {
            if let Some(old) = old_roster.friends.get(id) {
                friend.preserve_newer_avatar(old);
            }
        }
        put(&self.0.join("friends-v1.json"), &roster)?;
        put(&self.0.join("name.json"), &name)?;
        let mut presence = bundle.presence.clone();
        let now = invites::now();
        presence.retain(|id, expires| {
            roster.friends.contains_key(id)
                && roster
                    .routes
                    .get(id)
                    .is_some_and(|proof| !proof.invisible())
                && *expires > now
                && *expires <= now + PRESENCE_TTL + 2
        });
        put(&self.0.join("presence-v1.json"), &presence)?;
        if let Some(history) = &bundle.chat_history {
            self.chat()
                .import_history(history.clone(), &roster.friends.keys().cloned().collect())?;
        }
        Ok(())
    }
    pub(crate) fn queue_forwarded(
        &self,
        peer: &str,
        id: &str,
        payload: chat::Payload,
    ) -> Result<()> {
        let _lock = self.lock()?;
        ensure!(self.authoritative()?, "Controlling device unavailable");
        let confirmed = self.roster()?.friends.contains_key(peer);
        self.chat().queue_forwarded(peer, id, payload, confirmed)?;
        Ok(())
    }
    pub(crate) fn private_remove_local(&self, local: &str, target: &str) -> Result<()> {
        self.identity().remove_local_member(local, target)
    }

    fn roster(&self) -> Result<Roster> {
        read(&self.0.join("friends-v1.json"))
    }
    pub fn friends(&self) -> Result<BTreeMap<String, Friend>> {
        if !self.identity().eligible()? {
            return Ok(BTreeMap::new());
        }
        Ok(self.roster()?.friends)
    }
    fn presence_map(&self) -> Result<BTreeMap<String, u64>> {
        let mut p: BTreeMap<String, u64> = read(&self.0.join("presence-v1.json"))?;
        let roster = self.roster()?;
        let friends = self.friends()?;
        let now = invites::now();
        p.retain(|id, expires| {
            friends.contains_key(id)
                && roster
                    .routes
                    .get(id)
                    .is_some_and(|proof| !proof.invisible())
                && *expires > now
                && *expires <= now + PRESENCE_TTL + 2
        });
        Ok(p)
    }
    fn online_ids(&self) -> BTreeSet<String> {
        self.presence_map()
            .unwrap_or_default()
            .into_keys()
            .collect()
    }
    // Write only meaningful refreshes (no per-frame disk writes).
    fn mark_online(&self, id: &str, online: bool) -> Result<()> {
        let _guard = self.lock()?;
        if !self.authoritative()? {
            return Ok(());
        }
        let r = self.roster()?;
        let path = self.0.join("presence-v1.json");
        let mut p: BTreeMap<String, u64> = read(&path)?;
        let now = invites::now();
        let before = p.len();
        p.retain(|key, expires| {
            r.friends.contains_key(key) && *expires > now && *expires <= now + PRESENCE_TTL + 2
        });
        let mut changed = before != p.len();
        if online
            && r.friends.contains_key(id)
            && r.routes.get(id).is_some_and(|proof| !proof.invisible())
        {
            if p.get(id).is_none_or(|v| *v < now + PRESENCE_TTL - 4) {
                p.insert(id.into(), now + PRESENCE_TTL);
                changed = true;
            }
        } else {
            changed |= p.remove(id).is_some();
        }
        if changed {
            put(&path, &p)?;
        }
        Ok(())
    }
    pub fn invisible(&self) -> bool {
        self.identity().invisible().unwrap_or(true)
    }
    pub fn set_invisible(&self, invisible: bool) -> Result<()> {
        let _guard = self.lock()?;
        self.identity().set_invisible(invisible)
    }
    pub fn name(&self) -> String {
        read::<String>(&self.0.join("name.json"))
            .ok()
            .and_then(|n| device_identity::normalize(&n).ok())
            .unwrap_or_else(|| "Buddy player".into())
    }
    pub fn rename(&self, name: &str) -> Result<()> {
        ensure!(
            self.authoritative()?,
            "Use the controlling device to rename the profile"
        );
        let _guard = self.lock()?;
        ensure!(self.authoritative()?, "Profile control moved");
        put(
            &self.0.join("name.json"),
            &device_identity::normalize(name)?,
        )?;
        self.identity().bump()
    }
    pub fn adopt_name(&self, name: &str) -> Result<()> {
        let name = device_identity::normalize(name)?;
        let _guard = self.lock()?;
        // Never overwrite an explicit rename or synchronized profile name.
        if self.authoritative()? && !self.0.join("name.json").try_exists()? {
            put(&self.0.join("name.json"), &name)?;
            self.identity().bump()?;
        }
        Ok(())
    }
    pub fn set_game_peer(&self, game: &str, id: &str) -> Result<()> {
        ensure!(game_key(game), "Invalid game identifier");
        let id = canonical_id(id)?;
        let _guard = self.lock()?;
        let path = self.0.join("game-peers.json");
        let mut peers: BTreeMap<String, String> = read(&path)?;
        ensure!(
            peers.contains_key(game) || peers.len() < MAX_GAMES,
            "Too many game peers"
        );
        if peers.get(game) != Some(&id) {
            peers.insert(game.into(), id);
            put(&path, &peers)?;
        }
        Ok(())
    }
    fn profile(&self) -> Result<Friend> {
        let portrait = self.shared_avatar().ok().flatten();
        Friend {
            name: self.name(),
            game_peers: read(&self.0.join("game-peers.json"))?,
            avatar_digest: portrait
                .as_ref()
                .and_then(|value| value.avatar.digest().ok()),
            avatar_version: portrait.map(|value| value.version),
        }
        .validate()
    }
    fn mutate(&self, f: impl FnOnce(&mut Roster) -> Result<()>) -> Result<()> {
        let _guard = self.lock()?;
        ensure!(self.authoritative()?, "Profile control moved");
        let mut r = self.roster()?;
        r.receipts
            .retain(|id, v| r.friends.contains_key(id) && v.expires > invites::now());
        f(&mut r)?;
        put(&self.0.join("friends-v1.json"), &r)?;
        self.identity().bump()
    }
    fn add(
        &self,
        id: &str,
        profile: Friend,
        receipt: Option<Receipt>,
        proof: profile::Proof,
    ) -> Result<()> {
        let id = canonical_id(id)?;
        ensure!(id != self.id()?, "Cannot add yourself");
        ensure!(
            self.authoritative()?,
            "Profile control moved to another device"
        );
        ensure!(proof.id() == id, "Wrong friend profile");
        proof.verify(&proof.route)?;
        let mut profile = profile.validate()?;
        self.mutate(|r| {
            ensure!(
                r.routes.get(&id).is_none_or(|old| proof.accepts(old)),
                "Stale or divergent friend authority"
            );
            if r.routes.get(&id).is_none_or(|old| {
                old.chain != proof.chain || old.route != proof.route || proof.newer_visibility(old)
            }) {
                r.routes.insert(id.clone(), proof);
            }
            if !r.friends.contains_key(&id) {
                r.changed(&id, false)?;
            }
            if let Some(old) = r.friends.get(&id) {
                profile.preserve_newer_avatar(old);
            }
            r.friends.insert(id.clone(), profile);
            if let Some(v) = receipt {
                r.receipts.insert(id, v);
            }
            Ok(())
        })
    }
    fn update(&self, id: &str, profile: Friend, proof: profile::Proof) -> Result<()> {
        if proof.id() != id {
            return self.verified_alternate(id, &proof, Some(profile));
        }
        let mut profile = profile.validate()?;
        let _guard = self.lock()?;
        let mut r = self.roster()?;
        ensure!(
            self.authoritative()?,
            "Profile control moved to another device"
        );
        ensure!(
            proof.id() == id && r.routes.get(id).is_none_or(|old| proof.accepts(old)),
            "Stale or divergent friend authority"
        );
        proof.verify(&proof.route)?;
        let old = r.friends.get_mut(id).context("Not a confirmed friend")?;
        profile.preserve_newer_avatar(old);
        let replace_proof = r.routes.get(id).is_none_or(|old| {
            old.chain != proof.chain || old.route != proof.route || proof.newer_visibility(old)
        });
        let switched = r.active.remove(id).is_some();
        if *old != profile || replace_proof || switched {
            *old = profile;
            if replace_proof {
                r.routes.insert(id.into(), proof);
            }
            put(&self.0.join("friends-v1.json"), &r)?;
            self.identity().bump()?;
        }
        Ok(())
    }
    fn accept_route(&self, id: &str, proof: profile::Proof) -> Result<()> {
        if proof.id() != id {
            return self.verified_alternate(id, &proof, None);
        }
        let _guard = self.lock()?;
        ensure!(self.authoritative()?, "Profile control moved");
        let mut roster = self.roster()?;
        ensure!(
            roster.friends.contains_key(id)
                && proof.id() == id
                && roster.routes.get(id).is_some_and(|old| proof.accepts(old)),
            "Unknown or stale friend authority"
        );
        proof.verify(&proof.route)?;
        if roster.routes.get(id).is_none_or(|old| {
            old.chain != proof.chain || old.route != proof.route || proof.newer_visibility(old)
        }) {
            roster.routes.insert(id.into(), proof);
            put(&self.0.join("friends-v1.json"), &roster)?;
            self.identity().bump()?;
        }
        Ok(())
    }
    fn forget(&self, id: &str) -> Result<()> {
        let id = canonical_id(id)?;
        self.mutate(|r| {
            r.changed(&id, true)?;
            r.remove_contact(&id);
            Ok(())
        })
    }
}
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub local_id: String,
    pub name: String,
    pub friends: BTreeMap<String, Friend>,
    pub online: BTreeSet<String>,
    pub invite: Option<Published>,
    pub incoming: Option<Request>,
    pub status: String,
    pub busy: bool,
    pub authoritative: bool,
    pub invisible: bool,
}
#[derive(Debug)]
pub enum SubmissionProgress {
    Resolving,
    Contacting,
    AwaitingAcceptance,
    Complete(std::result::Result<String, String>),
}
type SubmissionSender = std::sync::mpsc::Sender<SubmissionProgress>;
enum Command {
    Publish,
    Submit(String, SubmissionSender),
    Answer(Request, bool),
    Forget(String),
    Rename(String),
    Invisible(bool),
    Chat(String, chat::Payload),
    Download(String, chat::ShareCard, Arc<std::sync::atomic::AtomicU8>),
    CancelDownload,
    #[cfg(test)]
    Arm(Published),
    #[cfg(test)]
    SubmitResolved(String, String),
}
type Downloaded = std::result::Result<(chat::ShareCard, PathBuf), String>;
pub struct Controller {
    worker: Option<std::thread::JoinHandle<()>>,
    store: Store,
    downloaded: Arc<Mutex<std::collections::VecDeque<Downloaded>>>,
    tx: mpsc::Sender<Command>,
    state: Arc<Mutex<Snapshot>>,
}
impl Controller {
    /// Nonblocking UI controller. Dropping it stops the social worker.
    pub fn start(store: Store) -> Result<Self> {
        let lock = store.owner_lock()?;
        let local_id = store.id()?;
        let (out, commands) = mpsc::channel(16);
        let state = Arc::new(Mutex::new(Snapshot {
            local_id,
            name: store.name(),
            invisible: store.invisible(),
            friends: store.friends()?,
            status: "Starting social networking…".into(),
            ..Default::default()
        }));
        let output = state.clone();
        let downloaded = Arc::new(Mutex::new(std::collections::VecDeque::new()));
        let results = downloaded.clone();
        let worker_store = store.clone();
        let worker = std::thread::Builder::new()
            .name("buddy-social".into())
            .spawn(move || {
                let _lock = lock;
                let result = (|| -> Result<()> {
                    let rt = tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(2)
                        .enable_all()
                        .build()?;
                    rt.block_on(async {
                        let (net, incoming) =
                            Transport::open_protocol(&worker_store.0, PROTOCOL, "buddy-social")
                                .await?;
                        let private_service = host_avatar::Service::host(worker_store.clone(),net.clone())?;
                        let avatar_worker = tokio::spawn(host_avatar::run(private_service.clone()));
                        let result = run(
                            worker_store,
                            net,
                            incoming,
                            commands,
                            output.clone(),
                            results,
                            Some(private_service),
                        )
                        .await;
                        avatar_worker.abort();
                        let _ = avatar_worker.await;
                        result
                    })
                })();
                if let Err(e) = result {
                    let mut snapshot = output.lock().unwrap();
                    snapshot.status = format!("Social networking: {e}");
                    snapshot.busy = false;
                }
            })?;
        Ok(Self {
            worker: Some(worker),
            store,
            downloaded,
            tx: out,
            state,
        })
    }
    /// Close the command queue and let the UI poll for release of the profile lock.
    pub fn shutdown(self) -> Option<std::thread::JoinHandle<()>> {
        self.worker
    }
    pub fn snapshot(&self) -> Snapshot {
        self.state.lock().unwrap().clone()
    }
    fn send(&self, cmd: Command) -> Result<()> {
        self.tx
            .try_send(cmd)
            .map_err(|_| anyhow::anyhow!("Social networking unavailable or busy"))
    }
    pub fn send_chat(&self, peer: String, payload: chat::Payload) -> Result<()> {
        ensure!(
            self.store.authoritative()?
                || matches!(
                    &payload,
                    chat::Payload::Text(_) | chat::Payload::Reply { .. }
                ),
            "Recording sharing requires the controlling device"
        );
        ensure!(
            self.store.friends()?.contains_key(&peer),
            "Not a confirmed friend"
        );
        payload.validate()?;
        self.send(Command::Chat(peer, payload))
    }
    pub fn chat_history(&self, peer: &str) -> Result<Vec<chat::Message>> {
        ensure!(
            self.store.friends()?.contains_key(peer),
            "Not a confirmed friend"
        );
        self.store.chat().history(peer)
    }
    /// Private, same-account markers. No public receipt or timestamp is sent.
    pub fn chat_read_ids(&self, peer:&str)->Result<BTreeSet<String>> {
        let _lock=self.store.lock()?;
        ensure!(self.store.eligible()? && self.store.roster()?.friends.contains_key(peer),"Not a confirmed friend");
        self.store.chat().read_markers(peer)
    }
    pub fn mark_chat_read(&self,peer:&str,ids:&BTreeSet<String>)->Result<()> {
        let _lock=self.store.lock()?;
        ensure!(self.store.eligible()? && self.store.roster()?.friends.contains_key(peer),"Not a confirmed friend");
        self.store.chat().mark_read(peer,ids)
    }
    pub fn download_share(&self, peer: String, card: chat::ShareCard) -> Result<()> {
        self.download_tracked(peer, card, Default::default())
    }
    pub fn download_tracked(
        &self,
        peer: String,
        card: chat::ShareCard,
        progress: Arc<std::sync::atomic::AtomicU8>,
    ) -> Result<()> {
        ensure!(
            self.store.friends()?.contains_key(&peer),
            "Not a confirmed friend"
        );
        card.validate()?;
        self.send(Command::Download(peer, card, progress))
    }
    pub fn cancel_download(&self)->Result<()> {self.send(Command::CancelDownload)}
    pub fn download_worker_alive(&self) -> bool {
        !self.tx.is_closed()
    }
    pub fn take_downloaded_share(&self) -> Option<Downloaded> {
        self.downloaded.lock().unwrap().pop_front()
    }
    pub fn publish(&self) -> Result<()> {
        self.send(Command::Publish)
    }
    pub fn submit(&self, code: String) -> Result<std::sync::mpsc::Receiver<SubmissionProgress>> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.send(Command::Submit(code, tx))?;
        Ok(rx)
    }
    pub fn answer(&self, request: Request, accept: bool) -> Result<()> {
        self.send(Command::Answer(request, accept))
    }
    pub fn forget(&self, id: String) -> Result<()> {
        self.send(Command::Forget(id))
    }
    pub fn set_invisible(&self, invisible: bool) -> Result<()> {
        self.send(Command::Invisible(invisible))
    }
    pub fn rename(&self, name: String) -> Result<()> {
        self.send(Command::Rename(name))
    }
}
#[derive(Serialize, Deserialize)]
enum Call {
    Request {
        code: String,
        name: String,
        proof: profile::Proof,
    },
    Links(BTreeMap<String, String>, profile::Proof),
    Profile(Friend, profile::Proof),
    Portrait(profile::Proof),
    Remove(profile::Proof),
    Chat(chat::WireMessage, profile::Proof),
    ShareInventory {
        id: String,
        recording_ref: String,
        inventory: chat::InventoryTimeline,
        proof: profile::Proof,
    },
    ShareChunk {
        recording_ref: String,
        offset: u64,
        #[serde(default)]
        wide: bool,
        proof: profile::Proof,
    },
}
#[derive(Serialize, Deserialize, Debug)]
enum Reply {
    Waiting,
    Accepted(Friend, profile::Proof),
    Declined,
    Busy,
    Expired,
    Denied,
    Profile(Friend, profile::Proof),
    Portrait(Option<Avatar>, profile::Proof),
    Removed,
    ChatAck(String, profile::Proof),
    ShareInventoryAck(String, profile::Proof),
    ShareChunk(chat::ShareChunk, profile::Proof),
}
struct Inbox {
    invite: Option<Published>,
    pending: Option<Request>,
    declined: Option<Request>,
}
impl Inbox {
    fn new() -> Self {
        Self {
            invite: None,
            pending: None,
            declined: None,
        }
    }
    fn arm(&mut self, invite: Published) {
        self.invite = Some(invite);
        self.pending = None;
        self.declined = None;
    }
    fn expire(&mut self) {
        if self.invite.as_ref().is_some_and(|v| !v.valid()) {
            self.invite = None;
            self.pending = None;
            self.declined = None;
        }
    }
    fn answer(&mut self, store: &Store, req: &Request, yes: bool) -> Result<()> {
        self.expire();
        ensure!(self.pending.as_ref() == Some(req), "Request expired");
        if yes {
            store.add(
                &req.id,
                Friend {
                    name: req.name.clone(),
                    game_peers: BTreeMap::new(),
                    avatar_digest: None,
                    avatar_version: None,
                },
                Some(Receipt {
                    code: req.code.clone(),
                    expires: invites::now() + RECEIPT_TTL,
                }),
                req.proof.clone(),
            )?;
        } else {
            self.declined = Some(req.clone());
        }
        // No second requester can reuse an accepted or declined invitation.
        self.pending = None;
        if yes {
            self.invite = None;
        }
        Ok(())
    }
    fn receive(&mut self, store: &Store, peer: &str, call: Call) -> Result<Reply> {
        ensure!(
            store.authoritative()?,
            "Profile control is on another device"
        );
        let proof = match &call {
            Call::Request { proof, .. }
            | Call::Links(_, proof)
            | Call::Profile(_, proof)
            | Call::Portrait(proof)
            | Call::Remove(proof)
            | Call::Chat(_, proof)
            | Call::ShareInventory { proof, .. }
            | Call::ShareChunk { proof, .. } => proof,
        };
        proof.verify(peer)?;
        let id = if matches!(call, Call::Request { .. }) {
            proof.id().to_owned()
        } else {
            let Ok(owner) = store.roster()?.owner(proof) else {
                return Ok(Reply::Denied);
            };
            owner
        };
        ensure!(id != store.id()?, "Cannot add yourself");
        match call {
            Call::Request { code, name, proof } => {
                let code = invites::normalize(&code)?;
                let name = device_identity::normalize(&name)?;
                // Persist the acceptance receipt before sending the ACK; lost
                // replies and rotating the next invite cannot lose friendship.
                let roster = store.roster()?;
                if roster
                    .receipts
                    .get(&id)
                    .is_some_and(|r| r.code == code && r.expires > invites::now())
                    && roster.friends.contains_key(&id)
                {
                    ensure!(
                        roster.routes.get(&id).is_some_and(|old| proof.accepts(old)),
                        "Stale friend authority"
                    );
                    return Ok(Reply::Accepted(store.profile()?, store.proof()?));
                }
                self.expire();
                if !self.invite.as_ref().is_some_and(|v| v.code == code) {
                    return Ok(Reply::Expired);
                }
                let req = Request {
                    id,
                    name,
                    code,
                    proof,
                };
                if let Some(d) = &self.declined {
                    return Ok(if d.id == req.id && d.code == req.code {
                        Reply::Declined
                    } else {
                        Reply::Busy
                    });
                }
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|r| r.id != req.id || r.code != req.code)
                {
                    return Ok(Reply::Busy);
                }
                if self.pending.is_none() {
                    self.pending = Some(req);
                }
                Ok(Reply::Waiting)
            }
            Call::Links(links, proof) => {
                store.accept_route(&id, proof.clone())?;
                store.remember_links(&id, &proof, links)?;
                Ok(Reply::Profile(store.profile()?, store.proof()?))
            }
            Call::Profile(profile, proof) => {
                if !store.friends()?.contains_key(&id) {
                    return Ok(Reply::Denied);
                }
                store.update(&id, profile, proof)?;
                let _ = store.mark_online(&id, true);
                Ok(Reply::Profile(store.profile()?, store.proof()?))
            }
            Call::Portrait(proof) => {
                if !store.friends()?.contains_key(&id) {
                    return Ok(Reply::Denied);
                }
                store.accept_route(&id, proof)?;
                Ok(Reply::Portrait(store.avatar()?, store.proof()?))
            }
            Call::Chat(message, proof) => {
                if !store.friends()?.contains_key(&id) {
                    return Ok(Reply::Denied);
                }
                store.accept_route(&id, proof)?;
                ensure!(
                    message == message.legacy(),
                    "Inventory must be sent separately"
                );
                let ack = message.id.clone();
                store.chat().receive(&id, message, true)?;
                let _ = store.mark_online(&id, true);
                Ok(Reply::ChatAck(ack, store.proof()?))
            }
            Call::ShareInventory {
                id: message_id,
                recording_ref,
                inventory,
                proof,
            } => {
                if !store.friends()?.contains_key(&id) {
                    return Ok(Reply::Denied);
                }
                store.accept_route(&id, proof)?;
                store
                    .chat()
                    .attach_inventory(&id, &message_id, &recording_ref, inventory, true)?;
                Ok(Reply::ShareInventoryAck(message_id, store.proof()?))
            }
            Call::ShareChunk {
                recording_ref,
                offset,
                wide,
                proof,
            } => {
                if !store.friends()?.contains_key(&id) {
                    return Ok(Reply::Denied);
                }
                store.accept_route(&id, proof)?;
                Ok(Reply::ShareChunk(
                    store
                        .chat()
                        .serve_range(&id, &recording_ref, offset, true, wide)?,
                    store.proof()?,
                ))
            }
            Call::Remove(proof) => {
                if !store.friends()?.contains_key(&id) {
                    return Ok(Reply::Denied);
                }
                ensure!(
                    proof.id() != id
                        || store
                            .roster()?
                            .routes
                            .get(&id)
                            .is_some_and(|old| proof.accepts(old)),
                    "Stale friend authority"
                );
                store.forget(&id)?;
                Ok(Reply::Removed)
            }
        }
    }
}
enum Event {
    Published(Result<Published>),
    Paired(Result<(String, Friend)>),
    Profile(String, Result<(Friend, profile::Proof, Option<Avatar>)>),
    ChatSent(String, Result<()>),
    Forwarded(Result<()>),
    Renamed(Result<()>),
    Invisible(Result<()>),
    Downloaded(Downloaded, Arc<std::sync::atomic::AtomicU8>),
    Removed,
}
async fn ask(net: &Transport, id: &str, call: &Call) -> Result<Reply> {
    crate::request_json(net, id, call).await
}
async fn request(
    net: Transport,
    store: Store,
    id: String,
    code: String,
    progress: Option<&SubmissionSender>,
) -> Result<(String, Friend)> {
    ensure!(id != net.local_id(), "Cannot add yourself");
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut awaiting = false;
    loop {
        ensure!(Instant::now() < deadline, "Friend request timed out");
        let result = tokio::time::timeout_at(
            deadline,
            ask(
                &net,
                &id,
                &Call::Request {
                    code: code.clone(),
                    name: store.name(),
                    proof: store.proof()?,
                },
            ),
        )
        .await;
        match result {
            Ok(Ok(Reply::Accepted(profile, proof))) => {
                proof.verify(&id)?;
                let profile = profile.validate()?;
                let id = proof.id().to_owned();
                store.add(&id, profile.clone(), None, proof)?;
                // The reciprocal profile is now allowed. A later periodic
                // exchange retries if this connection drops after acceptance.
                return Ok((id, profile));
            }
            Ok(Ok(Reply::Waiting)) => {
                if !awaiting {
                    awaiting = true;
                    if let Some(tx) = progress {
                        let _ = tx.send(SubmissionProgress::AwaitingAcceptance);
                    }
                }
            }
            Ok(Ok(Reply::Declined)) => bail!("Friend request declined"),
            Ok(Ok(Reply::Expired)) => bail!("Invite expired. Ask for a new code."),
            Ok(Ok(Reply::Busy)) => bail!("Invite already in use. Ask for a new code."),
            Ok(Ok(_)) => bail!("Unexpected social response"),
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
}
async fn forward_local(store: &Store, peer: String, payload: chat::Payload) -> Result<()> {
    ensure!(
        matches!(
            &payload,
            chat::Payload::Text(_) | chat::Payload::Reply { .. }
        ),
        "Use controlling device to share recordings"
    );
    ensure!(
        store.friends()?.contains_key(&peer),
        "Not a confirmed friend"
    );
    let request_id = chat::new_message_id()?;
    let client = local_profile_client(store).await?;
    client.forward_chat(&peer, &request_id, payload).await
}
async fn local_profile_client(store: &Store) -> Result<crate::local::Client> {
    let root = store
        .0
        .parent()
        .context("No Buddy platform profile")?
        .join("network-control");
    for entry in fs::read_dir(root).context("Controlling device must be online")? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || entry.path().is_symlink() {
            continue;
        }
        let name = entry.file_name();
        if !name.to_str().is_some_and(game_key) {
            continue;
        }
        let client = crate::local::Client::new(&entry.path());
        if client.ping().await.is_ok() {
            return Ok(client);
        }
    }
    bail!("Controlling device unavailable")
}
async fn send_message(
    store: Store,
    net: Transport,
    id: &str,
    message: chat::WireMessage,
) -> Result<()> {
    ensure!(store.friends()?.contains_key(id), "Not a confirmed friend");
    let route = store.route(id)?;
    let proof = store.proof()?;
    let message_id = message.id.clone();
    let reply = timeout(
        Duration::from_secs(12),
        ask(&net, &route, &Call::Chat(message.legacy(), proof)),
    )
    .await??;
    let Reply::ChatAck(ack, proof) = reply else {
        bail!("Friend did not acknowledge message");
    };
    proof.verify(&route)?;
    ensure!(
        store.roster()?.owner(&proof)? == id && ack == message_id,
        "Invalid chat acknowledgement"
    );
    store.accept_route(id, proof)?;
    store
        .chat()
        .ack(id, &ack, store.friends()?.contains_key(id))?;
    // The primary message has been delivered. Older peers deny unknown calls;
    // extensions are best-effort and must never mark a successful send failed.
    if let chat::Payload::Share(card) = message.payload
        && let Some(inventory) = card.inventory
    {
        for _ in 0..2 {
            if !store.friends()?.contains_key(id) {
                break;
            }
            let Ok(proof) = store.proof() else {
                break;
            };
            let call = Call::ShareInventory {
                id: message_id.clone(),
                recording_ref: card.recording_ref.clone(),
                inventory: inventory.clone(),
                proof,
            };
            match timeout(Duration::from_secs(8), ask(&net, &route, &call)).await {
                Ok(Ok(Reply::Denied)) => break,
                Ok(Ok(Reply::ShareInventoryAck(ack, proof)))
                    if ack == message_id
                        && proof.verify(&route).is_ok()
                        && store.roster()?.owner(&proof).is_ok_and(|owner| owner == id) =>
                {
                    let _ = store.accept_route(id, proof);
                    break;
                }
                _ => continue,
            }
        }
    }
    Ok(())
}
async fn download_recording(
    store: Store,
    net: Transport,
    id: String,
    card: chat::ShareCard,
    progress: Arc<std::sync::atomic::AtomicU8>,
) -> Result<PathBuf> {
    ensure!(store.friends()?.contains_key(&id), "Not a confirmed friend");
    if let Some(path) = store.chat().cached_share(&id, &card, true)? {
        return Ok(path);
    }
    ensure!(
        store.authoritative()?,
        "Open unavailable recording on controlling device"
    );
    let mut download = store.chat().begin_download(&id, &card, true)?;
    // Old senders ignore wide. Probe once and infer the negotiated stride from the first reply.
    let mut stride = chat::WIDE_BYTES;
    while download.offset() < card.size_bytes {
        ensure!(
            store.authoritative()? && store.friends()?.contains_key(&id),
            "Recording access revoked"
        );
        let route = store.route(&id)?;
        let mut jobs = JoinSet::new();
        for i in 0..if download.offset() == 0 { 1u64 } else { 4 } {
            let offset = download.offset() + i * stride as u64;
            if offset >= card.size_bytes {
                break;
            }
            let route = route.clone();
            let recording_ref = card.recording_ref.clone();
            let proof = store.proof()?;
            let net = net.clone();
            jobs.spawn(async move {
                let request = serde_json::to_vec(&Call::ShareChunk {
                    recording_ref,
                    offset,
                    proof,
                    wide: stride == chat::WIDE_BYTES,
                })?;
                let fetch = || {
                    timeout(
                        Duration::from_secs(10),
                        net.request_bounded(&route, request.clone(), crate::RANGE_REPLY),
                    )
                };
                let bytes = match fetch().await {
                    Ok(Ok(bytes)) => bytes,
                    _ => fetch().await.context("Download timed out. Retry")??,
                };
                let reply: Reply = serde_json::from_slice(&bytes)?;
                let Reply::ShareChunk(chunk, proof) = reply else {
                    bail!("Friend did not provide recording chunk");
                };
                proof.verify(&route)?;
                ensure!(chunk.offset == offset, "Invalid recording sender or offset");
                Ok::<_, anyhow::Error>((offset, chunk, proof))
            });
        }
        let mut chunks = BTreeMap::new();
        while let Some(job) = jobs.join_next().await {
            let (offset, chunk, proof) = job??;
            chunks.insert(offset, (chunk, proof));
        }
        for (_, (chunk, proof)) in chunks {
            ensure!(
                store.authoritative()? && store.roster()?.owner(&proof)? == id,
                "Recording access revoked"
            );
            store.accept_route(&id, proof)?;
            if download.offset() == 0 && chunk.bytes_hex.len() == 2 * chat::SHARE_CHUNK_BYTES {
                stride = chat::SHARE_CHUNK_BYTES;
            }
            download.append_with_limit(chunk, stride)?;
            progress.store(
                (download.offset() * 100 / card.size_bytes).min(99) as u8,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    }
    download.finish()
}
fn publish_state(
    store: &Store,
    inbox: &Inbox,
    busy: bool,
    status: &str,
    state: &Arc<Mutex<Snapshot>>,
) {
    let mut s = state.lock().unwrap();
    s.name = store.name();
    s.invisible = store.invisible();
    if let Ok(id) = store.id() {
        s.local_id = id;
    }
    s.authoritative = store.authoritative().unwrap_or(false);
    if let Ok(friends) = store.friends() {
        s.friends = friends;
    }
    s.online = store.online_ids();
    s.invite = inbox.invite.clone();
    s.incoming = inbox.pending.clone();
    s.busy = busy;
    s.status = if !store.eligible().unwrap_or(false) {
        "This device is no longer authorized for the profile".into()
    } else if s.authoritative {
        status.into()
    } else {
        if status.is_empty() {
            "Profile synchronized; controlling device handles social writes".into()
        } else {
            status.into()
        }
    };
}
async fn run(
    store: Store,
    net: Transport,
    mut incoming: mpsc::Receiver<crate::IncomingRequest>,
    mut commands: mpsc::Receiver<Command>,
    state: Arc<Mutex<Snapshot>>,
    downloaded: Arc<Mutex<std::collections::VecDeque<Downloaded>>>,
    private_service:Option<host_avatar::Service>,
) -> Result<()> {
    let mut inbox = Inbox::new();
    let mut jobs = JoinSet::<Event>::new();
    let mut busy = false;
    let mut status = String::new();
    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    let mut refresh_at = Instant::now();
    let mut last_invisible = store.invisible();
    let mut forwarding_visibility = false;
    let mut queued_visibility = None;
    let mut refreshing = BTreeSet::<String>::new();
    let mut attempted = BTreeMap::<String, Instant>::new();
    let mut sending = std::collections::BTreeSet::<String>::new();
    let mut downloading = false;
    let mut download_cancel=None::<tokio_util::sync::CancellationToken>;
    publish_state(&store, &inbox, busy, &status, &state);
    loop {
        tokio::select! {
            cmd=commands.recv()=>{
                let Some(cmd)=cmd else{break;};
                if !store.authoritative()?&&!matches!(&cmd,Command::Chat(..)|Command::Download(..)|Command::CancelDownload|Command::Rename(..)|Command::Invisible(..)){if let Command::Submit(_, tx) = cmd { let _ = tx.send(SubmissionProgress::Complete(Err("Use controlling device".into()))); } publish_state(&store,&inbox,false,"Use controlling device",&state);continue;}
                match cmd{
                    #[cfg(test)]
                    Command::Arm(invite)=>inbox.arm(invite),
                    #[cfg(test)]
                    Command::SubmitResolved(id,code) if !busy=>{
                        busy=true;
                        status="Waiting for friend's approval".into();
                        let net=net.clone();let store=store.clone();
                        jobs.spawn(async move{Event::Paired(request(net,store,id,code,None).await)});
                    }
                    #[cfg(test)]
                    Command::SubmitResolved(..)=>{},
                    Command::Publish if !busy=>{
                        busy=true;status="Publishing invite…".into();
                        let net=net.clone();
                        jobs.spawn(async move{Event::Published(invites::publish(Scope::Friend,net.endpoint().secret_key()).await)});
                    }
                    Command::Submit(code, tx) if !busy=>{
                        match invites::normalize(&code){
                            Ok(code)=>{
                                busy=true;status="Resolving friend code.".into();
                                let net=net.clone();let store=store.clone();
                                jobs.spawn(async move {
                                    let _ = tx.send(SubmissionProgress::Resolving);
                                    let result = async {
                                        let id=invites::resolve(Scope::Friend,&code).await?;
                                        let _ = tx.send(SubmissionProgress::Contacting);
                                        request(net,store,id,code,Some(&tx)).await
                                    }.await;
                                    let _ = tx.send(SubmissionProgress::Complete(
                                        result.as_ref().map(|(id,_)|id.clone()).map_err(|e|e.to_string())
                                    ));
                                    Event::Paired(result)
                                });
                            }
                            Err(e)=>{status=e.to_string();let _=tx.send(SubmissionProgress::Complete(Err(status.clone())));}
                        }
                    }
                    Command::Submit(_, tx)=>{let _=tx.send(SubmissionProgress::Complete(Err("Social networking busy; try again.".into())));}
                    Command::Publish=>{}
                    Command::Answer(req,yes)=>{
                        status=match inbox.answer(&store,&req,yes){Ok(())=>if yes{"Friend added".into()}else{"Request declined".into()},Err(e)=>e.to_string()};
                        refresh_at=Instant::now();
                    }
                    Command::Forget(id)=>{
                        let was_friend=store.friends()?.contains_key(&id);
                        let route=store.route(&id)?;let proof=store.proof()?;
                        match store.forget(&id){
                            Ok(())=>{
                                status="Friend removed".into();
                                if was_friend{
                                    let net=net.clone();
                                    jobs.spawn(async move { let _=timeout(Duration::from_secs(10),ask(&net,&route,&Call::Remove(proof))).await; Event::Removed });
                                }
                            }
                            Err(e)=>status=e.to_string(),
                        }
                    }
                    Command::Rename(name)=>{
                        if store.authoritative()?{status=match store.rename(&name){Ok(())=>"Name updated".into(),Err(e)=>e.to_string()};refresh_at=Instant::now();}
                        else {
                            let store=store.clone();status="Updating controlling device".into();
                            jobs.spawn(async move{Event::Renamed(async{let client=local_profile_client(&store).await?;client.forward_rename(&name).await}.await)});
                        }
                    }
                    Command::Invisible(invisible)=>{
                        if store.authoritative()?{
                            status=match store.set_invisible(invisible){Ok(())=>"Visibility updated".into(),Err(e)=>e.to_string()};
                        }else{
                            queued_visibility = Some(invisible);
                            status="Updating visibility".into();
                        }
                    }
                    Command::Chat(id,payload)=>{
                        if !store.authoritative()?{
                            let store=store.clone();status="Sending via controlling device".into();
                            jobs.spawn(async move{Event::Forwarded(forward_local(&store,id,payload).await)});
                            continue;
                        }
                        let confirmed=store.friends()?.contains_key(&id);
                        match store.chat().queue(&id,payload,confirmed){Ok(_)=>{status="Message queued".into();refresh_at=Instant::now();},Err(e)=>status=e.to_string()}
                    }
                    Command::Download(id,card,progress)=>{
                        if downloading{status="Recording download already running".into();continue;}
                        downloading=true;status="Downloading recording".into();
                        let store=store.clone();let net=net.clone();
                        let private=private_service.clone();
                        let cancel=tokio_util::sync::CancellationToken::new();
                        download_cancel=Some(cancel.clone());
                        jobs.spawn(async move{
                            let result=match timeout(Duration::from_secs(240),async{
                                if store.authoritative()? {
                                    let direct=tokio::select!{
                                        biased;
                                        _=cancel.cancelled()=>Err(anyhow::anyhow!("Download cancelled")),
                                        result=download_recording(store,net,id.clone(),card.clone(),progress.clone())=>result,
                                    };
                                    match direct {
                                        Ok(path)=>Ok(path),
                                        Err(error) if !cancel.is_cancelled() && private.as_ref().is_some_and(|p|p.has_paired_devices())=>{
                                            private.unwrap().download_private(id,card.clone(),progress.clone(),cancel).await
                                                .with_context(||format!("Direct recording failed: {error}"))
                                        }
                                        Err(error)=>Err(error),
                                    }
                                } else {
                                    private.context("Own device service unavailable")?
                                        .download_private(id,card.clone(),progress.clone(),cancel).await
                                }
                            }).await{
                                Ok(r)=>r.map(|path|(card,path)).map_err(|e|e.to_string()),
                                Err(_)=>Err("Download timed out. Retry".into()),
                            };
                            Event::Downloaded(result,progress)
                        });
                    }
                    Command::CancelDownload=>{
                        if let Some(cancel)=&download_cancel {cancel.cancel();status="Cancelling recording".into();}
                    }
                }
            }
            req=incoming.recv()=>{
                let Some(req)=req else{bail!("Social listener stopped");};
                let reply=serde_json::from_slice::<Call>(&req.bytes).ok().and_then(|call|inbox.receive(&store,&req.peer,call).ok()).unwrap_or(Reply::Denied);
                let _=req.reply.send(serde_json::to_vec(&reply)?);
            }
            event=jobs.join_next(),if !jobs.is_empty()=>{
                match event.context("Missing social task")??{
                    Event::Published(result)=>{
                        busy=false;match result{Ok(invite)=>{inbox.arm(invite);status="Invite ready".into();},Err(e)=>status=e.to_string()}
                    }
                    Event::Paired(result)=>{
                        busy=false;match result{Ok((id,_))=>{let _=store.mark_online(&id,true);status="Friend added".into();refresh_at=Instant::now();},Err(e)=>status=e.to_string()}
                    }
                    Event::Profile(id,result)=>{
                        refreshing.remove(&id);
                        let online=result.and_then(|(profile,proof,avatar)|{
                            store.update(&id,profile,proof)?;
                            if let Some(avatar)=avatar {let _=store.cache_friend_avatar(&id,avatar);}
                            Ok(())
                        }).is_ok();
                        let _=store.mark_online(&id,online);
                    }
                    Event::ChatSent(id,result)=>{sending.remove(&id);if let Err(e)=result{status=e.to_string();}else{let _=store.mark_online(&id,true);}}
                    Event::Forwarded(result)=>{status=match result{Ok(())=>"Message queued on controlling device".into(),Err(e)=>e.to_string()};}
                    Event::Renamed(result)=>{status=match result{Ok(())=>"Name updated on controlling device".into(),Err(e)=>e.to_string()};}
                    Event::Invisible(result)=>{forwarding_visibility=false;status=match result{Ok(())=>"Visibility updated".into(),Err(e)=>e.to_string()};}
                    Event::Downloaded(result,progress)=>{
                        downloading=false;download_cancel=None;
                        status=if result.is_ok(){"Recording ready".into()}else{"Recording download failed".into()};
                        let mut out=downloaded.lock().unwrap();if out.len()>=4{out.pop_front();}out.push_back(result);drop(progress);
                    }
                    Event::Removed=>{},
                }
            }
            _=ticker.tick()=>{
                inbox.expire();
                let invisible=store.invisible();
                if invisible!=last_invisible {last_invisible=invisible;attempted.clear();refresh_at=Instant::now();}
                if !store.authoritative()? {inbox=Inbox::new();busy=false;publish_state(&store,&inbox,busy,&status,&state);continue;}
                if Instant::now()>=refresh_at{
                    refresh_at=Instant::now()+Duration::from_secs(3);
                    let profile=store.profile()?;
                    let friends=store.friends()?;
                    attempted.retain(|id,_|friends.contains_key(id));
                    let mut ids:Vec<String>=friends.into_keys().collect();
                    // Oldest attempted IDs go first; one unavailable peer cannot
                    // starve the rest. Never more than four concurrent probes.
                    ids.sort_by_key(|id|attempted.get(id).copied());
                    let online=store.online_ids();
                    for id in ids{
                        if sending.len()<8&&!sending.contains(&id){
                            if let Some(message)=store.chat().pending(&id).ok().and_then(|v|v.into_iter().next()){
                                sending.insert(id.clone());let net=net.clone();let store=store.clone();let id=id.clone();
                                jobs.spawn(async move{let result=send_message(store,net,&id,message).await;Event::ChatSent(id,result)});
                            }
                        }
                        if refreshing.len()>=MAX_PRESENCE_PROBES{continue;}
                        let interval=Duration::from_secs(if online.contains(&id){5}else{10});
                        if attempted.get(&id).is_some_and(|last|last.elapsed()<interval){continue;}
                        if !refreshing.insert(id.clone()){continue;}
                        attempted.insert(id.clone(),Instant::now());
                        let net=net.clone();let p=profile.clone();let routes=store.destinations(&id)?;let proof=store.proof()?;
                        let caller=store.clone();
                        jobs.spawn(async move{
                            let result=async{
                                for route in routes {
                                    let Ok(Ok(Reply::Profile(person,their_proof)))=timeout(Duration::from_secs(4),ask(&net,&route,&Call::Profile(p.clone(),proof.clone()))).await else {continue};
                                    their_proof.verify(&route)?;
                                    ensure!(caller.roster()?.owner(&their_proof)?==id,"Wrong profile");
                                    let links=caller.public_links()?;
                                    if links.len()>1 || caller.0.join("personal-routes.json").exists(){
                                        let _=timeout(Duration::from_secs(2),ask(&net,&route,&Call::Links(links,proof.clone()))).await;
                                    }
                                    let person=person.validate()?;
                                    // Only fetch new bytes when the confirmed friend advertises a different digest.
                                    // A portrait failure never suppresses otherwise valid presence/profile data.
                                    let mut avatar=None;
                                    if let Some(digest)=person.avatar_digest.as_ref()
                                        && caller.cached_avatar_digest(&id).as_ref()!=Some(digest)
                                    {
                                        if let Ok(Ok(Reply::Portrait(Some(candidate),portrait_proof)))=timeout(Duration::from_secs(3),ask(&net,&route,&Call::Portrait(proof.clone()))).await
                                            && portrait_proof.verify(&route).is_ok()
                                            && caller.roster()?.owner(&portrait_proof).is_ok_and(|owner| owner==id)
                                            && portrait_proof.accepts(&their_proof)
                                            && candidate.digest().is_ok_and(|actual| actual==*digest)
                                        {avatar=Some(candidate);}
                                    }
                                    return Ok((person,their_proof,avatar));
                                }
                                bail!("Friend profile unavailable")
                            }.await;
                            Event::Profile(id,result)
                        });
                    }
                }
            }
        }
        // Avoid out-of-order profile writes when a user changes their mind quickly.
        if !forwarding_visibility && let Some(invisible) = queued_visibility.take() {
            forwarding_visibility = true;
            let store = store.clone();
            jobs.spawn(async move {
                Event::Invisible(
                    async {
                        let client = local_profile_client(&store).await?;
                        client.forward_invisible(invisible).await
                    }
                    .await,
                )
            });
        }
        publish_state(&store, &inbox, busy, &status, &state);
    }
    jobs.abort_all();
    net.close().await;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use iroh::{SecretKey, address_lookup::memory::MemoryLookup};
    #[test]
    fn presence_requires_confirmed_authenticated_profile_and_expires() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("a"));
        let b = Store::at(tmp.path().join("b"));
        let id = b.id()?;
        a.mark_online(&id, true)?;
        assert!(a.online_ids().is_empty());
        a.test_confirm_friend(&b)?;
        assert!(a.online_ids().is_empty());
        a.mark_online(&id, true)?;
        assert!(a.online_ids().contains(&id));
        a.mark_online(&id, false)?;
        assert!(a.online_ids().is_empty());
        put(
            &a.0.join("presence-v1.json"),
            &BTreeMap::from([(id, invites::now().saturating_sub(1))]),
        )?;
        assert!(a.online_ids().is_empty());
        Ok(())
    }
    #[test]
    fn invisible_proof_suppresses_chat_and_stale_presence() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("a"));
        let b = Store::at(tmp.path().join("b"));
        let bid = b.id()?;
        a.test_confirm_friend(&b)?;
        let old = b.proof()?;
        a.mark_online(&bid, true)?;
        assert!(a.online_ids().contains(&bid));
        b.set_invisible(true)?;
        assert!(Store::at(b.0.clone()).invisible());
        a.accept_route(&bid, b.proof()?)?;
        assert!(!a.online_ids().contains(&bid));
        a.accept_route(&bid, old)?;
        a.mark_online(&bid, true)?;
        assert!(!a.online_ids().contains(&bid));
        b.set_invisible(false)?;
        a.accept_route(&bid, b.proof()?)?;
        a.mark_online(&bid, true)?;
        assert!(a.online_ids().contains(&bid));
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn alternate_sends_and_receives_after_first_contact_goes_offline() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("first/social"));
        let b = Store::at(tmp.path().join("other/social"));
        let x = Store::at(tmp.path().join("friend/social"));
        let (aid, bid, xid) = (a.id()?, b.id()?, x.id()?);
        let ad = SecretKey::generate().public().to_string();
        let bd = SecretKey::generate().public().to_string();
        put(&tmp.path().join("first/devices/trusted").join(&bd), &true)?;
        put(&tmp.path().join("other/devices/trusted").join(&ad), &true)?;
        a.test_confirm_friend(&x)?;
        x.test_confirm_friend(&a)?;
        b.merge_directory(&ad, a.directory()?, &[ad.clone()].into())?;
        a.merge_directory(&bd, b.directory()?, &[bd.clone()].into())?;
        let routes = MemoryLookup::new();
        let (at, ar) = crate::loopback::open(crate::identity(&a.0)?, routes.clone()).await?;
        let (bt, br) = crate::loopback::open(crate::identity(&b.0)?, routes.clone()).await?;
        let (xt, xr) = crate::loopback::open(crate::identity(&x.0)?, routes).await?;
        let (ac, aj) = start_local(a.clone(), at, ar)?;
        let (xc, xj) = start_local(x.clone(), xt, xr)?;
        wait(|| {
            x.roster()
                .is_ok_and(|r| r.links.get(&aid).is_some_and(|l| l.contains_key(&bid)))
        })
        .await?;
        drop(ac);
        aj.await??;
        let (bc, bj) = start_local(b.clone(), bt, br)?;
        wait(|| bc.snapshot().friends.contains_key(&xid)).await?;
        bc.send_chat(xid.clone(), chat::Payload::Text("Ready?".into()))?;
        wait(|| xc.chat_history(&aid).is_ok_and(|m| !m.is_empty())).await?;
        assert_eq!(xc.snapshot().friends.len(), 1);
        let to = xc.chat_history(&aid)?[0].id.clone();
        xc.send_chat(
            aid.clone(),
            chat::Payload::Reply {
                to,
                text: "One more run!".into(),
            },
        )?;
        wait(|| {
            bc.chat_history(&xid).is_ok_and(|h| {
                h.iter()
                    .any(|m| matches!(m.payload, chat::Payload::Reply { .. }))
            })
        })
        .await?;
        b.forget(&xid)?;
        a.merge_directory(&bd, b.directory()?, &[bd.clone()].into())?;
        assert!(a.friends()?.is_empty());
        drop(bc);
        drop(xc);
        bj.await??;
        xj.await??;
        Ok(())
    }
    #[test]
    fn avatar_rejects_unapproved_peer_invalid_pixels_and_stale_cache() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("a"));
        let b = Store::at(tmp.path().join("b"));
        let outsider = Store::at(tmp.path().join("outsider"));
        let image = Avatar::from_rgba(&[10; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        assert!(Avatar::from_rgba(&[0; 17]).is_err());
        let invalid: Avatar = serde_json::from_value(
            serde_json::json!({"rgba_hex":"z".repeat(AVATAR_SIDE*AVATAR_SIDE*8)}),
        )?;
        assert!(invalid.pixels().is_err());
        let bid = b.id()?;
        b.set_avatar(&image)?;
        assert!(matches!(
            Inbox::new().receive(&b, &outsider.route_id()?, Call::Portrait(outsider.proof()?))?,
            Reply::Denied
        ));
        assert!(a.friend_avatar(&bid)?.is_none());
        a.test_confirm_friend(&b)?;
        b.test_confirm_friend(&a)?;
        assert!(
            matches!(Inbox::new().receive(&b,&a.route_id()?,Call::Portrait(a.proof()?))?,Reply::Portrait(Some(v),_) if v==image)
        );
        a.cache_friend_avatar(&bid, image.clone())?;
        assert_eq!(a.friend_avatar(&bid)?, Some(image.clone()));
        let new = Avatar::from_rgba(&[20; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        b.set_avatar(&new)?;
        a.update(&bid, b.profile()?, b.proof()?)?;
        assert_eq!(a.friend_avatar(&bid)?, Some(image.clone()));
        assert!(a.cache_friend_avatar(&bid, image).is_err());
        a.cache_friend_avatar(&bid, new)?;
        a.forget(&bid)?;
        assert!(a.friend_avatar(&bid)?.is_none());
        Ok(())
    }
    #[test]
    fn linked_friend_avatar_survives_omission_stale_update_and_restart() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("a"));
        let b = Store::at(tmp.path().join("b"));
        let c = Store::at(tmp.path().join("c"));
        let x = Store::at(tmp.path().join("viewer"));
        let stranger = Store::at(tmp.path().join("stranger"));
        let first = Avatar::from_rgba(&[7; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        let next = Avatar::from_rgba(&[9; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        a.set_avatar(&first)?;
        let aid = a.id()?;
        x.test_confirm_friend(&a)?;
        x.cache_friend_avatar(&aid, first.clone())?;
        let old = a.profile()?;
        let old_proof = a.proof()?;
        let mut inbox = Inbox::new();
        inbox.receive(
            &x,
            &a.route_id()?,
            Call::Links(
                BTreeMap::from([
                    (aid.clone(), a.route_id()?),
                    (b.id()?, b.route_id()?),
                    (c.id()?, c.route_id()?),
                ]),
                a.proof()?,
            ),
        )?;
        assert!(matches!(
            inbox.receive(
                &x,
                &stranger.route_id()?,
                Call::Profile(stranger.profile()?, stranger.proof()?)
            )?,
            Reply::Denied
        ));
        for device in [&b, &c, &a, &b] {
            inbox.receive(
                &x,
                &device.route_id()?,
                Call::Profile(device.profile()?, device.proof()?),
            )?;
            assert_eq!(x.friends()?.len(), 1);
            assert_eq!(x.friend_avatar(&aid)?, Some(first.clone()));
            assert_eq!(x.friends()?[&aid].avatar_digest, old.avatar_digest);
        }
        // Linked B learns the user's shared state and makes a real later edit.
        b.merge_shared_avatar(a.shared_avatar()?)?;
        b.set_avatar(&first)?;
        b.set_avatar(&next)?;
        inbox.receive(&x, &b.route_id()?, Call::Profile(b.profile()?, b.proof()?))?;
        assert_eq!(x.friend_avatar(&aid)?, Some(first.clone())); // keep until verified replacement
        x.cache_friend_avatar(&aid, next.clone())?;
        let updated = x.friends()?[&aid].avatar_version.clone();
        inbox.receive(&x, &a.route_id()?, Call::Profile(old, old_proof))?;
        inbox.receive(&x, &c.route_id()?, Call::Profile(c.profile()?, c.proof()?))?;
        let reopened = Store::at(x.0.clone());
        assert_eq!(reopened.friends()?.len(), 1);
        assert_eq!(reopened.friends()?[&aid].avatar_version, updated);
        assert_eq!(reopened.friend_avatar(&aid)?, Some(next));
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn paired_portraits_arrive_and_refresh_in_same_runtime() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("a"));
        let b = Store::at(tmp.path().join("b"));
        // Equal names must not merge distinct identities or select another
        // user's avatar. No Steam dependency / real profile is used here.
        a.rename("Same display")?;
        b.rename("Same display")?;
        let aa = Avatar::from_rgba(&[12; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        let ba = Avatar::from_rgba(&[65; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        a.set_avatar(&aa)?;
        b.set_avatar(&ba)?;
        let routes = MemoryLookup::new();
        let (at, ar) = crate::loopback::open(crate::identity(&a.0)?, routes.clone()).await?;
        let (bt, br) = crate::loopback::open(crate::identity(&b.0)?, routes).await?;
        let (ac, aj) = start_local(a.clone(), at, ar)?;
        let (bc, bj) = start_local(b.clone(), bt, br)?;
        let (aid, bid) = (a.id()?, b.id()?);
        assert_ne!(aid, bid);
        ac.send(Command::Arm(Published {
            code: "ABCD-1234".into(),
            expires: invites::now() + 60,
        }))?;
        wait(|| ac.snapshot().invite.is_some()).await?;
        bc.send(Command::SubmitResolved(a.route_id()?, "ABCD-1234".into()))?;
        wait(|| ac.snapshot().incoming.is_some()).await?;
        assert!(a.friend_avatar(&bid)?.is_none());
        ac.answer(ac.snapshot().incoming.unwrap(), true)?;
        wait(|| {
            a.friend_avatar(&bid).is_ok_and(|v| v.as_ref() == Some(&ba))
                && b.friend_avatar(&aid).is_ok_and(|v| v.as_ref() == Some(&aa))
        })
        .await?;
        let updated = Avatar::from_rgba(&[99; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        b.set_avatar(&updated)?;
        wait(|| {
            a.friend_avatar(&bid)
                .is_ok_and(|v| v.as_ref() == Some(&updated))
        })
        .await?;
        assert_eq!(ac.snapshot().friends.len(), 1);
        drop(bc);
        bj.await??;
        assert_eq!(Store::at(a.0.clone()).friend_avatar(&bid)?, Some(updated));
        drop(ac);
        aj.await??;
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn runtime_controller_observes_both_sides_without_restarting() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("a"));
        let b = Store::at(tmp.path().join("b"));
        a.rename("Alpha")?;
        b.rename("Beta")?;
        let routes = MemoryLookup::new();
        let (at, ar) = crate::loopback::open(crate::identity(&a.0)?, routes.clone()).await?;
        let (bt, br) = crate::loopback::open(crate::identity(&b.0)?, routes).await?;
        let (ac, aj) = start_local(a.clone(), at, ar)?;
        let (bc, bj) = start_local(b.clone(), bt, br)?;
        let (aid, bid) = (a.id()?, b.id()?);
        let (ar, br) = (a.route_id()?, b.route_id()?);
        assert_ne!(aid, ar);
        assert_ne!(bid, br);
        for (host, client, host_id, client_id, route, code) in [
            (&ac, &bc, &aid, &bid, &ar, "ABCD-1234"),
            (&bc, &ac, &bid, &aid, &br, "BCDE-2345"),
        ] {
            host.send(Command::Arm(Published {
                code: code.into(),
                expires: invites::now() + 60,
            }))?;
            wait(|| {
                host.snapshot()
                    .invite
                    .as_ref()
                    .is_some_and(|v| v.code == code)
            })
            .await?;
            client.send(Command::SubmitResolved(route.clone(), code.into()))?;
            wait(|| host.snapshot().incoming.is_some()).await?;
            let req = host.snapshot().incoming.unwrap();
            assert_eq!(&req.id, client_id);
            assert!(host.snapshot().friends.is_empty() && client.snapshot().friends.is_empty());
            host.answer(req, true)?;
            wait(|| {
                host.snapshot().friends.contains_key(client_id)
                    && client.snapshot().friends.contains_key(host_id)
            })
            .await?;
            assert!(host.snapshot().incoming.is_none());
            wait(|| {
                host.snapshot().online.contains(client_id)
                    && client.snapshot().online.contains(host_id)
            })
            .await?;
            host.forget(client_id.clone())?;
            wait(|| host.snapshot().friends.is_empty() && client.snapshot().friends.is_empty())
                .await?;
            assert!(host.snapshot().online.is_empty() && client.snapshot().online.is_empty());
        }
        ac.send(Command::Arm(Published {
            code: "CDEF-3456".into(),
            expires: invites::now() + 60,
        }))?;
        wait(|| {
            ac.snapshot()
                .invite
                .as_ref()
                .is_some_and(|v| v.code == "CDEF-3456")
        })
        .await?;
        bc.send(Command::SubmitResolved(ar.clone(), "CDEF-3456".into()))?;
        wait(|| ac.snapshot().incoming.is_some()).await?;
        ac.answer(ac.snapshot().incoming.unwrap(), true)?;
        wait(|| {
            ac.snapshot().friends.contains_key(&bid) && bc.snapshot().friends.contains_key(&aid)
        })
        .await?;
        bc.set_invisible(true)?;
        wait(|| bc.snapshot().invisible && !ac.snapshot().online.contains(&bid)).await?;
        bc.send_chat(aid.clone(), chat::Payload::Text("Invisible text".into()))?;
        wait(|| ac.chat_history(&bid).is_ok_and(|m| !m.is_empty())).await?;
        assert!(!ac.snapshot().online.contains(&bid));
        ac.send_chat(bid.clone(), chat::Payload::Text("Still invisible".into()))?;
        wait(|| bc.chat_history(&aid).is_ok_and(|m| m.len() >= 2)).await?;
        assert!(!ac.snapshot().online.contains(&bid));
        bc.set_invisible(false)?;
        wait(|| !bc.snapshot().invisible && ac.snapshot().online.contains(&bid)).await?;
        let peer = SecretKey::generate().public().to_string();
        b.set_game_peer("ravenswatch", &peer)?;
        wait(|| {
            ac.snapshot()
                .friends
                .get(&bid)
                .is_some_and(|f| f.game_peers.get("ravenswatch") == Some(&peer))
        })
        .await?;
        drop(ac);
        drop(bc);
        aj.await??;
        bj.await??;
        Ok(())
    }
    #[test]
    fn legacy_peer_can_parse_primary_chat_but_denies_inventory_call() -> Result<()> {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum LegacyCall {
            Chat(serde_json::Value, profile::Proof),
        }
        let tmp = tempfile::tempdir()?;
        let store = Store::at(tmp.path().join("social"));
        let _ = store.id()?;
        let proof = store.proof()?;
        let message = chat::WireMessage {
            id: chat::new_message_id()?,
            created: invites::now(),
            payload: chat::Payload::Text("hello".into()),
        };
        let encoded = serde_json::to_vec(&Call::Chat(message, proof.clone()))?;
        assert!(serde_json::from_slice::<LegacyCall>(&encoded).is_ok());
        let extension = Call::ShareInventory {
            id: chat::new_message_id()?,
            recording_ref: "sample".into(),
            inventory: chat::InventoryTimeline {
                items: vec!["Boots".into()],
                icons: BTreeMap::new(),
                changes: vec![(0, 0, Some(0))],
            },
            proof,
        };
        assert!(serde_json::from_slice::<LegacyCall>(&serde_json::to_vec(&extension)?).is_err());
        // Existing handler maps unknown calls to the existing Denied reply.
        assert!(matches!(
            serde_json::from_slice::<Reply>(&serde_json::to_vec(&Reply::Denied)?)?,
            Reply::Denied
        ));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn range_download_loopback() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("a"));
        let b = Store::at(tmp.path().join("b"));
        a.rename("Sender")?;
        b.rename("Receiver")?;
        let (aid, bid) = (a.id()?, b.id()?);
        let routes = MemoryLookup::new();
        let (at, ar) = crate::loopback::open(crate::identity(&a.0)?, routes.clone()).await?;
        let (bt, br) = crate::loopback::open(crate::identity(&b.0)?, routes.clone()).await?;
        let (ac, aj) = start_local(a.clone(), at, ar)?;
        let (bc, bj) = start_local(b.clone(), bt, br)?;
        ac.send(Command::Arm(Published {
            code: "ABCD-1234".into(),
            expires: invites::now() + 60,
        }))?;
        wait(|| ac.snapshot().invite.is_some()).await?;
        bc.send(Command::SubmitResolved(a.route_id()?, "ABCD-1234".into()))?;
        wait(|| ac.snapshot().incoming.is_some()).await?;
        ac.answer(ac.snapshot().incoming.unwrap(), true)?;
        wait(|| {
            bc.snapshot().friends.contains_key(&aid) && ac.snapshot().friends.contains_key(&bid)
        })
        .await?;
        // Actual bytes remain lazy until explicit View, then are cached.
        let export = tmp.path().join("export");
        fs::create_dir_all(&export)?;
        let source = export.join("recording.bin");
        let bytes = if let Some(path) = std::env::var_os("BUDDY_TEST_MATCH") {
            fs::read(path)?
        } else {
            vec![17u8; chat::WIDE_BYTES * 5 + 13]
        };
        let start = Instant::now();
        fs::write(&source, &bytes)?;
        let card = if let Some(file) = std::env::var_os("BUDDY_TEST_OFFER") {
            // Exercise the real plugin offer, including its inventory extension.
            let mut offer: serde_json::Value = serde_json::from_slice(&fs::read(file)?)?;
            let mut cells = Vec::new();
            for cell in offer["cells"].as_array_mut().context("missing cells")? {
                let png: Option<Vec<u8>> = serde_json::from_value(cell["icon_png"].take())?;
                cells.push(chat::ShareCell {
                    label: serde_json::from_value(cell["label"].take())?,
                    value: serde_json::from_value(cell["value"].take())?,
                    tooltip: cell["tooltip"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    icon_key: None,
                    icon_png_hex: png
                        .map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect()),
                });
            }
            a.chat().stage_share_with_inventory(
                &export,
                &source,
                "dota2".into(),
                serde_json::from_value(offer["format"].take())?,
                serde_json::from_value(offer["title"].take())?,
                serde_json::from_value(offer["stats"].take())?,
                cells,
                serde_json::from_value(offer["accent"].take())?,
                serde_json::from_value(offer["series"].take())?,
                serde_json::from_value(offer["inventory"].take())?,
            )?
        } else {
            a.chat().stage_share_with_inventory(
                &export,
                &source,
                "ravenswatch".into(),
                "native".into(),
                "Test recording".into(),
                vec![],
                vec![],
                None,
                vec![chat::ShareSeries {
                    label: "GPM".into(),
                    unit: "gold/min".into(),
                    points: vec![(0, 100), (5000, 200)],
                }],
                Some(chat::InventoryTimeline {
                    items: vec!["Boots".into()],
                    icons: BTreeMap::new(),
                    changes: vec![(0, 0, Some(0))],
                }),
            )?
        };
        eprintln!(
            "complete card JSON {} bytes",
            serde_json::to_vec(&card)?.len()
        );
        eprintln!("stage {:?} {}", start.elapsed(), bytes.len());
        let start = Instant::now();
        ac.send_chat(bid.clone(), chat::Payload::Share(card.clone()))?;
        wait(|| {
            bc.chat_history(&aid).is_ok_and(|v| {
                v.iter()
                    .any(|m| m.payload == chat::Payload::Share(card.clone()))
            })
        })
        .await?;
        assert!(b.chat().cached_share(&aid, &card, true)?.is_none());
        eprintln!("card {:?}", start.elapsed());
        // A missing grant must terminate the request without poisoning the subsequent View.
        let mut wrong = card.clone();
        wrong.recording_ref = "0123456789abcdef0123456789abcdef".into();
        bc.download_share(aid.clone(), wrong)?;
        assert!(downloaded(&bc).await.is_err());
        let progress = Arc::new(std::sync::atomic::AtomicU8::new(0));
        bc.download_tracked(aid.clone(), card.clone(), progress.clone())?;
        let start = Instant::now();
        let (got, path) = downloaded(&bc).await?;
        eprintln!("download {:?}", start.elapsed());
        assert_eq!(progress.load(std::sync::atomic::Ordering::Relaxed), 99);
        assert_eq!(got, card);
        assert_eq!(fs::read(&path)?, bytes);
        drop(ac);
        aj.await??;
        // Sender is closed; repeated View can only succeed locally.
        bc.download_share(aid.clone(), card.clone())?;
        let start = Instant::now();
        let (_, again) = downloaded(&bc).await?;
        eprintln!("cache {:?}", start.elapsed());
        assert_eq!(again, path);
        // No cache for this ref. The disconnected sender must yield a terminal error.
        let mut offline = card.clone();
        offline.recording_ref = "fedcba9876543210fedcba9876543210".into();
        bc.download_share(aid.clone(), offline)?;
        let start = Instant::now();
        timeout(Duration::from_secs(26), async {
            loop {
                if let Some(result) = bc.take_downloaded_share() {
                    assert!(result.is_err());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        eprintln!("offline terminal {:?}", start.elapsed());
        bc.download_share(aid.clone(), card)?;
        assert_eq!(downloaded(&bc).await?.1, path);
        drop(bc);
        bj.await??;
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn friend_profile_survives_private_handoff_and_chat() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("a"));
        let a2 = Store::at(tmp.path().join("a2"));
        let b = Store::at(tmp.path().join("b"));
        a.rename("Shared Profile")?;
        b.rename("Friend")?;
        let (ad, ad2) = (
            SecretKey::generate().public().to_string(),
            SecretKey::generate().public().to_string(),
        );
        a.bind_device(&ad)?;
        a2.bind_device(&ad2)?;
        let (aid, bid) = (a.id()?, b.id()?);
        let routes = MemoryLookup::new();
        let (at, ar) = crate::loopback::open(crate::identity(&a.0)?, routes.clone()).await?;
        let (bt, br) = crate::loopback::open(crate::identity(&b.0)?, routes.clone()).await?;
        let (a2t, a2r) = crate::loopback::open(crate::identity(&a2.0)?, routes).await?;
        let (ac, aj) = start_local(a.clone(), at, ar)?;
        let (bc, bj) = start_local(b.clone(), bt, br)?;
        let (a2c, a2j) = start_local(a2.clone(), a2t, a2r)?;
        ac.send(Command::Arm(Published {
            code: "ABCD-1234".into(),
            expires: invites::now() + 60,
        }))?;
        wait(|| ac.snapshot().invite.is_some()).await?;
        bc.send(Command::SubmitResolved(a.route_id()?, "ABCD-1234".into()))?;
        wait(|| ac.snapshot().incoming.is_some()).await?;
        ac.answer(ac.snapshot().incoming.unwrap(), true)?;
        wait(|| {
            bc.snapshot().friends.contains_key(&aid) && ac.snapshot().friends.contains_key(&bid)
        })
        .await?;
        ac.send_chat(bid.clone(), chat::Payload::Text("Before handoff".into()))?;
        wait(|| {
            ac.chat_history(&bid)
                .is_ok_and(|v| v.iter().any(|m| m.delivered))
        })
        .await?;
        let bundle = a.private_call(&ad2, profile::Call::Join(a2.private_member()?))?;
        a2.private_accept(&ad, &ad2, &bundle, true)?;
        wait(|| a2c.snapshot().friends.contains_key(&bid) && !a2c.snapshot().authoritative).await?;
        assert_eq!(a2.id()?, aid);
        assert_eq!(a2.name(), "Shared Profile");
        assert!(
            a2c.chat_history(&bid)?
                .iter()
                .any(|m| m.payload == chat::Payload::Text("Before handoff".into()) && m.delivered)
        );

        let handoff = a.private_call(&ad2, profile::Call::Remove(ad.clone()))?;
        a2.private_accept(&ad, &ad2, &handoff, false)?;
        wait(|| {
            a2c.snapshot().authoritative
                && !ac.snapshot().authoritative
                && ac.snapshot().friends.is_empty()
        })
        .await?;
        let route = a2.route_id()?;
        wait(|| b.route(&aid).is_ok_and(|r| r == route)).await?;
        assert_eq!(bc.snapshot().friends.len(), 1);
        assert_eq!(bc.snapshot().friends[&aid].name, "Shared Profile");
        a2c.send_chat(
            bid.clone(),
            chat::Payload::Text("Hello from successor".into()),
        )?;
        wait(|| {
            bc.chat_history(&aid).is_ok_and(|v| {
                v.iter()
                    .any(|m| m.payload == chat::Payload::Text("Hello from successor".into()))
            })
        })
        .await?;
        wait(|| {
            a2c.chat_history(&bid)
                .is_ok_and(|v| v.iter().any(|m| m.delivered))
        })
        .await?;
        // The old device's credential cannot authenticate as the current profile.
        assert!(
            ac.send_chat(bid.clone(), chat::Payload::Text("revoked".into()))
                .is_err()
        );
        assert!(a.private_call(&ad, profile::Call::Sync).is_err());
        // Actual bytes remain lazy until explicit View, then are cached.
        let export = tmp.path().join("export");
        fs::create_dir_all(&export)?;
        let source = export.join("recording.bin");
        let bytes = vec![17u8; chat::WIDE_BYTES * 5 + 13];
        fs::write(&source, &bytes)?;
        let card = a2.chat().stage_share_with_inventory(
            &export,
            &source,
            "ravenswatch".into(),
            "native".into(),
            "Test recording".into(),
            vec![],
            vec![],
            None,
            vec![chat::ShareSeries {
                label: "GPM".into(),
                unit: "gold/min".into(),
                points: vec![(0, 100), (5000, 200)],
            }],
            Some(chat::InventoryTimeline {
                items: vec!["Boots".into()],
                icons: BTreeMap::new(),
                changes: vec![(0, 0, Some(0))],
            }),
        )?;
        a2c.send_chat(bid.clone(), chat::Payload::Share(card.clone()))?;
        wait(|| {
            bc.chat_history(&aid).is_ok_and(|v| {
                v.iter()
                    .any(|m| m.payload == chat::Payload::Share(card.clone()))
            })
        })
        .await?;
        assert!(b.chat().cached_share(&aid, &card, true)?.is_none());
        bc.download_share(aid.clone(), card.clone())?;
        let (got, path) = downloaded(&bc).await?;
        assert_eq!(got, card);
        assert_eq!(fs::read(&path)?, bytes);
        drop(a2c);
        a2j.await??;
        // Sender is closed; repeated View can only succeed locally.
        bc.download_share(aid.clone(), card.clone())?;
        let (_, again) = downloaded(&bc).await?;
        assert_eq!(again, path);
        drop(ac);
        drop(bc);
        aj.await??;
        bj.await??;
        Ok(())
    }
    async fn downloaded(c: &Controller) -> Result<(chat::ShareCard, PathBuf)> {
        timeout(Duration::from_secs(20), async {
            loop {
                if let Some(done) = c.take_downloaded_share() {
                    return done.map_err(anyhow::Error::msg);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?
    }
    fn start_local(
        store: Store,
        net: Transport,
        incoming: mpsc::Receiver<crate::IncomingRequest>,
    ) -> Result<(Controller, tokio::task::JoinHandle<Result<()>>)> {
        let (tx, commands) = mpsc::channel(16);
        let state = Arc::new(Mutex::new(Snapshot {
            local_id: store.id()?,
            ..Default::default()
        }));
        let downloaded = Arc::new(Mutex::new(std::collections::VecDeque::new()));
        let job = tokio::spawn(run(
            store.clone(),
            net,
            incoming,
            commands,
            state.clone(),
            downloaded.clone(),
            None,
        ));
        Ok((
            Controller {
                worker: None,
                store,
                downloaded,
                tx,
                state,
            },
            job,
        ))
    }
    async fn wait(pred: impl Fn() -> bool) -> Result<()> {
        timeout(Duration::from_secs(15), async {
            while !pred() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        Ok(())
    }
    #[test]
    fn decline_busy_lost_ack_and_route_forgery() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let s = Store::at(tmp.path().join("s"));
        let a = Store::at(tmp.path().join("a"));
        let b = Store::at(tmp.path().join("b"));
        let ar = a.route_id()?;
        let br = b.route_id()?;
        let aid = a.id()?;
        let mut inbox = Inbox::new();
        inbox.arm(Published {
            code: "ABCD-1234".into(),
            expires: invites::now() + 60,
        });
        let call = || Call::Request {
            code: "ABCD-1234".into(),
            name: "Guest".into(),
            proof: a.proof().unwrap(),
        };
        assert!(matches!(inbox.receive(&s, &ar, call())?, Reply::Waiting));
        assert!(inbox.receive(&s, &br, call()).is_err());
        assert!(matches!(
            inbox.receive(
                &s,
                &br,
                Call::Request {
                    code: "ABCD-1234".into(),
                    name: "Other".into(),
                    proof: b.proof()?
                }
            )?,
            Reply::Busy
        ));
        let req = inbox.pending.clone().unwrap();
        let mut stale = req.clone();
        stale.code = "ZZZZ-9999".into();
        assert!(inbox.answer(&s, &stale, true).is_err());
        inbox.answer(&s, &req, false)?;
        assert!(matches!(inbox.receive(&s, &ar, call())?, Reply::Declined));
        assert!(s.friends()?.is_empty());
        inbox.arm(Published {
            code: "ABCD-1234".into(),
            expires: invites::now() + 60,
        });
        assert!(matches!(inbox.receive(&s, &ar, call())?, Reply::Waiting));
        inbox.answer(&s, &inbox.pending.clone().unwrap(), true)?;
        inbox.arm(Published {
            code: "BCDE-2345".into(),
            expires: invites::now() + 60,
        });
        assert!(matches!(
            inbox.receive(&s, &ar, call())?,
            Reply::Accepted(..)
        ));
        assert!(s.friends()?.contains_key(&aid));
        assert!(matches!(
            inbox.receive(&s, &br, Call::Profile(b.profile()?, b.proof()?))?,
            Reply::Denied
        ));
        Ok(())
    }
    include!("social/demo_chat_preview.rs");
}
