//! Native recording replication for plugins running outside the combined host.
//! Each directory is private to one game protocol. Sharing is directional.
use crate::{
    Transport, canonical_id,
    recordings::{self, Library},
};
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Copy)]
pub enum Access {
    Share,
    Follow,
    Forget,
}

#[derive(Clone)]
pub struct Replica {
    dir: PathBuf,
    library: Library,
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

impl Replica {
    pub fn new(dir: PathBuf, library: Library) -> Self {
        Self { dir, library }
    }
    pub fn id(&self) -> Result<String> {
        fs::create_dir_all(&self.dir)?;
        Ok(crate::identity(&self.dir)?.public().to_string())
    }
    /// Publish only on user request. This does not grant recording access.
    pub async fn publish_invite(&self) -> Result<crate::invites::Published> {
        fs::create_dir_all(&self.dir)?;
        let identity = crate::identity(&self.dir)?;
        crate::invites::publish(crate::invites::Scope::Device, &identity).await
    }
    pub fn configured(&self) -> bool {
        !self.followed().is_empty() || !self.readers().is_empty()
    }
    pub fn readers(&self) -> BTreeSet<String> {
        ids(&self.dir.join("share"))
    }
    pub fn followed(&self) -> BTreeSet<String> {
        ids(&self.dir.join("follow"))
    }
    pub fn set(&self, raw: &str, action: Access) -> Result<()> {
        let id = canonical_id(raw)?;
        ensure!(id != self.id()?, "Cannot pair this device with itself");
        if matches!(action, Access::Forget) {
            for mode in ["share", "follow"] {
                match fs::remove_file(self.dir.join(mode).join(&id)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
        } else {
            let folder = self.dir.join(if matches!(action, Access::Share) {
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
        fs::create_dir_all(&self.dir)?;
        Ok(fs::File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.dir.join("worker.lock"))?)
    }

    /// Download once without accepting inbound requests.
    pub async fn sync(&self) -> Result<(usize, usize)> {
        let peers = self.followed();
        ensure!(!peers.is_empty(), "No followed devices");
        let lock = self.lock()?;
        lock.try_lock()?;
        let (net, rx) =
            Transport::open_protocol(&self.dir, self.library.protocol, "buddy-runs").await?;
        drop(rx);
        let mut jobs = tokio::task::JoinSet::new();
        for peer in peers {
            let net = net.clone();
            let lib = self.library.clone();
            jobs.spawn(async move {
                let live = recordings::pull_live(&net, &peer, &lib).await;
                let archives = recordings::pull(&net, &peer, &lib).await;
                (peer, live, archives)
            });
        }
        let mut live = 0;
        let mut archives = 0;
        let mut failures = Vec::new();
        while let Some(job) = jobs.join_next().await {
            let (peer, rows, history) = job?;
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
        if !self.configured() {
            return Ok(());
        }
        let (net, mut incoming) =
            Transport::open_protocol(&self.dir, self.library.protocol, "buddy-runs").await?;
        let mut jobs = HashMap::<String, tokio::task::JoinHandle<()>>::new();
        let mut tick = tokio::time::interval(Duration::from_secs(3));
        loop {
            tokio::select! {
                msg = incoming.recv() => {
                    let Some(msg) = msg else { break };
                    if let Ok(bytes) = recordings::reply_authorized(
                        &self.library, &msg.peer, &self.readers(), &msg.bytes
                    ) {
                        let _ = msg.reply.send(bytes);
                    }
                }
                _ = tick.tick() => {
                    let peers = self.followed();
                    jobs.retain(|id, task| {
                        if !peers.contains(id) { task.abort(); return false }
                        !task.is_finished()
                    });
                    if peers.is_empty() && self.readers().is_empty() { break }
                    for peer in peers {
                        jobs.entry(peer.clone()).or_insert_with(|| {
                            tokio::spawn(follow(net.clone(), peer, self.library.clone()))
                        });
                    }
                }
            }
        }
        for task in jobs.into_values() {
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
        r.set(&peer, Access::Forget)?;
        assert!(!r.configured());
        Ok(())
    }
}
