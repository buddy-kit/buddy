//! Single-use device invitations. The sender ID always comes from transport.
use super::Replica;
use crate::{device_identity, invites};
use anyhow::{Result, bail, ensure};
use std::time::Duration;

pub(super) const PREFIX: &[u8] = b"buddy-device-request/1:";
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PairRequest {
    pub id: String,
    pub name: String,
    code: String,
}

pub(super) struct Inbox {
    invite: Option<invites::Published>,
    pending: Option<PairRequest>,
    decision: Option<bool>,
    sending_until: u64,
    seen: u64,
}

impl Inbox {
    pub(super) const fn new() -> Self {
        Self {
            invite: None,
            pending: None,
            decision: None,
            sending_until: 0,
            seen: 0,
        }
    }
    pub(super) fn valid(&self) -> bool {
        self.invite.as_ref().is_some_and(invites::Published::valid)
    }
    pub(super) fn arm(&mut self, invite: invites::Published) {
        self.invite = Some(invite);
        self.pending = None;
        self.decision = None;
    }
    pub(super) fn pending(&self) -> Option<PairRequest> {
        if self.valid() && invites::now() < self.seen + 15 && self.decision.is_none() {
            self.pending.clone()
        } else {
            None
        }
    }
    pub(super) fn answer(
        &mut self,
        request: &PairRequest,
        accept: bool,
        grant: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        ensure!(
            self.valid()
                && invites::now() < self.seen + 15
                && self.decision.is_none()
                && self.pending.as_ref() == Some(request),
            "Request expired"
        );
        if accept {
            grant()?;
        }
        self.decision = Some(accept);
        Ok(())
    }
    pub(super) fn receive(&mut self, r: &Replica, peer: &str, body: &[u8]) -> &'static [u8] {
        self.receive_verified(peer, body, || r.paired().contains(peer))
    }
    pub(super) fn receive_verified(
        &mut self,
        peer: &str,
        body: &[u8],
        trusted: impl FnOnce() -> bool,
    ) -> &'static [u8] {
        let Some(invite) = self.invite.as_ref().filter(|v| v.valid()) else {
            return b"expired";
        };
        let Some(data) = body.strip_prefix(invite.code.as_bytes()) else {
            return b"expired";
        };
        let Some(Ok(name)) = device_identity::decode(data) else {
            return b"invalid";
        };
        let request = PairRequest {
            id: peer.into(),
            name,
            code: invite.code.clone(),
        };
        if self.pending.get_or_insert_with(|| request.clone()) != &request {
            return b"busy";
        }
        self.seen = invites::now();
        match self.decision {
            None => b"waiting",
            Some(true) if trusted() => b"accepted",
            _ => b"declined",
        }
    }
}
impl Replica {
    fn inbox(&self) -> Result<std::sync::MutexGuard<'_, Inbox>> {
        Ok(self
            .service
            .ok_or_else(|| anyhow::anyhow!("Pairing unavailable"))?
            .pairing
            .lock()
            .unwrap())
    }
    pub fn pairing_active(&self) -> bool {
        self.inbox()
            .is_ok_and(|box_| box_.valid() || box_.sending_until > invites::now())
    }
    pub async fn open_pairing(&self) -> Result<invites::Published> {
        let invite = self.publish_invite().await?;
        self.arm_pairing(invite.clone())?;
        Ok(invite)
    }
    fn arm_pairing(&self, invite: invites::Published) -> Result<()> {
        let mut inbox = self.inbox()?;
        inbox.arm(invite);
        Ok(())
    }
    pub fn incoming_pair(&self) -> Option<PairRequest> {
        let inbox = self.inbox().ok()?;
        inbox.pending()
    }
    pub fn answer_pair(&self, request: &PairRequest, accept: bool) -> Result<()> {
        let mut inbox = self.inbox()?;
        inbox.answer(request, accept, || {
            self.approved_pair(&request.id)?;
            let _ = self.remember(&request.id, &request.name);
            Ok(())
        })
    }

    /// Keep the replica listener available while waiting for the other person.
    pub fn prepare_pair_request(&self) -> Result<()> {
        self.inbox()?.sending_until = invites::now() + 320;
        Ok(())
    }

    pub async fn request_pair(&self, id: &str, code: &str, name: &str) -> Result<bool> {
        let service = self
            .service
            .ok_or_else(|| anyhow::anyhow!("Pairing unavailable"))?;
        let Some(net) = request(&self.id()?, id, code, name, || {
            service.active.lock().unwrap().clone()
        })
        .await?
        else {
            return Ok(false);
        };
        self.approved_pair(id)?;
        if !self.personal {
            self.join_profile(&net, id).await?;
        }
        Ok(true)
    }
}

