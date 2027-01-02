//! An on-demand Buddy endpoint. It never serves game data or accepts game RPCs.
use super::{DeviceStore, PairRequest, pairing};
use crate::{Transport, invites};
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::OnceCell;

pub(crate) const PAIRING_ALPN: &[u8] = b"buddy/devices/1";
pub(crate) const LEGACY_PAIRING_ALPN: &[u8] = b"buddy/ravenswatch/recordings/1";

#[derive(Clone)]
pub struct DevicePairing {
    devices: DeviceStore,
    inbox: Arc<Mutex<pairing::Inbox>>,
    session: Arc<OnceCell<Session>>,
}

struct Session {
    net: Transport,
    stop: tokio::sync::oneshot::Sender<()>,
}

impl DeviceStore {
    fn pairing_lock(&self) -> Result<File> {
        std::fs::create_dir_all(&self.0)?;
        let path = self.0.join("pairing.lock");
        ensure!(!path.is_symlink(), "Invalid pairing lock");
        Ok(File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(path)?)
    }

    /// The network supervisor yields the shared identity only while the UI holds this lease.
    pub fn pairing_requested(&self) -> Result<bool> {
        let lock = self.pairing_lock()?;
        match lock.try_lock() {
            Ok(()) => Ok(false),
            Err(std::fs::TryLockError::WouldBlock) => Ok(true),
            Err(e) => Err(e.into()),
        }
    }
}

impl DevicePairing {
    pub fn new(devices: DeviceStore) -> Self {
        Self {
            devices,
            inbox: Arc::new(Mutex::new(pairing::Inbox::new())),
            session: Arc::new(OnceCell::new()),
        }
    }

