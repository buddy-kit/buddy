//! Private group discovery runs only on mutually trusted device transports.
//! The public social protocol never receives a device ID, key or library grant.
use super::{Access, Replica, Transport, canonical_id};
use crate::social::{AvatarVersion, Directory, SharedAvatar};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(super) const PREFIX: &[u8] = b"buddy-personal/1:";
pub(super) const AVATAR_PREFIX: &[u8] = b"buddy-personal-avatar/1:";
#[derive(Serialize, Deserialize)]
struct Exchange {
    members: BTreeMap<String, (u64, bool)>,
    directory: Directory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_kind: Option<String>,
    #[serde(default)]
    avatar_sync: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    avatar_version: Option<AvatarVersion>,
}

impl Replica {
    /// Opt in only for games that grant all personal devices equal access.
    pub fn with_personal_devices(mut self) -> Self {
        self.personal = self.devices.is_some();
        self
    }

    /// Override the desktop worker's display hint for a headless host.
    pub fn with_device_kind(mut self, kind: &'static str) -> Self {
        self.local_kind = Some(kind);
        self
    }

    fn personal_snapshot(&self) -> Result<Vec<u8>> {
        let social = self.shared_profile().context("No shared profile")?;
        let devices = self.devices.as_ref().context("No registry")?;
        let members = devices.membership()?;
        let directory = social.directory()?;
        let mut exchange = Exchange {
            members,
            directory,
            device_kind: self
                .local_kind
                .map(str::to_owned)
                .or_else(|| std::env::var("BUDDY_DEVICE_KIND").ok()),
            avatar_sync: true,
            avatar_version: social
                .shared_avatar()
                .ok()
                .flatten()
                .map(|state| state.version),
        };
        let mut bytes = serde_json::to_vec(&exchange)?;
        if bytes.len() + PREFIX.len() > crate::MAX_BYTES {
            exchange.directory.history = None;
            bytes = serde_json::to_vec(&exchange)?;
        }
        ensure!(
            bytes.len() + PREFIX.len() <= crate::MAX_BYTES,
            "Personal roster too large"
        );
        Ok(bytes)
    }

    fn import_personal(&self, peer: &str, data: &[u8]) -> Result<(bool, Option<AvatarVersion>)> {
        ensure!(
            self.personal && data.len() <= crate::MAX_BYTES,
            "Invalid personal exchange"
        );
        let devices = self.devices.as_ref().context("Missing devices")?;
        let group: Exchange = serde_json::from_slice(data)?;
        let local = self.id()?;
        let lock = devices.lock()?;
        ensure!(devices.trusted_devices()?.contains(peer), "Unknown device");
        ensure!(
            group
                .members
                .get(&local)
                .is_some_and(|(_, removed)| !removed),
            "Trust is not mutual"
        );
        ensure!(group.members.len() <= 128, "Too many members");
        for id in group.members.keys() {
            ensure!(canonical_id(id)? == *id, "Invalid member");
        }
        devices.merge_members(&local, peer, group.members)?;
        let trusted = devices.trusted_devices()?;
        for id in &trusted {
            if !self.paired().contains(id) {
                self.set_scoped(id, Access::Pair)?;
            }
        }
        self.shared_profile()
            .context("Missing profile")?
            .merge_directory(peer, group.directory, &trusted)?;
        drop(lock);
        // Only the authenticated sender is live. Roster entries may be offline.
        let kind = group.device_kind.as_deref().unwrap_or("unknown");
        if !devices
            .observed_device(peer)
            .is_some_and(|(previous, age)| {
                (previous == kind || kind == "unknown") && age.as_secs() < 5
            })
        {
            let _ = devices.observe_device(peer, kind);
        }
        Ok((group.avatar_sync, group.avatar_version))
    }

    /// Separate bounded portrait exchange only when the advertised version
    /// differs. Never enlarge the already limited roster packet by 8 KiB.
    fn avatar_peer(&self, peer: &str) -> Result<crate::social::Store> {
        let devices = self.devices.as_ref().context("Missing devices")?;
        ensure!(devices.trusted_devices()?.contains(peer), "Unknown device");
        let store = self.shared_profile().context("Missing profile")?;
        if !self.personal {
            // For old single-authority profile adapters, a device must also
            // be enrolled in the existing signed private membership.
            ensure!(
                store.has_private_member(peer)? && store.has_private_member(&self.id()?)?,
                "Device not in profile"
            );
        }
        Ok(store)
    }
    fn import_personal_avatar(&self, peer: &str, data: &[u8]) -> Result<()> {
        ensure!(
            data.len() <= crate::MAX_BYTES,
            "Invalid personal avatar exchange"
        );
        let devices = self.devices.as_ref().context("Missing devices")?;
        let _lock = devices.lock()?;
        let store = self.avatar_peer(peer)?;
        let incoming: Option<SharedAvatar> = serde_json::from_slice(data)?;
        store.merge_shared_avatar(incoming)
    }
    pub(super) fn personal_avatar_response(&self, peer: &str, data: &[u8]) -> Result<Vec<u8>> {
        self.import_personal_avatar(peer, data)?;
        let devices = self.devices.as_ref().context("Missing devices")?;
        let _lock = devices.lock()?;
        Ok(serde_json::to_vec(
            &self.avatar_peer(peer)?.shared_avatar()?,
        )?)
    }
    pub(super) async fn sync_personal_avatar(
        &self,
        net: &Transport,
        peer: &str,
        remote: Option<AvatarVersion>,
    ) -> Result<()> {
        let local = self
            .shared_profile()
            .context("Missing profile")?
            .shared_avatar()?;
        if local.as_ref().map(|state| &state.version) == remote.as_ref() {
            return Ok(());
        }
        let bytes = [AVATAR_PREFIX, &serde_json::to_vec(&local)?].concat();
        let reply =
            tokio::time::timeout(std::time::Duration::from_secs(5), net.request(peer, bytes))
                .await??;
        self.import_personal_avatar(peer, &reply)
    }