pub(super) async fn request(
    local: &str,
    id: &str,
    code: &str,
    name: &str,
    active: impl Fn() -> Option<crate::Transport>,
) -> Result<Option<crate::Transport>> {
    let code = invites::normalize(code)?;
    let data = [PREFIX, code.as_bytes(), &device_identity::encode(name)?].concat();
    ensure!(local != id, "Cannot pair with yourself");
    let mut attempts = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        ensure!(tokio::time::Instant::now() < deadline, "Pairing timed out.");
        let net = active();
        if let Some(net) = net {
            ensure!(net.local_id() == local, "Wrong device");
            if let Ok(Ok(reply)) =
                tokio::time::timeout_at(deadline, net.request(id, data.clone())).await
            {
                match reply.as_slice() {
                    b"waiting" => attempts = 0,
                    b"accepted" => return Ok(Some(net)),
                    b"declined" => return Ok(None),
                    b"busy" => bail!("Code already used. Request a new code."),
                    _ => bail!("Code expired. Request a new code."),
                }
            }
        }
        attempts += 1;
        ensure!(
            attempts < 18,
            "Device unavailable. Keep both viewers open and retry."
        );
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{recordings::Library, replica::PeerService};
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_code_requires_explicit_approval() -> Result<()> {
        static A: PeerService = PeerService::new(|_, _| Ok(vec![]));
        static B: PeerService = PeerService::new(|_, _| Ok(vec![]));
        let tmp = tempfile::tempdir()?;
        let make = |name: &str, service| {
            let root = tmp.path().join(name);
            Replica::new(
                root.join("device"),
                Library {
                    protocol: b"test-pairing/1",
                    originals: root.join("runs"),
                    cache: root.join("cache"),
                    accept: |_| false,
                    validate: |_| Ok(()),
                    live: None,
                },
            )
            .with_devices(super::super::DeviceStore::at(root.join("shared")))
            .unwrap()
            .with_service(service)
        };
        let a = make("a", &A);
        let b = make("b", &B);
        let (aid, bid) = (a.id()?, b.id()?);
        let invite = |code: &str| invites::Published {
            code: code.into(),
            expires: invites::now() + 60,
        };
        b.arm_pairing(invite("ABCD-1234"))?;
        a.prepare_pair_request()?;
        for r in [a.clone(), b.clone()] {
            tokio::spawn(async move { r.serve().await });
        }
        tokio::time::timeout(Duration::from_secs(40), async {
            for (code, accept) in [("ABCD-1234", false), ("BCDE-2345", true)] {
                b.arm_pairing(invite(code))?;
                let (client, id) = (a.clone(), bid.clone());
                let job =
                    tokio::spawn(async move { client.request_pair(&id, code, "Laptop").await });
                let req = loop {
                    if let Some(req) = b.incoming_pair() {
                        break req;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                };
                assert_eq!(req.id, aid);
                let wire = [code.as_bytes(), &device_identity::encode("Laptop")?].concat();
                assert_eq!(b.inbox()?.receive(&b, "someone else", &wire), b"busy");
                assert_eq!(b.inbox()?.receive(&b, &aid, b"wrong"), b"expired");
                b.inbox()?.seen = 0;
                assert!(b.incoming_pair().is_none());
                assert!(b.answer_pair(&req, true).is_err());
                assert_eq!(b.inbox()?.receive(&b, &aid, &wire), b"waiting");
                assert_eq!(req.name, "Laptop");
                assert!(!a.configured() && !b.configured());
                let mut stale = req.clone();
                stale.code = "ZZZZ-9999".into();
                assert!(b.answer_pair(&stale, true).is_err());
                b.answer_pair(&req, accept)?;
                assert!(b.answer_pair(&req, true).is_err());
                assert_eq!(job.await??, accept);
                assert_eq!(a.paired().contains(&bid), accept);
                assert_eq!(a.trusted_devices()?.contains(&bid), accept);
                assert_eq!(b.trusted_devices()?.contains(&aid), accept);
                assert_eq!(b.paired().contains(&aid), accept);
                assert!(b.incoming_pair().is_none());
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        Ok(())
    }
}