    async fn start(&self) -> Result<Session> {
        let lease = self.devices.pairing_lock()?;
        lease.try_lock().context("Pairing already open")?;
        let worker = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.devices.0.join("worker.lock"))?;
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                match worker.try_lock() {
                    Ok(()) => return Ok::<_, anyhow::Error>(()),
                    Err(std::fs::TryLockError::WouldBlock) => {
                        tokio::time::sleep(Duration::from_millis(100)).await
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        })
        .await
        .context("Device network busy. Close other Buddy instances and retry.")??;
        self.devices.id()?;
        let (net, mut incoming) =
            Transport::open_protocol(&self.devices.0, PAIRING_ALPN, "buddy-runs").await?;
        net.endpoint()
            .set_alpns(vec![PAIRING_ALPN.to_vec(), LEGACY_PAIRING_ALPN.to_vec()]);
        let devices = self.devices.clone();
        let inbox = self.inbox.clone();
        let (stop, mut shutdown) = tokio::sync::oneshot::channel();
        let listener = net.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown => break,
                    msg = incoming.recv() => {
                        let Some(msg) = msg else { break };
                        if let Some(body) = msg.bytes.strip_prefix(pairing::PREFIX) {
                            let reply = inbox.lock().unwrap().receive_verified(&msg.peer, body, || {
                                devices.trusted_devices().is_ok_and(|peers| peers.contains(&msg.peer))
                            });
                            let _ = msg.reply.send(reply.to_vec());
                        }
                    }
                }
            }
            listener.close().await;
            drop((worker, lease));
        });
        Ok(Session { net, stop })
    }

    async fn network(&self) -> Result<&Transport> {
        let session = self.session.get_or_try_init(|| self.start()).await?;
        ensure!(!session.stop.is_closed(), "Device network stopped");
        Ok(&session.net)
    }

    pub async fn invite(&self) -> Result<invites::Published> {
        self.devices.id()?;
        let key = crate::identity(&self.devices.0)?;
        let invite = invites::publish(invites::Scope::Device, &key).await?;
        self.network().await?;
        self.inbox.lock().unwrap().arm(invite.clone());
        Ok(invite)
    }

    pub async fn pair(&self, id: &str, code: &str, name: &str) -> Result<bool> {
        let local = self.devices.id()?;
        ensure!(local != id, "Cannot pair with yourself");
        let net = self.network().await?;
        if pairing::request(&local, id, code, name, || Some(net.clone()))
            .await?
            .is_none()
        {
            return Ok(false);
        }
        self.devices.trust_personal(id, None)?;
        Ok(true)
    }

    pub fn pending(&self) -> Option<PairRequest> {
        self.inbox.lock().unwrap().pending()
    }

    pub fn answer(&self, request: &PairRequest, accept: bool) -> Result<()> {
        self.inbox.lock().unwrap().answer(request, accept, || {
            self.devices
                .trust_personal(&request.id, Some(&request.name))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        recordings::Library,
        replica::{PeerService, Replica},
    };
    use tokio::time::{sleep, timeout};

    fn invite() -> invites::Published {
        invites::Published {
            code: "AB7K-2M9Q".into(),
            expires: invites::now() + 60,
        }
    }

    #[tokio::test]
    async fn pair_without_plugins_and_return_the_identity() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let a = DeviceStore::at(temp.path().join("first"));
        let b = DeviceStore::at(temp.path().join("second"));
        let (aid, bid) = (a.id()?, b.id()?);
        let x = DevicePairing::new(a.clone());
        let y = DevicePairing::new(b.clone());
        assert!(!b.pairing_requested()?);
        y.network().await?;
        assert!(b.pairing_requested()?);
        y.inbox.lock().unwrap().arm(invite());
        timeout(Duration::from_secs(30), async {
            let client = tokio::spawn(async move { x.pair(&bid, &invite().code, "Laptop").await });
            let req = loop {
                if let Some(req) = y.pending() {
                    break req;
                }
                sleep(Duration::from_millis(50)).await;
            };
            assert!(a.trusted_devices()?.is_empty() && b.trusted_devices()?.is_empty());
            assert_eq!(req.id, aid);
            y.answer(&req, true)?;
            assert!(y.answer(&req, true).is_err());
            assert!(client.await??);
            assert!(a.trusted_devices()?.contains(&b.id()?));
            assert!(b.trusted_devices()?.contains(&a.id()?));
            drop(y);
            while a.pairing_requested()? || b.pairing_requested()? {
                sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(a.id()?, aid);
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn host_pairs_with_legacy_archive_and_resumes_personal_sync() -> Result<()> {
        static SERVER: PeerService = PeerService::new(|_, _| Ok(vec![]));
        static PLUGIN: PeerService = PeerService::new(|_, _| Ok(vec![]));
        let temp = tempfile::tempdir()?;
        let make = |side: &str, service| {
            let dir = temp.path().join(side);
            let store = DeviceStore::at(dir.join("devices"));
            Replica::new(
                dir.join("network"),
                Library {
                    protocol: LEGACY_PAIRING_ALPN,
                    originals: dir.join("outbox"),
                    cache: dir.join("paired"),
                    accept: |_| false,
                    validate: |_| Ok(()),
                    live: None,
                },
            )
            .with_devices(store)
            .map(|p| p.with_personal_devices().with_service(service))
        };
        let server = make("server", &SERVER)?;
        let host_store = DeviceStore::at(temp.path().join("desktop/devices"));
        let pair = DevicePairing::new(host_store.clone());
        let id = server.id()?;
        let code = invite();
        SERVER.pairing.lock().unwrap().arm(code.clone());
        let replica = server.clone();
        let listener = tokio::spawn(async move { replica.serve().await });
        timeout(Duration::from_secs(40), async {
            let target = id.clone();
            let client =
                tokio::spawn(async move { pair.pair(&target, &code.code, "Desktop").await });
            let req = loop {
                if let Some(req) = server.incoming_pair() {
                    break req;
                }
                sleep(Duration::from_millis(50)).await;
            };
            assert!(host_store.trusted_devices()?.is_empty());
            server.answer_pair(&req, true)?;
            assert!(client.await??);
            let plugin = make("desktop", &PLUGIN)?;
            let p = plugin.clone();
            let worker = tokio::spawn(async move { p.serve().await });
            while !plugin.paired().contains(&id) {
                sleep(Duration::from_millis(100)).await;
            }
            assert!(server.trusted_devices()?.contains(&plugin.id()?));
            worker.abort();
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        listener.abort();
        Ok(())
    }
}
