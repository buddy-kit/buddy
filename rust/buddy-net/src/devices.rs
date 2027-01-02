//! One local device per OS user. Recording and editor grants stay per protocol.
use super::{Access, Replica, ids};
use crate::{KEY_FILE, canonical_id, device_identity::normalize};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct DeviceStore(pub(super) PathBuf);

fn put(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("Missing parent")?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

impl DeviceStore {
    pub fn current() -> Result<Self> {
        let project = directories::ProjectDirs::from("io", "Buddy", "Buddy")
            .context("No Buddy data directory")?;
        Ok(Self::at(
            project.data_local_dir().join("platform-v1/devices"),
        ))
    }

    /// Use a separate root for portable installations and tests.
    pub fn at(root: PathBuf) -> Self {
        Self(root)
    }

    pub(super) fn lock(&self) -> Result<fs::File> {
        fs::create_dir_all(&self.0)?;
        let file = fs::File::options()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(self.0.join("registry.lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn game(&self, protocol: &[u8]) -> PathBuf {
        self.0
            .join("games")
            .join(blake3::hash(protocol).to_hex().as_str())
    }

    fn games(&self) -> Result<Vec<PathBuf>> {
        let dir = self.0.join("games");
        ensure!(!dir.is_symlink(), "Invalid game directory");
        if !dir.try_exists()? {
            return Ok(vec![]);
        }
        let mut games = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                games.push(entry.path());
            }
        }
        Ok(games)
    }

    pub fn id(&self) -> Result<String> {
        let _lock = self.lock()?;
        Ok(crate::identity(&self.0)?.public().to_string())
    }

    pub fn name(&self) -> String {
        fs::read_to_string(self.0.join("device-name.txt"))
            .ok()
            .and_then(|s| normalize(&s).ok())
            .unwrap_or_else(crate::device_identity::default_name)
    }

    pub fn rename(&self, name: &str) -> Result<()> {
        let _lock = self.lock()?;
        put(&self.0.join("device-name.txt"), normalize(name)?.as_bytes())
    }

    /// Local labels never change the name advertised by another device.
    pub fn alias(&self, id: &str) -> Option<String> {
        normalize(&fs::read_to_string(self.0.join("aliases").join(canonical_id(id).ok()?)).ok()?)
            .ok()
    }

    pub fn set_alias(&self, id: &str, name: &str) -> Result<()> {
        let id = canonical_id(id)?;
        let _lock = self.lock()?;
        ensure!(
            self.trusted_devices()?.contains(&id),
            "Device is no longer paired"
        );
        let path = self.0.join("aliases").join(id);
        if name.trim().is_empty() {
            remove(&path)
        } else {
            put(&path, normalize(name)?.as_bytes())
        }
    }

    /// Cache display metadata from an existing authenticated presence probe.
    /// No grant, address or game settings are stored in this hint.
    pub fn observe_device(&self, id: &str, kind: &str) -> Result<()> {
        let id = canonical_id(id)?;
        ensure!(
            !kind.is_empty()
                && kind.len() <= 40
                && kind.bytes().all(|c| c.is_ascii_lowercase() || c == b'_'),
            "Invalid device type"
        );
        let _lock = self.lock()?;
        ensure!(
            self.trusted_devices()?.contains(&id),
            "Device is no longer paired"
        );
        let path = self.0.join("observed").join(id);
        if path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 40)
            && let Ok(previous) = fs::read_to_string(&path)
            && (previous == kind || kind == "unknown")
        {
            fs::File::options()
                .write(true)
                .open(path)?
                .set_modified(std::time::SystemTime::now())?;
            return Ok(());
        }
        put(&path, kind.as_bytes())
    }

    pub fn observed_device(&self, id: &str) -> Option<(String, std::time::Duration)> {
        let path = self.0.join("observed").join(canonical_id(id).ok()?);
        let info = path.symlink_metadata().ok()?;
        if !info.is_file() || info.len() > 40 {
            return None;
        }
        Some((
            fs::read_to_string(path).ok()?,
            info.modified().ok()?.elapsed().ok()?,
        ))
    }

    fn avatar_trusted_unlocked(&self) -> Result<BTreeSet<String>> {
        let mut trusted = self.trusted_devices()?;
        let generations = self.generations()?;
        // A persistent revocation wins even if an interrupted legacy cleanup
        // leaves a stale per-game pair file behind.
        trusted.retain(|id| !generations.get(id).is_some_and(|(_, removed)| *removed));
        Ok(trusted)
    }
    pub(crate) fn avatar_trusted_devices(&self) -> Result<BTreeSet<String>> {
        let _lock = self.lock()?;
        self.avatar_trusted_unlocked()
    }
    pub(crate) fn with_trusted_avatar_peer<T>(
        &self,
        peer: &str,
        f: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let id = canonical_id(peer)?;
        let _lock = self.lock()?;
        ensure!(
            self.avatar_trusted_unlocked()?.contains(&id),
            "Device is not trusted"
        );
        f()
    }
    #[cfg(test)]
    pub(crate) fn test_avatar_confirm_device(&self, peer: &str) -> Result<()> {
        let id = canonical_id(peer)?;
        let _lock = self.lock()?;
        self.transition(&id, false)?;
        put(&self.0.join("trusted").join(id), b"")
    }
    /// Local requests and directional sharing alone never establish device trust.
    pub(super) fn trust_personal(&self, raw: &str, name: Option<&str>) -> Result<()> {
        let id = canonical_id(raw)?;
        ensure!(id != self.id()?, "Cannot pair with yourself");
        let _lock = self.lock()?;
        self.transition(&id, false)?;
        put(&self.0.join("trusted").join(&id), b"")?;
        if let Some(name) = name {
            let _ = put(&self.0.join("names").join(&id), normalize(name)?.as_bytes());
        }
        Ok(())
    }

    /// Local requests and directional sharing alone never establish device trust.
    pub fn trusted_devices(&self) -> Result<BTreeSet<String>> {
        let dir = self.0.join("trusted");
        ensure!(!dir.is_symlink(), "Invalid trust directory");
        let mut trusted = ids(&dir);
        // Older workers confirmed pairs after registry adoption without indexing them.
        for game in self.games()? {
            let pair = game.join("pair");
            if pair.is_symlink()
                || !game
                    .join("initialized")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file())
            {
                continue;
            }
            for id in ids(&pair) {
                let grant = pair.join(&id);
                if !trusted.contains(&id)
                    && grant
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file() && m.len() == 1)
                    && fs::read(grant).is_ok_and(|v| matches!(v.as_slice(), b"1" | b"W"))
                {
                    trusted.insert(id);
                }
            }
        }
        Ok(trusted)
    }

    /// Initialize a shared display name without overwriting a later user rename.
    pub fn adopt_name(&self, name: &str) -> Result<()> {
        let _lock = self.lock()?;
        let path = self.0.join("device-name.txt");
        if !path.try_exists()? {
            put(&path, normalize(name)?.as_bytes())?;
        }
        Ok(())
    }

    /// Revoke this device across opted-in games, without deleting their archives.
    pub fn forget(&self, id: &str) -> Result<()> {
        let id = canonical_id(id)?;
        let _lock = self.lock()?;
        self.transition(&id, true)?;
        self.remove_grants(&id)
    }
    fn remove_grants(&self, id: &str) -> Result<()> {
        remove(&self.0.join("trusted").join(id))?;
        for game in self.games()? {
            for mode in ["pair", "share", "follow"] {
                remove(&game.join(mode).join(&id))?;
            }
        }
        remove(&self.0.join("aliases").join(id))?;
        remove(&self.0.join("observed").join(id))?;
        remove(&self.0.join("names").join(id))
    }

    fn adopt(&self, legacy: &Path, game: &Path) -> Result<()> {
        let done = game.join("initialized");
        if done.try_exists()? {
            ensure!(
                self.0.join(KEY_FILE).try_exists()?,
                "Buddy device identity missing"
            );
            return Ok(());
        }
        let _lock = self.lock()?;
        if done.try_exists()? {
            ensure!(
                self.0.join(KEY_FILE).try_exists()?,
                "Buddy device identity missing"
            );
            return Ok(());
        }
        let old = legacy.join(KEY_FILE);
        let key = self.0.join(KEY_FILE);
        if old.try_exists()? {
            ensure!(old.symlink_metadata()?.is_file(), "Invalid legacy identity");
            let secret = crate::read_identity(&old)?;
            if !key.try_exists()? {
                put(&key, &secret.to_bytes())?;
            }
            ensure!(
                secret.public() == crate::read_identity(&key)?.public(),
                "Different Buddy identity already exists. Legacy grants were not imported."
            );
        }
        let _ = crate::identity(&self.0)?;
        ensure!(
            old.try_exists()?
                || (ids(&legacy.join("pair")).is_empty() && ids(&legacy.join("share")).is_empty()),
            "Cannot migrate grants without their original identity"
        );
        for mode in ["pair", "follow", "share", "names"] {
            let from = legacy.join(mode);
            ensure!(!from.is_symlink(), "Linked device grants");
            for id in ids(&from) {
                let bytes = fs::read(from.join(&id))?;
                let dest = if mode == "names" {
                    normalize(std::str::from_utf8(&bytes)?)?;
                    self.0.join(mode).join(&id)
                } else {
                    ensure!(
                        bytes.is_empty()
                            || (mode == "pair" && matches!(bytes.as_slice(), b"1" | b"W")),
                        "Invalid legacy grant"
                    );
                    game.join(mode).join(&id)
                };
                if mode == "pair" && matches!(bytes.as_slice(), b"1" | b"W") {
                    put(&self.0.join("trusted").join(&id), b"")?;
                }
                if !dest.try_exists()? {
                    put(&dest, &bytes)?;
                }
            }
        }
        put(&done, b"1")
    }
}

