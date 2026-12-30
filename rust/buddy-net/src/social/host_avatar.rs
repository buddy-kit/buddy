//! Host-owned private avatar transport. This endpoint has a separate Iroh key
//! and ALPN from both games and public Social; the existing device key signs
//! a short-lived discovery locator and every request/reply. No game grant,
//! friend roster, public profile ID, account identifier or image is in discovery.
use super::*;
use crate::replica::DeviceStore;
use iroh::{EndpointId, SecretKey, Signature};
use mainline::{Dht, MutableItem, SigningKey, async_dht::AsyncDht};

const ALPN: &[u8] = b"buddy-host-private-avatar/1";
const SALT: &[u8] = b"buddy-host-private-avatar-route/1";
const MAGIC: &[u8; 4] = b"BAV1";
const LOCATOR_TTL: u64 = 300;
const RPC_TTL: u64 = 90;
const QUERY_TIMEOUT: Duration = Duration::from_secs(12);
const LIMIT: usize = 12 * 1024;
const MAX_PEERS_IN_FLIGHT: usize = 4;

// BEP44 uses the actual existing device signing key, not a key derivable
// from a public identifier. Salt separates the application namespace.
// The record also carries an independent domain-separated identity signature;
// no redundant device ID, roster, nickname, or public social route is exposed.
fn locator(key: &SecretKey, route: EndpointId, expires: u64) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(108);
    bytes.extend(MAGIC);
    bytes.extend(expires.to_le_bytes());
    bytes.extend(route.as_bytes());
    bytes.extend(key.sign(&[SALT, &bytes].concat()).to_bytes());
    bytes
}
fn decode_locator(device: EndpointId, data: &[u8], time: u64) -> Result<EndpointId> {
    ensure!(
        data.len() == 108 && &data[..4] == MAGIC,
        "Invalid avatar locator"
    );
    let expiry = u64::from_le_bytes(data[4..12].try_into()?);
    ensure!(
        expiry > time && expiry <= time.saturating_add(LOCATOR_TTL + 30),
        "Expired avatar locator"
    );
    let route = EndpointId::from_bytes(data[12..44].try_into()?)?;
    let signature = Signature::from_bytes(data[44..].try_into()?);
    device
        .verify(&[SALT, &data[..44]].concat(), &signature)
        .context("Invalid avatar locator signature")?;
    ensure!(
        route != device,
        "Avatar transport must use a separate route"
    );
    Ok(route)
}
async fn publish(dht: &AsyncDht, device: &SecretKey, route: EndpointId) -> Result<()> {
    let key = SigningKey::from_bytes(&device.to_bytes());
    let public = key.verifying_key().to_bytes();
    ensure!(
        &public == device.public().as_bytes(),
        "Avatar locator key mismatch"
    );
    let old = timeout(
        QUERY_TIMEOUT,
        dht.get_mutable_most_recent(&public, Some(SALT)),
    )
    .await?;
    let expiry = invites::now() + LOCATOR_TTL;
    let seq = old
        .as_ref()
        .map(MutableItem::seq)
        .unwrap_or(0)
        .checked_add(1)
        .context("Avatar locator sequence exhausted")?;
    let item = MutableItem::new(key, &locator(device, route, expiry), seq, Some(SALT));
    let put = timeout(
        QUERY_TIMEOUT,
        dht.put_mutable(item, old.as_ref().map(MutableItem::seq)),
    )
    .await??;
    ensure!(put.stored_at > 0, "Avatar locator not published");
    Ok(())
}
async fn resolve(dht: &AsyncDht, device: &str) -> Result<String> {
    let device: EndpointId = device.parse()?;
    let item = timeout(
        QUERY_TIMEOUT,
        dht.get_mutable_most_recent(device.as_bytes(), Some(SALT)),
    )
    .await?
    .context("Avatar route unavailable")?;
    Ok(decode_locator(device, item.value(), invites::now())?.to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Body {
    Version,
    VersionReply(Option<AvatarVersion>),
    Fetch,
    Record(Option<SharedAvatar>),
    Update(SharedAvatar),
    Ack(Option<AvatarVersion>),
}
impl Body {
    fn validate(&self) -> Result<()> {
        match self {
            Self::VersionReply(Some(v)) | Self::Ack(Some(v)) => v.validate(),
            Self::Record(Some(record)) | Self::Update(record) => record.validate(),
            _ => Ok(()),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Envelope {
    from: String,
    to: String,
    route: String,
    nonce: [u8; 16],
    expiry: u64,
    body: Body,
    signature: Vec<u8>,
}
impl Envelope {
    fn signed_bytes(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "buddy-host-avatar-rpc/1",
            &self.from,
            &self.to,
            &self.route,
            self.nonce,
            self.expiry,
            &self.body,
        ))?)
    }
    fn sign(key: &SecretKey, to: &str, route: &str, nonce: [u8; 16], body: Body) -> Result<Self> {
        body.validate()?;
        let mut wire = Self {
            from: key.public().to_string(),
            to: canonical_id(to)?,
            route: canonical_id(route)?,
            nonce,
            expiry: invites::now() + RPC_TTL,
            body,
            signature: vec![],
        };
        wire.signature = key.sign(&wire.signed_bytes()?).to_bytes().to_vec();
        ensure!(
            serde_json::to_vec(&wire)?.len() <= LIMIT,
            "Avatar message too large"
        );
        Ok(wire)
    }
    fn verify(&self, recipient: &str, authenticated_route: &str) -> Result<()> {
        let sender: EndpointId = self.from.parse()?;
        ensure!(
            sender.to_string() == self.from
                && self.from != recipient
                && self.to == recipient
                && self.route == canonical_id(authenticated_route)?
                && self.route != self.from
                && self.expiry > invites::now()
                && self.expiry <= invites::now().saturating_add(RPC_TTL + 30),
            "Invalid avatar request identity or expiry"
        );
        let signature = Signature::from_bytes(self.signature.as_slice().try_into()?);
        sender
            .verify(&self.signed_bytes()?, &signature)
            .context("Invalid avatar request signature")?;
        self.body.validate()
    }
}

#[derive(Clone)]
struct Service {
    store: Store,
    devices: DeviceStore,
    device_dir: PathBuf,
}
impl Service {
    fn new(store: Store) -> Result<Self> {
        let device_dir = store
            .0
            .parent()
            .context("Missing platform profile")?
            .join("devices");
        Ok(Self {
            store,
            devices: DeviceStore::at(device_dir.clone()),
            device_dir,
        })
    }
    fn endpoint_dir(&self) -> Result<PathBuf> {
        let path = self.store.0.join("host-avatar-endpoint");
        ensure!(!path.is_symlink(), "Linked avatar endpoint directory");
        fs::create_dir_all(&path)?;
        ensure!(!path.is_symlink(), "Linked avatar endpoint directory");
        Ok(path)
    }
    fn key(&self) -> Result<SecretKey> {
        crate::identity(&self.device_dir)
    }
    fn trusted(&self) -> Result<BTreeSet<String>> {
        if !self.store.eligible()? {
            return Ok(BTreeSet::new());
        }
        self.devices.avatar_trusted_devices()
    }
    // Device registry lock spans authorization, local read/merge and response
    // creation. A revocation cannot race a state exchange on the same host.
    fn receive(
        &self,
        authenticated_route: &str,
        local_route: &str,
        data: &[u8],
    ) -> Result<Vec<u8>> {
        ensure!(data.len() <= LIMIT, "Avatar message too large");
        let req: Envelope = serde_json::from_slice(data)?;
        let sender = req.from.clone();
        self.devices.with_trusted_avatar_peer(&sender, || {
            ensure!(self.store.eligible()?, "Profile device revoked");
            let key = self.key()?;
            req.verify(&key.public().to_string(), authenticated_route)?;
            let body = match req.body {
                Body::Version => {
                    Body::VersionReply(self.store.shared_avatar()?.map(|record| record.version))
                }
                Body::Fetch => Body::Record(self.store.shared_avatar()?),
                Body::Update(record) => {
                    self.store.merge_shared_avatar(Some(record))?;
                    Body::Ack(self.store.shared_avatar()?.map(|record| record.version))
                }
                _ => bail!("Unexpected avatar request"),
            };
            Ok(serde_json::to_vec(&Envelope::sign(
                &key,
                &req.from,
                local_route,
                req.nonce,
                body,
            )?)?)
        })
    }
    async fn ask(&self, net: &Transport, peer: &str, route: &str, body: Body) -> Result<Body> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce)?;
        // There is no trust or identity change between building this signed
        // message and checking the reply. Network operations never hold locks.
        let request = self.devices.with_trusted_avatar_peer(peer, || {
            ensure!(self.store.eligible()?, "Profile device revoked");
            Envelope::sign(&self.key()?, peer, &net.local_id(), nonce, body)
        })?;
        let reply = timeout(
            Duration::from_secs(12),
            net.request(route, serde_json::to_vec(&request)?),
        )
        .await??;
        ensure!(reply.len() <= LIMIT, "Oversized avatar response");
        let reply: Envelope = serde_json::from_slice(&reply)?;
        self.devices.with_trusted_avatar_peer(peer, || {
            ensure!(self.store.eligible()?, "Profile device revoked");
            let local = self.key()?.public().to_string();
            reply.verify(&local, route)?;
            ensure!(
                reply.from == peer && reply.nonce == nonce && request.from == local,
                "Avatar response identity mismatch"
            );
            Ok(reply.body)
        })
    }
    // First round trip proves the expected private device controls this route
    // and mutually trusts us. Only then send pixels or ask for them.
    async fn sync_route(&self, net: &Transport, peer: &str, route: &str) -> Result<()> {
        let Body::VersionReply(remote) = self.ask(net, peer, route, Body::Version).await? else {
            bail!("Invalid avatar version reply");
        };
        let local = self.store.shared_avatar()?;
        match local
            .as_ref()
            .map(|record| &record.version)
            .cmp(&remote.as_ref())
        {
            std::cmp::Ordering::Less => {
                let Body::Record(Some(record)) = self.ask(net, peer, route, Body::Fetch).await?
                else {
                    bail!("Avatar record missing");
                };
                ensure!(
                    remote
                        .as_ref()
                        .is_some_and(|version| &record.version >= version),
                    "Stale avatar record"
                );
                self.devices.with_trusted_avatar_peer(peer, || {
                    self.store.merge_shared_avatar(Some(record))
                })?;
            }
            std::cmp::Ordering::Greater => {
                let record = local.context("Missing local avatar")?;
                let Body::Ack(Some(version)) = self
                    .ask(net, peer, route, Body::Update(record.clone()))
                    .await?
                else {
                    bail!("Invalid avatar acknowledgement");
                };
                ensure!(version >= record.version, "Stale avatar acknowledgement");
            }
            std::cmp::Ordering::Equal => {}
        }
        Ok(())
    }
    fn hint(&self, peer: &str) -> Result<PathBuf> {
        Ok(self
            .store
            .0
            .join("host-avatar-routes")
            .join(format!("{}.json", canonical_id(peer)?)))
    }
    async fn sync(&self, net: &Transport, dht: &AsyncDht, peer: &str) -> Result<()> {
        self.devices.with_trusted_avatar_peer(peer, || Ok(()))?;
        // A cached route is merely a routing hint; fresh signed Version reply
        // is always required before any portrait data leaves the device.
        let path = self.hint(peer)?;
        let hint = read::<Option<String>>(&path)
            .ok()
            .flatten()
            .and_then(|v| canonical_id(&v).ok());
        if let Some(route) = hint.as_deref() {
            if self.sync_route(net, peer, route).await.is_ok() {
                return Ok(());
            }
        }
        self.devices.with_trusted_avatar_peer(peer, || Ok(()))?;
        let route = resolve(dht, peer).await?;
        self.sync_route(net, peer, &route).await?;
        self.devices.with_trusted_avatar_peer(peer, || {
            if hint.as_ref() != Some(&route) {
                put(&path, &route)?;
            }
            Ok(())
        })
    }
}
enum Job {
    Published(bool),
    Peer(String, bool),
}
async fn connected(
    service: &Service,
    dht: AsyncDht,
    net: Transport,
    mut incoming: mpsc::Receiver<crate::IncomingRequest>,
) -> Result<()> {
    let mut jobs = JoinSet::new();
    let mut attempted = BTreeMap::<String, Instant>::new();
    let mut active = BTreeSet::new();
    let mut reachable = BTreeSet::new();
    let mut publishing = false;
    let mut publish_at = Instant::now();
    let mut ticker = tokio::time::interval(Duration::from_secs(3));
    loop {
        tokio::select! {
            req=incoming.recv()=>{
                let Some(req)=req else{break;};
                if let Ok(reply)=service.receive(&req.peer,&net.local_id(),&req.bytes){let _=req.reply.send(reply);}
            }
            job=jobs.join_next(),if !jobs.is_empty()=>{
                match job {
                    Some(Ok(Job::Published(success)))=>{publishing=false;publish_at=Instant::now()+Duration::from_secs(if success{120}else{20});}
                    Some(Ok(Job::Peer(peer,success)))=>{active.remove(&peer);if success{reachable.insert(peer);}else{reachable.remove(&peer);}}
                    Some(Err(error))=>return Err(error.into()),
                    None=>{}
                }
            }
            _=ticker.tick()=>{
                let peers=service.trusted()?;
                if peers.is_empty(){break;}
                attempted.retain(|id,_|peers.contains(id));
                reachable.retain(|id|peers.contains(id));
                if !publishing && Instant::now()>=publish_at {
                    publishing=true;let dht=dht.clone();let key=service.key()?;let route=net.endpoint().id();
                    jobs.spawn(async move{Job::Published(publish(&dht,&key,route).await.is_ok())});
                }
                let mut peers=peers.into_iter().collect::<Vec<_>>();
                peers.sort_by_key(|peer|attempted.get(peer).copied());
                for peer in peers {
                    if active.len()>=MAX_PEERS_IN_FLIGHT{break;}
                    let interval=Duration::from_secs(if reachable.contains(&peer){6}else{15});
                    if active.contains(&peer)||attempted.get(&peer).is_some_and(|t|t.elapsed()<interval){continue;}
                    active.insert(peer.clone());attempted.insert(peer.clone(),Instant::now());
                    let service=service.clone();let net=net.clone();let dht=dht.clone();
                    jobs.spawn(async move{let success=service.sync(&net,&dht,&peer).await.is_ok();Job::Peer(peer,success)});
                }
            }
        }
    }
    jobs.abort_all();
    net.close().await;
    Ok(())
}
/// One task is owned by the host Social worker, not by a game. If networking
/// is disabled or the worker shuts down, the caller aborts this task.
pub(super) async fn run(store: Store) {
    let Ok(service) = Service::new(store) else {
        return;
    };
    loop {
        if service.trusted().is_ok_and(|peers| !peers.is_empty()) {
            let dht = timeout(
                QUERY_TIMEOUT,
                tokio::task::spawn_blocking(|| Dht::builder().port(0).build()),
            )
            .await;
            if let Ok(Ok(Ok(dht))) = dht
                && let Ok(path) = service.endpoint_dir()
            {
                if let Ok((net, incoming)) =
                    Transport::open_protocol(&path, ALPN, "buddy-host-avatar").await
                {
                    let _ = connected(&service, dht.as_async(), net, incoming).await;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::{Endpoint, EndpointAddr, address_lookup::memory::MemoryLookup, endpoint::presets};
    fn service(root: &Path) -> Result<Service> {
        let s = Service::new(Store::at(root.join("social")))?;
        s.devices.id()?;
        Ok(s)
    }
    async fn transport(
        key: SecretKey,
        routes: MemoryLookup,
        alpn: &'static [u8],
    ) -> Result<(Transport, mpsc::Receiver<crate::IncomingRequest>)> {
        let ep = Endpoint::builder(presets::Minimal)
            .secret_key(key)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")?
            .alpns(vec![alpn.to_vec()])
            .bind()
            .await?;
        routes.set_endpoint_info(EndpointAddr::new(ep.id()).with_ip_addr(ep.bound_sockets()[0]));
        ep.address_lookup()?.add(routes);
        Ok(Transport::serve_protocol(ep, alpn))
    }
    fn dht(bootstrap: &[String]) -> Result<AsyncDht> {
        Ok(Dht::builder()
            .bootstrap(bootstrap)
            .bind_address(std::net::Ipv4Addr::LOCALHOST)
            .port(0)
            .build()?
            .as_async())
    }
    #[test]
    fn locator_and_envelope_require_exact_device_route_expiry_and_signature() -> Result<()> {
        let device = SecretKey::generate();
        let wrong = SecretKey::generate();
        let route = SecretKey::generate().public();
        let receiver = SecretKey::generate().public().to_string();
        let now = invites::now();
        let bytes = locator(&device, route, now + LOCATOR_TTL);
        assert_eq!(bytes.len(), 108);
        assert_eq!(decode_locator(device.public(), &bytes, now)?, route);
        assert!(decode_locator(wrong.public(), &bytes, now).is_err());
        assert!(decode_locator(device.public(), &bytes, now + LOCATOR_TTL).is_err());
        let mut tampered = bytes;
        tampered[12] ^= 1;
        assert!(decode_locator(device.public(), &tampered, now).is_err());
        let message = Envelope::sign(
            &device,
            &receiver,
            &route.to_string(),
            [3; 16],
            Body::Version,
        )?;
        message.verify(&receiver, &route.to_string())?;
        assert!(
            message
                .verify(&wrong.public().to_string(), &route.to_string())
                .is_err()
        );
        assert!(
            message
                .verify(&receiver, &wrong.public().to_string())
                .is_err()
        );
        let mut forged = message.clone();
        forged.body = Body::Fetch;
        assert!(forged.verify(&receiver, &route.to_string()).is_err());
        let mut expired = message;
        expired.expiry = now.saturating_sub(1);
        expired.signature = device.sign(&expired.signed_bytes()?).to_bytes().to_vec();
        assert!(expired.verify(&receiver, &route.to_string()).is_err());
        Ok(())
    }
    #[test]
    fn revoked_avatar_device_stays_denied_even_with_stale_legacy_grant() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = service(&tmp.path().join("a"))?;
        let b = service(&tmp.path().join("b"))?;
        let bid = b.devices.id()?;
        a.devices.test_avatar_confirm_device(&bid)?;
        a.devices.forget(&bid)?;
        // Model an interrupted legacy cleanup; avatar trust must honor the
        // durable tombstone even if the historical pair lookup sees a grant.
        let game = a.device_dir.join("games").join("legacy");
        fs::create_dir_all(game.join("pair"))?;
        fs::write(game.join("initialized"), b"1")?;
        fs::write(game.join("pair").join(&bid), b"1")?;
        assert!(a.devices.trusted_devices()?.contains(&bid));
        assert!(!a.devices.avatar_trusted_devices()?.contains(&bid));
        let route = SecretKey::generate().public().to_string();
        let to = a.devices.id()?;
        let request = Envelope::sign(&b.key()?, &to, &route, [1; 16], Body::Fetch)?;
        assert!(
            a.receive(
                &route,
                &SecretKey::generate().public().to_string(),
                &serde_json::to_vec(&request)?
            )
            .is_err()
        );
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn host_avatars_cross_game_endpoints_and_no_worker_over_local_dht() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = service(&tmp.path().join("a"))?;
        let b = service(&tmp.path().join("b"))?;
        let c = service(&tmp.path().join("c_no_worker"))?;
        let outsider = service(&tmp.path().join("outsider"))?;
        let (aid, bid, cid) = (a.devices.id()?, b.devices.id()?, c.devices.id()?);
        for (x, y) in [(&a, &b), (&a, &c), (&b, &c)] {
            x.devices.test_avatar_confirm_device(&y.devices.id()?)?;
            y.devices.test_avatar_confirm_device(&x.devices.id()?)?;
        }
        let routes = MemoryLookup::new();
        // Distinct game ALPN endpoints remain active on the existing device keys.
        // C intentionally has no game endpoint at all.
        let (game_a, _game_a_rx) = transport(a.key()?, routes.clone(), b"game-only-a").await?;
        let (game_b, _game_b_rx) = transport(b.key()?, routes.clone(), b"game-only-b").await?;
        let (an, ar) =
            transport(crate::identity(&a.endpoint_dir()?)?, routes.clone(), ALPN).await?;
        let (bn, br) =
            transport(crate::identity(&b.endpoint_dir()?)?, routes.clone(), ALPN).await?;
        let (cn, cr) =
            transport(crate::identity(&c.endpoint_dir()?)?, routes.clone(), ALPN).await?;
        assert_ne!(an.local_id(), game_a.local_id());
        assert_ne!(an.local_id(), a.store.route_id()?);
        assert_ne!(bn.local_id(), game_b.local_id());
        assert_ne!(cn.local_id(), cid);
        let testnet = mainline::Testnet::builder(3).build()?;
        let ad = dht(&testnet.bootstrap)?;
        let bd = dht(&testnet.bootstrap)?;
        let cd = dht(&testnet.bootstrap)?;
        publish(&ad, &a.key()?, an.endpoint().id()).await?;
        publish(&bd, &b.key()?, bn.endpoint().id()).await?;
        publish(&cd, &c.key()?, cn.endpoint().id()).await?;
        assert_eq!(resolve(&cd, &aid).await?, an.local_id());
        assert_eq!(resolve(&ad, &bid).await?, bn.local_id());
        assert_eq!(resolve(&bd, &cid).await?, cn.local_id());
        let first = Avatar::from_rgba(&[8; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        let next = Avatar::from_rgba(&[18; AVATAR_SIDE * AVATAR_SIDE * 4])?;
        a.store.set_avatar(&first)?;
        let mut servers = Vec::new();
        for (service, dht, net, incoming) in [
            (a.clone(), ad.clone(), an.clone(), ar),
            (b.clone(), bd.clone(), bn.clone(), br),
            (c.clone(), cd.clone(), cn.clone(), cr),
        ] {
            servers.push(tokio::spawn(async move {
                connected(&service, dht, net, incoming).await
            }));
        }
        // The actual host scheduler must converge without manually triggering
        // an exchange (and without game Replica or public friendship).
        timeout(Duration::from_secs(35), async {
            loop {
                if b.store.avatar().is_ok_and(|v| v.as_ref() == Some(&first))
                    && c.store.avatar().is_ok_and(|v| v.as_ref() == Some(&first))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
        c.store.set_avatar(&first)?;
        c.store.set_avatar(&next)?;
        timeout(Duration::from_secs(35), async {
            loop {
                if a.store.avatar().is_ok_and(|v| v.as_ref() == Some(&next))
                    && b.store.avatar().is_ok_and(|v| v.as_ref() == Some(&next))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
        let reopened = Store::at(tmp.path().join("c_no_worker/social"));
        assert_eq!(reopened.avatar()?, Some(next.clone()));
        a.store.set_avatar(&first)?;
        assert_eq!(a.store.avatar()?, Some(next));
        let target = aid.as_str();
        let stranger_route = SecretKey::generate().public().to_string();
        let unknown = Envelope::sign(
            &outsider.key()?,
            target,
            &stranger_route,
            [7; 16],
            Body::Fetch,
        )?;
        assert!(
            a.receive(
                &stranger_route,
                &an.local_id(),
                &serde_json::to_vec(&unknown)?
            )
            .is_err()
        );
        let authorized = Envelope::sign(&b.key()?, target, &bn.local_id(), [8; 16], Body::Fetch)?;
        assert!(
            a.receive(
                &cn.local_id(),
                &an.local_id(),
                &serde_json::to_vec(&authorized)?
            )
            .is_err()
        );
        a.devices.forget(&bid)?;
        assert!(
            a.receive(
                &bn.local_id(),
                &an.local_id(),
                &serde_json::to_vec(&authorized)?
            )
            .is_err()
        );
        assert!(!a.devices.avatar_trusted_devices()?.contains(&bid));
        // Host exchange never creates or changes a game's recording grants,
        // never adds a friend and never expands the personal trusted roster.
        for s in [&a, &b, &c] {
            assert!(s.store.friends()?.is_empty());
            assert!(!s.device_dir.join("games").exists());
        }
        assert_eq!(b.devices.avatar_trusted_devices()?.len(), 2);
        assert_eq!(c.devices.avatar_trusted_devices()?.len(), 2);
        for j in servers {
            j.abort();
        }
        for n in [an, bn, cn, game_a, game_b] {
            n.close().await;
        }
        Ok(())
    }
}
