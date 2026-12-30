//! Authenticated own-device profile synchronization. This prefix is accepted
//! only by the private Replica adapter, never by the public friend protocol.
use super::Replica;
use crate::{
    Transport,
    profile::{self, Call, Reply},
    social::Store,
};
use anyhow::{Context, Result, bail, ensure};
use std::time::Duration;

async fn rpc(net: &Transport, peer: &str, call: Call) -> Result<Reply> {
    let body = [profile::PREFIX, &serde_json::to_vec(&call)?].concat();
    let bytes = net.request(peer, body).await?;
    let reply: Reply = serde_json::from_slice(&bytes)?;
    match reply {
        Reply::Denied(e) => bail!(e),
        other => Ok(other),
    }
}
impl Replica {
    fn profile_store(&self) -> Result<Option<Store>> {
        let Some(s) = self.shared_profile() else {
            return Ok(None);
        };
        s.bind_device(&self.id()?)?;
        Ok(Some(s))
    }
    pub(super) fn profile_configured(&self) -> bool {
        if self.personal {
            return self.trusted_devices().is_ok_and(|peers| !peers.is_empty());
        }
        self.profile_store()
            .ok()
            .flatten()
            .is_some_and(|s| s.private_members().is_ok_and(|p| p.len() > 1))
    }
    pub(super) async fn join_profile(&self, net: &Transport, peer: &str) -> Result<()> {
        let Some(s) = self.profile_store()? else {
            return Ok(());
        };
        let local = self.id()?;
        ensure!(
            self.trusted_devices()?.contains(peer),
            "Own device was not approved"
        );
        if s.has_private_member(peer)? {
            return Ok(());
        }
        ensure!(
            s.can_join_private()?,
            "This device has a separate profile; automatic merge disabled"
        );
        let reply = rpc(net, peer, Call::Join(s.private_member()?)).await?;
        let Reply::Bundle(bundle) = reply else {
            bail!("Invalid profile enrollment response");
        };
        s.private_accept(peer, &local, &bundle, true)
    }
    pub(super) fn profile_response(&self, peer: &str, body: &[u8]) -> Vec<u8> {
        let result = (|| -> Result<Reply> {
            let s = self
                .profile_store()?
                .context("Shared profile unavailable")?;
            let local = self.id()?;
            let call: Call = serde_json::from_slice(body)?;
            match call {
                Call::Join(member) => {
                    ensure!(
                        self.trusted_devices()?.contains(peer),
                        "Device pairing approval required"
                    );
                    Ok(Reply::Bundle(s.private_call(peer, Call::Join(member))?))
                }
                Call::AuthorizeReport(request) => {
                    Ok(Reply::ReportAuthorized(s.sign_report(Some(peer), request)?))
                }
                Call::ForwardInvisible(invisible) => {
                    ensure!(s.has_private_member(peer)?, "Device not in profile");
                    s.set_invisible(invisible)?;
                    Ok(Reply::InvisibleUpdated)
                }
                Call::ForwardRename(name) => {
                    ensure!(s.has_private_member(peer)?, "Device not in profile");
                    s.rename(&name)?;
                    Ok(Reply::NameUpdated)
                }
                Call::ForwardChat {
                    peer: friend,
                    id,
                    payload,
                } => {
                    ensure!(s.has_private_member(peer)?, "Device not in profile");
                    s.queue_forwarded(&friend, &id, payload)?;
                    Ok(Reply::ChatQueued(id))
                }
                Call::Update(bundle) => {
                    // No unsolicited join: only a known signed profile can
                    // import a newer head supplied by an authenticated member.
                    let former = s.private_members()?;
                    s.private_accept(peer, &local, &bundle, false)?;
                    for removed in former
                        .into_iter()
                        .filter(|id| id != &local && !s.has_private_member(id).unwrap_or(true))
                    {
                        self.forget_device(&removed)?;
                    }
                    Ok(Reply::Updated)
                }
                call => {
                    ensure!(s.has_private_member(peer)?, "Device not in profile");
                    let former = s.private_members()?;
                    let bundle = s.private_call(peer, call)?;
                    for removed in former
                        .into_iter()
                        .filter(|id| id != &local && !s.has_private_member(id).unwrap_or(true))
                    {
                        self.forget_device(&removed)?;
                    }
                    Ok(Reply::Bundle(bundle))
                }
            }
        })();
        serde_json::to_vec(&result.unwrap_or_else(|e| Reply::Denied(e.to_string())))
            .unwrap_or_default()
    }
    pub(super) async fn profile_tick(&self, net: &Transport) -> Result<()> {
        let Some(s) = self.profile_store()? else {
            return Ok(());
        };
        let local = self.id()?;
        let head = s.private_head()?.context("Missing profile head")?;
        if s.private_members()?.len() <= 1 {
            return Ok(());
        }
        if s.authoritative()? {
            let bundle = s.private_bundle()?;
            // At most one bounded synchronization job is in flight per replica.
            let mut jobs = tokio::task::JoinSet::new();
            for id in s.private_members()?.into_iter().filter(|id| id != &local) {
                let net = net.clone();
                let bundle = bundle.clone();
                jobs.spawn(async move {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(8),
                        rpc(&net, &id, Call::Update(bundle)),
                    )
                    .await;
                });
            }
            while jobs.join_next().await.is_some() {}
        } else if s.has_private_member(&local)? {
            if let Reply::Bundle(bundle) =
                tokio::time::timeout(Duration::from_secs(8), rpc(net, &head, Call::Sync)).await??
            {
                let former = s.private_members()?;
                s.private_accept(&head, &local, &bundle, false)?;
                if bundle.avatar_sync {
                    let _ = self
                        .sync_personal_avatar(net, &head, bundle.avatar_version.clone())
                        .await;
                }
                for removed in former
                    .into_iter()
                    .filter(|id| id != &local && !s.has_private_member(id).unwrap_or(true))
                {
                    self.forget_device(&removed)?;
                }
            }
        }
        Ok(())
    }
    pub(crate) async fn forward_report_authorization(
        &self,
        request: crate::ReportRequest,
    ) -> Result<crate::ReportClaim> {
        request.validate()?;
        let s = self
            .profile_store()?
            .context("Shared profile unavailable")?;
        if s.authoritative()? {
            return s.sign_report(None, request);
        }
        ensure!(s.has_private_member(&self.id()?)?, "Device revoked");
        let head = s.private_head()?.context("No controlling device")?;
        let net = self
            .service
            .context("Private device service unavailable")?
            .active
            .lock()
            .unwrap()
            .clone()
            .context("Controlling device unavailable")?;
        let Reply::ReportAuthorized(claim) =
            rpc(&net, &head, Call::AuthorizeReport(request.clone())).await?
        else {
            bail!("Invalid report authorization acknowledgement");
        };
        claim.verify(&request)?;
        ensure!(claim.id() == s.id()?, "Report claim has wrong profile");
        Ok(claim)
    }
    pub(crate) async fn forward_profile_rename(&self, name: &str) -> Result<()> {
        let s = self
            .profile_store()?
            .context("Shared profile unavailable")?;
        let name = crate::device_identity::normalize(name)?;
        if s.authoritative()? {
            return s.rename(&name);
        }
        ensure!(s.has_private_member(&self.id()?)?, "Device revoked");
        let head = s.private_head()?.context("No controlling device")?;
        let net = self
            .service
            .context("Private device service unavailable")?
            .active
            .lock()
            .unwrap()
            .clone()
            .context("Controlling device unavailable")?;
        ensure!(
            matches!(
                rpc(&net, &head, Call::ForwardRename(name)).await?,
                Reply::NameUpdated
            ),
            "Invalid rename acknowledgement"
        );
        Ok(())
    }
    pub(crate) async fn forward_profile_invisible(&self, invisible: bool) -> Result<()> {
        let s = self
            .profile_store()?
            .context("Shared profile unavailable")?;
        if s.authoritative()? {
            return s.set_invisible(invisible);
        }
        ensure!(s.has_private_member(&self.id()?)?, "Device revoked");
        let head = s.private_head()?.context("No controlling device")?;
        let net = self
            .service
            .context("Private device service unavailable")?
            .active
            .lock()
            .unwrap()
            .clone()
            .context("Controlling device unavailable")?;
        ensure!(
            matches!(
                rpc(&net, &head, Call::ForwardInvisible(invisible)).await?,
                Reply::InvisibleUpdated
            ),
            "Invalid visibility acknowledgement"
        );
        Ok(())
    }
    pub(crate) async fn forward_profile_chat(
        &self,
        friend: &str,
        id: &str,
        payload: crate::chat::Payload,
    ) -> Result<()> {
        let s = self
            .profile_store()?
            .context("Shared profile unavailable")?;
        ensure!(
            matches!(
                &payload,
                crate::chat::Payload::Text(_) | crate::chat::Payload::Reply { .. }
            ),
            "Only text forwarding is supported"
        );
        ensure!(s.friends()?.contains_key(friend), "Not a confirmed friend");
        if s.authoritative()? {
            return s.queue_forwarded(friend, id, payload);
        }
        ensure!(s.has_private_member(&self.id()?)?, "Device revoked");
        let head = s.private_head()?.context("No controlling device")?;
        let net = self
            .service
            .context("Private device service unavailable")?
            .active
            .lock()
            .unwrap()
            .clone()
            .context("Controlling device unavailable")?;
        let reply = rpc(
            &net,
            &head,
            Call::ForwardChat {
                peer: friend.into(),
                id: id.into(),
                payload,
            },
        )
        .await?;
        ensure!(
            matches!(reply,Reply::ChatQueued(ref ack) if ack==id),
            "Invalid forwarding acknowledgement"
        );
        Ok(())
    }
    pub(crate) async fn forget_profile_device(&self, id: &str) -> Result<()> {
        if let Some(s) = self.profile_store()?
            && s.has_private_member(id)?
        {
            let local = self.id()?;
            ensure!(id != local, "Cannot remove this device from its own list");
            if s.authoritative()? {
                s.private_remove_local(&local, id)?;
            } else {
                let head = s.private_head()?.context("Profile head unavailable")?;
                let net = self
                    .service
                    .context("Private device service unavailable")?
                    .active
                    .lock()
                    .unwrap()
                    .clone()
                    .context("Keep controlling device online to remove it")?;
                let reply = rpc(&net, &head, Call::Remove(id.into())).await?;
                let Reply::Bundle(bundle) = reply else {
                    bail!("Invalid profile handoff response");
                };
                s.private_accept(&head, &local, &bundle, false)?;
            }
        }
        self.forget_device(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        loopback,
        recordings::Library,
        replica::{DeviceStore, PeerService},
    };
    use iroh::{SecretKey, address_lookup::memory::MemoryLookup};
    use std::path::Path;
    fn make(root: &Path, service: &'static PeerService) -> Result<Replica> {
        Replica::new(
            root.join("legacy"),
            Library {
                protocol: b"profile-adapter-test",
                originals: root.join("runs"),
                cache: root.join("cache"),
                accept: |_| false,
                validate: |_| Ok(()),
                live: None,
            },
        )
        .with_devices(DeviceStore::at(root.join("devices")))
        .map(|p| p.with_service(service))
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn authenticated_private_adapter_enrolls_and_transfers_before_revoking() -> Result<()> {
        static A: PeerService = PeerService::new(|_, _| Ok(vec![]));
        static B: PeerService = PeerService::new(|_, _| Ok(vec![]));
        let tmp = tempfile::tempdir()?;
        let a = make(&tmp.path().join("a"), &A)?;
        let b = make(&tmp.path().join("b"), &B)?;
        let (aid, bid) = (a.id()?, b.id()?);
        let routes = MemoryLookup::new();
        let (an, mut incoming) =
            loopback::open(crate::identity(a.network_dir())?, routes.clone()).await?;
        let (bn, _) = loopback::open(crate::identity(b.network_dir())?, routes.clone()).await?;
        let (outsider, _) = loopback::open(SecretKey::generate(), routes).await?;
        let asocial = a.profile_store()?.unwrap();
        let bsocial = b.profile_store()?.unwrap();
        asocial.rename("Personal Profile")?;
        let profile_id = asocial.id()?;
        let server = tokio::spawn({
            let a = a.clone();
            async move {
                while let Some(req) = incoming.recv().await {
                    if let Some(body) = req
                        .bytes
                        .strip_prefix(super::super::personal::AVATAR_PREFIX)
                    {
                        if let Ok(reply) = a.personal_avatar_response(&req.peer, body) {
                            let _ = req.reply.send(reply);
                        }
                    } else if let Some(body) = req.bytes.strip_prefix(profile::PREFIX) {
                        let _ = req.reply.send(a.profile_response(&req.peer, body));
                    }
                }
            }
        });
        // Unknown authenticated device still needs explicit/private approval.
        let denied = rpc(&outsider, &aid, Call::Join(bsocial.private_member()?)).await;
        assert!(denied.is_err());
        let portrait = crate::social::Avatar::from_rgba(
            &[44; crate::social::AVATAR_SIDE * crate::social::AVATAR_SIDE * 4],
        )?;
        bsocial.set_avatar(&portrait)?;
        let avatar_packet = serde_json::to_vec(&bsocial.shared_avatar()?)?;
        assert!(
            a.personal_avatar_response(&outsider.local_id(), &avatar_packet)
                .is_err()
        );
        a.approved_pair(&bid)?;
        b.approved_pair(&aid)?;
        // Legacy pairing approval alone does not enroll the user profile.
        // Unlike personal mode, the signed private membership is also required.
        assert!(a.personal_avatar_response(&bid, &avatar_packet).is_err());
        assert!(asocial.avatar()?.is_none());
        b.join_profile(&bn, &aid).await?;
        assert_eq!(bsocial.id()?, profile_id);
        assert_eq!(bsocial.name(), "Personal Profile");
        assert_ne!(asocial.route_id()?, bsocial.route_id()?);
        assert!(!bsocial.authoritative()?);
        assert!(asocial.avatar()?.is_none());
        b.profile_tick(&bn).await?;
        assert_eq!(asocial.avatar()?, Some(portrait));
        let friend = Store::at(tmp.path().join("remote-friend"));
        let friend_id = friend.id()?;
        asocial.test_confirm_friend(&friend)?;
        let Reply::Bundle(state) = rpc(&bn, &aid, Call::Sync).await? else {
            bail!("Missing profile");
        };
        bsocial.private_accept(&aid, &bid, &state, false)?;
        *B.active.lock().unwrap() = Some(bn.clone());
        assert!(
            rpc(&outsider, &aid, Call::ForwardRename("Untrusted".into()))
                .await
                .is_err()
        );
        b.forward_profile_rename("Shared nickname").await?;
        assert_eq!(asocial.name(), "Shared nickname");
        let Reply::Bundle(state) = rpc(&bn, &aid, Call::Sync).await? else {
            bail!("Missing profile");
        };
        bsocial.private_accept(&aid, &bid, &state, false)?;
        assert_eq!(bsocial.name(), "Shared nickname");
        assert!(
            rpc(&outsider, &aid, Call::ForwardInvisible(true))
                .await
                .is_err()
        );
        b.forward_profile_invisible(true).await?;
        assert!(asocial.invisible());
        let Reply::Bundle(state) = rpc(&bn, &aid, Call::Sync).await? else {
            bail!("Missing profile");
        };
        bsocial.private_accept(&aid, &bid, &state, false)?;
        assert!(bsocial.invisible());

        let report_request = crate::ReportRequest {
            report_id: "12345678-1234-1234-1234-123456789012".into(),
            digest: "a".repeat(64),
            receiver: SecretKey::generate().public().to_string(),
            uploader: SecretKey::generate().public().to_string(),
        };
        assert!(
            rpc(
                &outsider,
                &aid,
                Call::AuthorizeReport(report_request.clone())
            )
            .await
            .is_err()
        );
        let report = b
            .forward_report_authorization(report_request.clone())
            .await?;
        report.verify(&report_request)?;
        assert_eq!(report.id(), profile_id);
        assert_eq!(report.name(), "Shared nickname");

        let request_id = crate::chat::new_message_id()?;
        let payload = crate::chat::Payload::Text("Forwarded by own linked device".into());
        assert!(
            rpc(
                &outsider,
                &aid,
                Call::ForwardChat {
                    peer: friend_id.clone(),
                    id: request_id.clone(),
                    payload: payload.clone()
                }
            )
            .await
            .is_err()
        );
        b.forward_profile_chat(&friend_id, &request_id, payload.clone())
            .await?;
        b.forward_profile_chat(&friend_id, &request_id, payload.clone())
            .await?;
        let messages =
            crate::chat::Store::at(tmp.path().join("a/social/chat")).history(&friend_id)?;
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].payload, payload);
        b.forget_profile_device(&aid).await?;
        let imported =
            crate::chat::Store::at(tmp.path().join("b/social/chat")).history(&friend_id)?;
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].id, messages[0].id);
        assert_eq!(imported[0].payload, messages[0].payload);
        assert_eq!(imported[0].created, messages[0].created);
        assert_eq!(imported[0].delivered, messages[0].delivered);
        assert_eq!(
            crate::chat::Store::at(tmp.path().join("b/social/chat"))
                .pending(&friend_id)?
                .len(),
            1
        );
        *B.active.lock().unwrap() = None;
        assert!(bsocial.authoritative()?);
        assert_eq!(bsocial.id()?, profile_id);
        assert!(!asocial.authoritative()?);
        assert!(!b.trusted_devices()?.contains(&aid));
        assert!(!bsocial.has_private_member(&aid)?);
        server.abort();
        an.close().await;
        bn.close().await;
        outsider.close().await;
        Ok(())
    }
}