    pub(super) fn personal_response(&self, peer: &str, data: &[u8]) -> Result<Vec<u8>> {
        self.import_personal(peer, data)?;
        self.personal_snapshot()
    }

    pub(super) async fn personal_tick(&self, net: &Transport) -> Result<()> {
        let peers = self.trusted_devices()?;
        if peers.is_empty() {
            return Ok(());
        }
        let snapshot = self.personal_snapshot()?;
        let mut jobs = tokio::task::JoinSet::new();
        for id in peers {
            let net = net.clone();
            let bytes = [PREFIX, &snapshot].concat();
            jobs.spawn(async move {
                let response = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    net.request(&id, bytes),
                )
                .await;
                (id, response)
            });
        }
        while let Some(result) = jobs.join_next().await {
            if let Ok((id, Ok(Ok(bytes)))) = result {
                if let Ok((true, remote)) = self.import_personal(&id, &bytes) {
                    let _ = self.sync_personal_avatar(net, &id, remote).await;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{recordings::Library, replica::DeviceStore, social::Store};
    use std::path::Path;
    fn device(path: &Path) -> Result<Replica> {
        Ok(Replica::new(
            path.join("old"),
            Library {
                protocol: b"family-test",
                originals: path.join("runs"),
                cache: path.join("cache"),
                accept: |_| false,
                validate: |_| Ok(()),
                live: None,
            },
        )
        .with_devices(DeviceStore::at(path.join("devices")))?
        .with_personal_devices())
    }
    fn exchange(a: &Replica, b: &Replica) -> Result<()> {
        let reply = b.personal_response(&a.id()?, &a.personal_snapshot()?)?;
        let (supported, remote) = a.import_personal(&b.id()?, &reply)?;
        if supported {
            let local = a.shared_profile().unwrap().shared_avatar()?;
            if local.as_ref().map(|state| &state.version) != remote.as_ref() {
                let response =
                    b.personal_avatar_response(&a.id()?, &serde_json::to_vec(&local)?)?;
                a.import_personal_avatar(&b.id()?, &response)?;
            }
        }
        Ok(())
    }
    #[test]
    fn server_hint_reaches_paired_device() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let client = device(&dir.path().join("client"))?;
        let server = device(&dir.path().join("server"))?.with_device_kind("freebsd_server");
        client.approved_pair(&server.id()?)?;
        server.approved_pair(&client.id()?)?;
        exchange(&client, &server)?;
        let registry = client.devices.as_ref().unwrap();
        assert_eq!(
            registry.observed_device(&server.id()?).unwrap().0,
            "freebsd_server"
        );
        Ok(())
    }

    #[test]
    fn only_mutual_senders_refresh_device_artwork_and_presence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = device(&dir.path().join("a"))?;
        let b = device(&dir.path().join("b"))?;
        let c = device(&dir.path().join("c"))?;
        let registry = a.devices.as_ref().unwrap();
        let id = b.id()?;
        b.approved_pair(&a.id()?)?;
        b.approved_pair(&c.id()?)?;
        let mut group: Exchange = serde_json::from_slice(&b.personal_snapshot()?)?;
        group.device_kind = Some("steam_handheld".into());
        let bytes = serde_json::to_vec(&group)?;
        assert!(a.import_personal(&id, &bytes).is_err());
        assert!(registry.observed_device(&id).is_none());
        a.approved_pair(&id)?;
        a.import_personal(&id, &bytes)?;
        assert_eq!(registry.observed_device(&id).unwrap().0, "steam_handheld");
        assert!(registry.observed_device(&c.id()?).is_none());
        group.device_kind = None;
        a.import_personal(&id, &serde_json::to_vec(&group)?)?;
        assert_eq!(registry.observed_device(&id).unwrap().0, "steam_handheld");
        a.forget_device(&id)?;
        assert!(registry.observed_device(&id).is_none());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn own_portrait_converges_over_authenticated_personal_transport() -> Result<()> {
        use crate::social::{AVATAR_SIDE, Avatar};
        use iroh::address_lookup::memory::MemoryLookup;
        let dir = tempfile::tempdir()?;
        let a = device(&dir.path().join("a"))?;
        let b = device(&dir.path().join("b"))?;
        let c = device(&dir.path().join("c"))?;
        let unknown = device(&dir.path().join("unknown"))?;
        let (aid, bid, cid) = (a.id()?, b.id()?, c.id()?);
        for (x, y) in [(&a, &b), (&a, &c), (&b, &c)] {
            x.approved_pair(&y.id()?)?;
            y.approved_pair(&x.id()?)?;
        }
        let (sa, sb, sc) = (
            a.shared_profile().unwrap(),
            b.shared_profile().unwrap(),
            c.shared_profile().unwrap(),
        );
        let portrait = Avatar::from_rgba(&[30; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        let stale_source = Avatar::from_rgba(&[40; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        let changed = Avatar::from_rgba(&[55; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        sa.set_avatar(&portrait)?;
        assert!(sb.avatar()?.is_none() && sc.avatar()?.is_none());
        let stale = serde_json::to_vec(&sa.shared_avatar()?)?;
        assert!(b.personal_avatar_response(&unknown.id()?, &stale).is_err());
        // This dispatcher is the same private capability handler used by the
        // replica listener; all traffic uses real synthetic Iroh connections.
        let lookup = MemoryLookup::new();
        let mut nets = Vec::new();
        let mut servers = Vec::new();
        for peer in [&a, &b, &c] {
            let (net, mut incoming) =
                crate::loopback::open(crate::identity(peer.network_dir())?, lookup.clone()).await?;
            nets.push(net);
            let peer = peer.clone();
            servers.push(tokio::spawn(async move {
                while let Some(req) = incoming.recv().await {
                    let reply = if let Some(body) = req.bytes.strip_prefix(AVATAR_PREFIX) {
                        peer.personal_avatar_response(&req.peer, body)
                    } else if let Some(body) = req.bytes.strip_prefix(PREFIX) {
                        peer.personal_response(&req.peer, body)
                    } else {
                        continue;
                    };
                    if let Ok(reply) = reply {
                        let _ = req.reply.send(reply);
                    }
                }
            }));
        }
        a.personal_tick(&nets[0]).await?;
        assert_eq!(sb.avatar()?, Some(portrait.clone()));
        assert_eq!(sc.avatar()?, Some(portrait.clone()));
        // First observation on a joining device is a baseline only, including
        // after restart. The genuine following change becomes the shared edit.
        sb.set_avatar(&stale_source)?;
        let restarted = crate::social::Store::at(dir.path().join("b/social"));
        restarted.set_avatar(&stale_source)?;
        assert_eq!(restarted.avatar()?, Some(portrait.clone()));
        restarted.set_avatar(&changed)?;
        b.personal_tick(&nets[1]).await?;
        assert_eq!(sa.avatar()?, Some(changed.clone()));
        assert_eq!(sc.avatar()?, Some(changed.clone()));
        sa.set_avatar(&portrait)?;
        assert_eq!(sa.avatar()?, Some(changed.clone()));
        a.personal_avatar_response(&bid, &stale)?;
        assert_eq!(sa.avatar()?, Some(changed.clone()));
        a.forget_device(&cid)?;
        assert!(a.personal_avatar_response(&cid, &stale).is_err());
        assert_eq!(
            Store::at(dir.path().join("a/social")).avatar()?,
            Some(changed)
        );
        assert_eq!(a.id()?, aid);
        for net in nets {
            net.close().await;
        }
        for server in servers {
            server.abort();
        }
        Ok(())
    }

    #[test]
    fn friends_settings_and_removals_converge_without_original_peer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = device(&dir.path().join("a"))?;
        let b = device(&dir.path().join("b"))?;
        let c = device(&dir.path().join("c"))?;
        let stranger = device(&dir.path().join("stranger"))?;
        for member in [&b, &c] {
            a.approved_pair(&member.id()?)?;
            member.approved_pair(&a.id()?)?;
        }
        let friend = Store::at(dir.path().join("friend"));
        b.shared_profile().unwrap().test_confirm_friend(&friend)?;
        assert!(exchange(&stranger, &a).is_err());
        exchange(&a, &b)?;
        exchange(&a, &c)?;
        assert!(
            c.shared_profile()
                .unwrap()
                .friends()?
                .contains_key(&friend.id()?)
        );
        exchange(&b, &c)?;
        assert!(b.paired().contains(&c.id()?) && c.paired().contains(&b.id()?));
        assert!(!b.trusted_devices()?.contains(&friend.id()?));
        std::fs::write(b.dir.join("pair").join(c.id()?), b"1")?;
        assert!(b.settings_editors().contains(&c.id()?));
        assert!(!b.settings_editors().contains(&friend.id()?));
        let stale = a.personal_snapshot()?;
        b.forget_device(&c.id()?)?;
        b.import_personal(&a.id()?, &stale)?;
        assert!(!b.paired().contains(&c.id()?));
        assert!(!b.settings_editors().contains(&c.id()?));
        assert!(exchange(&c, &b).is_err());
        exchange(&b, &a)?;
        assert!(!a.trusted_devices()?.contains(&c.id()?));
        Ok(())
    }
}