impl Replica {
    /// Adopt this plugin's previous identity once. The existing constructor
    /// keeps private storage for plugins that have not opted in.
    pub fn with_devices(mut self, store: DeviceStore) -> Result<Self> {
        let game = store.game(self.library.protocol);
        store.adopt(&self.dir, &game)?;
        self.dir = game;
        self.devices = Some(store);
        Ok(self)
    }

    pub(super) fn shared_profile(&self) -> Option<crate::social::Store> {
        self.devices
            .as_ref()
            .and_then(|s| crate::social::Store::from_devices(&s.0))
    }
    pub(super) fn network_dir(&self) -> &Path {
        self.devices.as_ref().map_or(&self.dir, |s| &s.0)
    }

    /// A one-code approval grants device trust plus this game's recording access.
    pub(super) fn approved_pair(&self, raw: &str) -> Result<()> {
        let id = canonical_id(raw)?;
        ensure!(id != self.id()?, "Cannot pair this device with itself");
        let _lock = self.devices.as_ref().map(DeviceStore::lock).transpose()?;
        if let Some(store) = &self.devices {
            store.transition(&id, false)?;
            put(&store.0.join("trusted").join(&id), b"")?;
        }
        self.set_scoped(&id, Access::Pair)
    }

    pub fn trusted_devices(&self) -> Result<BTreeSet<String>> {
        match &self.devices {
            Some(store) => store.trusted_devices(),
            None => Ok(self.confirmed_pairs()),
        }
    }

