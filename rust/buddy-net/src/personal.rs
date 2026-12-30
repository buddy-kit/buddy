//! Private group discovery runs only on mutually trusted device transports.
//! The public social protocol never receives a device ID, key or library grant.
use super::{Access, Replica, Transport, canonical_id};
use crate::social::Directory;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(super) const PREFIX: &[u8] = b"buddy-personal/1:";
#[derive(Serialize, Deserialize)]
struct Exchange {
    members: BTreeMap<String, (u64, bool)>,
    directory: Directory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_kind: Option<String>,
}

impl Replica {
    /// Opt in only for games that grant all personal devices equal access.
    pub fn with_personal_devices(mut self) -> Self {
        self.personal = self.devices.is_some();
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
            device_kind: std::env::var("BUDDY_DEVICE_KIND").ok(),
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

    fn import_personal(&self, peer: &str, data: &[u8]) -> Result<()> {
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
        Ok(())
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
                let _ = self.import_personal(&id, &bytes);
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
        a.import_personal(&b.id()?, &reply)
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