    pub fn forget_device(&self, id: &str) -> Result<()> {
        match &self.devices {
            Some(store) => store.forget(id),
            None => self.set(id, Access::Forget),
        }
    }

    /// Call only after explicit consent to share this game's data here.
    pub fn enable_trusted(&self, id: &str) -> Result<()> {
        let store = self.devices.as_ref().context("No shared device registry")?;
        let _lock = store.lock()?;
        let id = canonical_id(id)?;
        ensure!(
            id != self.id()? && store.trusted_devices()?.contains(&id),
            "Device is no longer trusted"
        );
        self.set_scoped(&id, Access::Pair)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recordings::Library;
    fn game(root: &Path, protocol: &'static [u8]) -> Replica {
        Replica::new(
            root.join("legacy"),
            Library {
                protocol,
                originals: root.join("runs"),
                cache: root.join("cache"),
                accept: |_| false,
                validate: |_| Ok(()),
                live: None,
            },
        )
    }

    #[test]
    fn display_hints_and_nicknames_follow_trust() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = DeviceStore::at(dir.path().join("devices"));
        let peer = iroh::SecretKey::generate().public().to_string();
        assert!(store.set_alias(&peer, "Desk").is_err());
        assert!(store.observe_device(&peer, "steam_desktop").is_err());
        put(&store.0.join("trusted").join(&peer), b"")?;
        store.set_alias(&peer, "Desk")?;
        store.observe_device(&peer, "steam_desktop")?;
        store.observe_device(&peer, "unknown")?;
        assert_eq!(store.observed_device(&peer).unwrap().0, "steam_desktop");
        assert_eq!(store.alias(&peer).as_deref(), Some("Desk"));
        store.forget(&peer)?;
        assert_eq!(store.alias(&peer), None);
        assert!(store.observed_device(&peer).is_none());
        Ok(())
    }

    #[test]
    fn migrate_once_share_identity_and_keep_grants_per_game() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = DeviceStore::at(tmp.path().join("platform"));
        let legacy = game(&tmp.path().join("one"), b"first");
        let id = legacy.id()?;
        let peer = iroh::SecretKey::generate().public().to_string();
        let other = iroh::SecretKey::generate().public().to_string();
        legacy.set(&peer, Access::Pair)?;
        legacy.set(&other, Access::Follow)?;
        fs::write(legacy.dir.join("pair").join(&peer), b"W")?;
        legacy.remember(&peer, "Console")?;
        let a = legacy.clone().with_devices(store.clone())?;
        let b = game(&tmp.path().join("two"), b"second").with_devices(store.clone())?;
        assert_eq!(a.id()?, id);
        assert_eq!(b.id()?, id);
        assert!(a.settings_editors().contains(&peer));
        assert!(a.followed().contains(&other));
        assert_eq!(b.device_name(&peer).as_deref(), Some("Console"));
        assert!(!b.configured());
        assert!(!b.readers().contains(&peer));
        assert!(b.enable_trusted(&other).is_err());
        assert_eq!(store.trusted_devices()?, BTreeSet::from([peer.clone()]));
        b.enable_trusted(&peer)?;
        assert!(b.paired().contains(&peer));
        assert!(!b.confirmed_pairs().contains(&peer));
        assert!(!b.settings_editors().contains(&peer));
        let lock = a.lock()?;
        lock.try_lock()?;
        assert!(b.lock()?.try_lock().is_err());
        store.rename("Desk.2")?;
        store.adopt_name("Previous")?;
        assert_eq!(store.name(), "Desk.2");
        b.set(&peer, Access::Forget)?;
        assert!(a.settings_editors().contains(&peer));
        b.enable_trusted(&peer)?;
        a.forget_device(&peer)?;
        assert!(!b.configured());
        assert!(b.enable_trusted(&peer).is_err());
        assert!(b.device_name(&peer).is_none());
        let again = legacy.with_devices(store)?;
        assert!(again.paired().is_empty());
        assert!(again.trusted_devices()?.is_empty());
        assert!(again.followed().contains(&other));
        Ok(())
    }

    #[test]
    fn discover_confirmed_pairs_missing_from_the_shared_index() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = DeviceStore::at(tmp.path().join("platform"));
        let first = game(tmp.path(), b"first").with_devices(store.clone())?;
        let second = game(tmp.path(), b"second").with_devices(store.clone())?;
        let new_id = || iroh::SecretKey::generate().public().to_string();
        let peer = new_id();
        let pending = new_id();
        let invalid = new_id();
        first.set(&peer, Access::Pair)?;
        first.set(&pending, Access::Pair)?;
        first.set(&invalid, Access::Pair)?;
        first.set(&new_id(), Access::Share)?;
        first.set(&new_id(), Access::Follow)?;
        first.remember(&pending, "Unconfirmed")?;
        first.remember(&peer, "Deck")?;
        fs::write(first.dir.join("pair").join(&invalid), b"x")?;
        assert!(second.trusted_devices()?.is_empty());
        assert!(second.enable_trusted(&pending).is_err());
        let grant = first.dir.join("pair").join(&peer);
        for marker in [b"1", b"W"] {
            fs::write(&grant, marker)?;
            assert_eq!(second.trusted_devices()?, BTreeSet::from([peer.clone()]));
            assert_eq!(second.device_name(&peer).as_deref(), Some("Deck"));
            assert!(!second.configured());
            assert!(!store.0.join("trusted").join(&peer).exists());
        }
        first.set(&peer, Access::Forget)?;
        assert!(second.trusted_devices()?.is_empty());
        assert!(second.enable_trusted(&peer).is_err());
        first.set(&peer, Access::Pair)?;
        fs::write(&grant, b"W")?;
        second.enable_trusted(&peer)?;
        assert!(second.paired().contains(&peer));
        assert!(second.settings_editors().is_empty());
        second.forget_device(&peer)?;
        assert!(!first.paired().contains(&peer));
        assert!(second.trusted_devices()?.is_empty());
        Ok(())
    }

    #[test]
    fn conflicting_existing_identity_cannot_transfer_access() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = DeviceStore::at(tmp.path().join("platform"));
        let id = store.id()?;
        let legacy = game(tmp.path(), b"other");
        assert_ne!(id, legacy.id()?);
        assert!(legacy.with_devices(store.clone()).is_err());
        assert_eq!(id, store.id()?);
        Ok(())
    }
}

type Membership = std::collections::BTreeMap<String, (u64, bool)>;

impl DeviceStore {
    fn generations(&self) -> Result<Membership> {
        match fs::read(self.0.join("membership.json")) {
            Ok(raw) => Ok(serde_json::from_slice(&raw)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Membership::new()),
            Err(e) => Err(e.into()),
        }
    }

    // A missing grant file must never count as a vote to drop a device.
    pub(super) fn retention_members(&self) -> Result<BTreeSet<String>> {
        let mut members = self.trusted_devices()?;
        for (id, (_, removed)) in self.generations()? {
            if !removed {
                members.insert(canonical_id(&id)?);
            }
        }
        Ok(members)
    }

    pub(super) fn membership(&self) -> Result<Membership> {
        let _guard = self.lock()?;
        let mut members = self.generations()?;
        for peer in self.trusted_devices()? {
            members.entry(peer).or_insert((0, false));
        }
        Ok(members)
    }

    fn transition(&self, id: &str, removed: bool) -> Result<()> {
        let mut m = self.generations()?;
        let value = m.entry(id.to_owned()).or_default();
        if value.1 != removed {
            *value = (
                value.0.checked_add(1).context("Membership overflow")?,
                removed,
            );
            put(&self.0.join("membership.json"), &serde_json::to_vec(&m)?)?;
        }
        Ok(())
    }

    // Caller holds the registry lock. Concurrent removal wins over addition.
    pub(super) fn merge_members(
        &self,
        local: &str,
        source: &str,
        incoming: Membership,
    ) -> Result<()> {
        let mut known = self.generations()?;
        let trusted = self.trusted_devices()?;
        let mut changed = false;
        for (id, event) in incoming {
            if id == local || id == source || known.get(&id).is_some_and(|old| *old >= event) {
                continue;
            }
            ensure!(
                known.len() < 128 || known.contains_key(&id),
                "Personal device limit"
            );
            if event.1 {
                self.remove_grants(&id)?;
            } else if !trusted.contains(&id) {
                put(&self.0.join("trusted").join(&id), b"")?;
            }
            known.insert(id, event);
            changed = true;
        }
        if changed {
            put(
                &self.0.join("membership.json"),
                &serde_json::to_vec(&known)?,
            )?;
        }
        Ok(())
    }
}
