//! Host-owned private avatar transport. This endpoint has a separate Iroh key
//! and ALPN from both games and public Social; the existing device key signs
//! a short-lived discovery locator and every request/reply. No game grant,
//! friend roster, public profile ID, account identifier or image is in discovery.
use super::*;
use crate::chat::replication as private_chat;
use crate::replica::DeviceStore;
#[path = "host_chat.rs"]
mod host_chat;
#[path = "host_recording.rs"]
mod host_recording;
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
    Chat(private_chat::Call),
    ChatReply(private_chat::Reply),
    Recording(host_recording::Call),
    RecordingReply(host_recording::Reply),
}
impl Body {
    fn limit(&self) -> usize {
        if matches!(self, Self::RecordingReply(host_recording::Reply::Range(_))) {
            crate::RANGE_REPLY
        } else if matches!(
            self,
            Self::Chat(_) | Self::ChatReply(_) | Self::Recording(_) | Self::RecordingReply(_)
        ) {
            crate::MAX_BYTES
        } else {
            LIMIT
        }
    }
    fn validate(&self) -> Result<()> {
        match self {
            Self::VersionReply(Some(v)) | Self::Ack(Some(v)) => v.validate(),
            Self::Record(Some(record)) | Self::Update(record) => record.validate(),
            Self::Chat(call) => call.validate(),
            Self::ChatReply(reply) => reply.validate(),
            Self::Recording(call) => call.validate(),
            Self::RecordingReply(reply) => reply.validate(),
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
    // Optional negotiation hint only; old parsers ignore it and old signed
    // avatar bodies remain identical. No data are exchanged before the
    // signed, mutually authenticated Version response succeeds.
    #[serde(default)]
    private_chat: bool,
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
            private_chat: true,
        };
        wire.signature = key.sign(&wire.signed_bytes()?).to_bytes().to_vec();
        ensure!(
            serde_json::to_vec(&wire)?.len() <= wire.body.limit(),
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
pub(super) struct Service {
    store: Store,
    devices: DeviceStore,
    device_dir: PathBuf,
    chat_cursors: Arc<Mutex<BTreeMap<String, String>>>,
    public_net: Option<Transport>,
    connected: Arc<Mutex<Option<(Transport, AsyncDht)>>>,
    recording_jobs: Arc<Mutex<host_recording::Jobs>>,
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
            chat_cursors: Default::default(),
            public_net: None,
            connected: Default::default(),
            recording_jobs: Default::default(),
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
        ensure!(data.len() <= crate::MAX_BYTES, "Private message too large");
        let req: Envelope = serde_json::from_slice(data)?;
        ensure!(data.len() <= req.body.limit(), "Private message too large");
        let sender = req.from.clone();
        self.devices.with_trusted_avatar_peer(&sender, || {
            ensure!(self.store.eligible()?, "Profile device revoked");
            let key = self.key()?;
            req.verify(&key.public().to_string(), authenticated_route)?;
            let body = match req.body {
                Body::Version => Body::VersionReply(
                    self.store
                        .shared_avatar()
                        .ok()
                        .flatten()
                        .map(|record| record.version),
                ),
                Body::Fetch => Body::Record(self.store.shared_avatar()?),
                Body::Update(record) => {
                    self.store.merge_shared_avatar(Some(record))?;
                    Body::Ack(self.store.shared_avatar()?.map(|record| record.version))
                }
                Body::Chat(call) => Body::ChatReply(self.chat_reply(call)?),
                Body::Recording(call) => Body::RecordingReply(self.recording_call(&sender, call)?),
                _ => bail!("Unexpected private request"),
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
        Ok(self.ask_with_caps(net, peer, route, body).await?.0)
    }
    async fn ask_with_caps(
        &self,
        net: &Transport,
        peer: &str,
        route: &str,
        body: Body,
    ) -> Result<(Body, bool)> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce)?;
        // There is no trust or identity change between building this signed
        // message and checking the reply. Network operations never hold locks.
        let request = self.devices.with_trusted_avatar_peer(peer, || {
            ensure!(self.store.eligible()?, "Profile device revoked");
            Envelope::sign(&self.key()?, peer, &net.local_id(), nonce, body)
        })?;
        let response_limit = if matches!(
            &request.body,
            Body::Recording(host_recording::Call::Range { .. })
        ) {
            crate::RANGE_REPLY
        } else {
            crate::MAX_BYTES
        };
        let reply = timeout(
            Duration::from_secs(12),
            net.request_bounded(route, serde_json::to_vec(&request)?, response_limit),
        )
        .await??;
        ensure!(reply.len() <= response_limit, "Oversized private response");
        let size = reply.len();
        let reply: Envelope = serde_json::from_slice(&reply)?;
        ensure!(size <= reply.body.limit(), "Oversized private response");
        self.devices.with_trusted_avatar_peer(peer, || {
            ensure!(self.store.eligible()?, "Profile device revoked");
            let local = self.key()?.public().to_string();
            reply.verify(&local, route)?;
            ensure!(
                reply.from == peer && reply.nonce == nonce && request.from == local,
                "Avatar response identity mismatch"
            );
            Ok((reply.body, reply.private_chat))
        })
    }
    // First round trip proves the expected private device controls this route
    // and mutually trusts us. Only then send pixels or ask for them.
    async fn sync_route(&self, net: &Transport, peer: &str, route: &str) -> Result<()> {
        let (Body::VersionReply(remote), chat_supported) =
            self.ask_with_caps(net, peer, route, Body::Version).await?
        else {
            bail!("Invalid avatar version reply");
        };
        let avatar_result = async {
            let local = self.store.shared_avatar()?;
            match local
                .as_ref()
                .map(|record| &record.version)
                .cmp(&remote.as_ref())
            {
                std::cmp::Ordering::Less => {
                    let Body::Record(Some(record)) =
                        self.ask(net, peer, route, Body::Fetch).await?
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
        .await;
        if chat_supported {
            // The chat exchange is independent of portrait delivery.
            // A changed conversation retries on the next scheduled round.
            let _ = self.sync_private_chat(net, peer, route).await;
        }
        avatar_result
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
    *service.connected.lock().unwrap() = Some((net.clone(), dht.clone()));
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
                service.reap_recordings(&peers);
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
    *service.connected.lock().unwrap() = None;
    service.recording_jobs.lock().unwrap().clear();
    net.close().await;
    Ok(())
}
/// One task is owned by the host Social worker, not by a game. If networking
/// is disabled or the worker shuts down, the caller aborts this task.
pub(super) async fn run(service: Service) {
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
        // Simulate an older avatar client without the new capability hint.
        let mut legacy = serde_json::to_value(&message)?;
        legacy.as_object_mut().unwrap().remove("private_chat");
        let legacy: Envelope = serde_json::from_value(legacy)?;
        assert!(!legacy.private_chat);
        legacy.verify(&receiver, &route.to_string())?;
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
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn private_chat_reconciles_real_friend_delivery_after_offline_reconnect() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let sender = service(&tmp.path().join("friend"))?;
        let mut mac = service(&tmp.path().join("mac"))?;
        let deck = service(&tmp.path().join("deck"))?;
        let friend = sender.store.id()?;
        let mid = mac.store.id()?;
        let md = mac.devices.id()?;
        let dd = deck.devices.id()?;
        mac.devices.test_avatar_confirm_device(&dd)?;
        deck.devices.test_avatar_confirm_device(&md)?;
        mac.store.test_confirm_friend(&sender.store)?;
        sender.store.test_confirm_friend(&mac.store)?;
        // Existing own-device roster synchronization happened before the Deck
        // went offline. The new sync must not create another friendship.
        deck.store
            .merge_directory(&md, mac.store.directory()?, &BTreeSet::from([md.clone()]))?;
        assert_eq!(deck.store.friends()?.len(), 1);
        let routes = MemoryLookup::new();
        let (sn, mut sr) =
            transport(crate::identity(&sender.store.0)?, routes.clone(), PROTOCOL).await?;
        let (mr, mut mac_rx) =
            transport(crate::identity(&mac.store.0)?, routes.clone(), PROTOCOL).await?;
        mac.public_net = Some(mr.clone());
        let provider = sender.store.clone();
        let sending = tokio::spawn(async move {
            let mut inbox = Inbox::new();
            while let Some(req) = sr.recv().await {
                let call: super::super::Call = serde_json::from_slice(&req.bytes)?;
                let result = inbox.receive(&provider, &req.peer, call)?;
                let _ = req.reply.send(serde_json::to_vec(&result)?);
            }
            Ok::<_, anyhow::Error>(())
        });
        let m = mac.store.clone();
        let receiving = tokio::spawn(async move {
            let mut inbox = Inbox::new();
            while let Some(req) = mac_rx.recv().await {
                let call: super::super::Call = serde_json::from_slice(&req.bytes)?;
                let result = inbox.receive(&m, &req.peer, call)?;
                let bytes = serde_json::to_vec(&result)?;
                let _ = req.reply.send(bytes);
            }
            Ok::<_, anyhow::Error>(())
        });
        // Real authenticated public chat send and delivery ACK, while Deck is
        // offline (no own-device transport started yet).
        let txt =
            sender
                .store
                .chat()
                .queue(&mid, chat::Payload::Text("Read one device".into()), true)?;
        send_message(sender.store.clone(), sn.clone(), &mid, txt.clone()).await?;
        // Oversized legacy private history: prior private_bundle would drop all.
        for n in 0..18 {
            let wire = sender.store.chat().queue(
                &mid,
                chat::Payload::Text(format!("{n}: {}", "x".repeat(900))),
                true,
            )?;
            send_message(sender.store.clone(), sn.clone(), &mid, wire).await?;
        }
        let export = tmp.path().join("export");
        fs::create_dir(&export)?;
        let source = export.join("match.bin");
        let fixture = vec![42u8; 2 * chat::WIDE_BYTES + 13];
        fs::write(&source, &fixture)?;
        // Large card: 5 bounded 1 KiB icons plus inventory. Deliberately
        // requires multiple private chunks, and its metadata stays lazy.
        let mut icon = vec![0u8; 1024];
        icon[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        icon[8..12].copy_from_slice(&13u32.to_be_bytes());
        icon[12..16].copy_from_slice(b"IHDR");
        icon[16..20].copy_from_slice(&32u32.to_be_bytes());
        icon[20..24].copy_from_slice(&32u32.to_be_bytes());
        let hex = icon.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let card = sender.store.chat().stage_share_with_inventory(
            &export,
            &source,
            "dota2".into(),
            "dota-match-v1".into(),
            "CHC test".into(),
            vec![],
            (0..5)
                .map(|i| chat::ShareCell {
                    label: format!("Item {i}"),
                    value: "Slot".into(),
                    tooltip: None,
                    icon_key: None,
                    icon_png_hex: Some(hex.clone()),
                })
                .collect(),
            None,
            vec![chat::ShareSeries {
                label: "Gold".into(),
                unit: "g".into(),
                points: vec![(0, 1), (1000, 2)],
            }],
            Some(chat::InventoryTimeline {
                items: vec!["Boots".into(), "Blink".into()],
                icons: BTreeMap::from([(0, hex.clone()), (1, hex)]),
                changes: vec![(0, 0, Some(0)), (1000, 0, Some(1))],
            }),
        )?;
        let sw = sender
            .store
            .chat()
            .queue(&mid, chat::Payload::Share(card.clone()), true)?;
        send_message(sender.store.clone(), sn.clone(), &mid, sw.clone()).await?;
        assert!(
            sender
                .store
                .chat()
                .history(&mid)?
                .iter()
                .all(|m| m.delivered)
        );
        mac.store
            .chat()
            .mark_read(&friend, &BTreeSet::from([txt.id.clone()]))?;
        let incoming = mac.store.chat().history(&friend)?;
        assert_eq!(incoming.len(), 20);
        assert!(
            incoming
                .iter()
                .any(|m| m.payload == chat::Payload::Share(card.clone()))
        );
        assert!(
            mac.store
                .chat()
                .export_history(&BTreeSet::from([friend.clone()]), 12 * 1024)
                .is_err()
        );
        assert!(
            mac.store.chat().private_entries(&friend)?[&format!("i{}", sw.id)].size
                > private_chat::CHUNK_BYTES
        );
        assert!(deck.store.chat().history(&friend)?.is_empty());
        // A replay of the public delivery returns only the same delivery ID;
        // it cannot tell the sender the Mac already read the message.
        let ack = super::super::ask(
            &sn,
            &mac.store.route_id()?,
            &super::super::Call::Chat(txt.clone(), sender.store.proof()?),
        )
        .await?;
        assert!(matches!(ack,super::super::Reply::ChatAck(ref id,_) if id==&txt.id));
        assert!(
            serde_json::to_value(&ack)?["ChatAck"]
                .as_array()
                .is_some_and(|v| v.len() == 2)
        );
        assert!(sender.store.chat().read_markers(&mid)?.is_empty());

        // Reconnect Deck over actual authenticated QUIC own-device endpoint,
        // without any game worker or public inbox on Deck.
        let (mn, mut mx) =
            transport(crate::identity(&mac.endpoint_dir()?)?, routes.clone(), ALPN).await?;
        let (dn, mut dx) = transport(
            crate::identity(&deck.endpoint_dir()?)?,
            routes.clone(),
            ALPN,
        )
        .await?;
        let m = mac.clone();
        let mn1 = mn.clone();
        let ms = tokio::spawn(async move {
            while let Some(req) = mx.recv().await {
                if let Ok(bytes) = m.receive(&req.peer, &mn1.local_id(), &req.bytes) {
                    let _ = req.reply.send(bytes);
                }
            }
        });
        let d = deck.clone();
        let dn1 = dn.clone();
        let ds = tokio::spawn(async move {
            while let Some(req) = dx.recv().await {
                if let Ok(bytes) = d.receive(&req.peer, &dn1.local_id(), &req.bytes) {
                    let _ = req.reply.send(bytes);
                }
            }
        });
        let started = Instant::now();
        deck.sync_route(&dn, &md, &mn.local_id()).await?;
        assert_eq!(deck.store.chat().history(&friend)?, incoming);
        assert_eq!(
            deck.store.chat().read_markers(&friend)?,
            BTreeSet::from([txt.id.clone()])
        );
        assert!(
            deck.store
                .chat()
                .cached_share(&friend, &card, true)?
                .is_none()
        );
        eprintln!(
            "private history: {} messages, {:?}, card bytes {}",
            incoming.len(),
            started.elapsed(),
            deck.store.chat().private_entries(&friend)?[&format!("i{}", sw.id)].size
        );

        // A different device subsequently reads the card. State must merge
        // in BOTH directions, survive restart and never regress on replay.
        deck.store
            .chat()
            .mark_read(&friend, &BTreeSet::from([sw.id.clone()]))?;
        let reopened = Store::at(deck.store.0.clone());
        assert!(reopened.chat().read_markers(&friend)?.contains(&sw.id));
        mac.sync_route(&mn, &dd, &dn.local_id()).await?;
        assert_eq!(
            mac.store.chat().read_markers(&friend)?,
            BTreeSet::from([txt.id.clone(), sw.id.clone()])
        );
        deck.sync_route(&dn, &md, &mn.local_id()).await?;
        assert_eq!(deck.store.chat().history(&friend)?.len(), 20);
        assert_eq!(
            deck.store.chat().read_markers(&friend)?,
            mac.store.chat().read_markers(&friend)?
        );
        assert!(sender.store.chat().read_markers(&mid)?.is_empty());

        // Actual explicit View on Deck with no public sender access: Mac has
        // not opened/cached the attachment either. Its authenticated private
        // proxy acquires the exact grant from the sender, then ranges it to Deck.
        assert!(
            mac.store
                .chat()
                .cached_share(&friend, &card, true)?
                .is_none()
        );
        let testnet = mainline::Testnet::builder(3).build()?;
        let discovery = dht(&testnet.bootstrap)?;
        *deck.connected.lock().unwrap() = Some((dn.clone(), discovery));
        put(&deck.hint(&md)?, &mn.local_id())?;
        let progress = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let started = Instant::now();
        let path = deck
            .download_private(
                friend.clone(),
                card.clone(),
                progress.clone(),
                tokio_util::sync::CancellationToken::new(),
            )
            .await?;
        assert_eq!(fs::read(path)?, fixture);
        assert!(
            mac.store
                .chat()
                .cached_share(&friend, &card, true)?
                .is_some()
        );
        assert_eq!(progress.load(std::sync::atomic::Ordering::Relaxed), 99);
        assert!(mac.recording_jobs.lock().unwrap().is_empty());
        eprintln!(
            "private lazy recording through controller: {} bytes, {:?}",
            fixture.len(),
            started.elapsed()
        );
        // Explicit cancellation is bound to the same trusted caller's ID.
        let token = chat::new_message_id()?;
        let recording = host_recording::Recording::from_card(friend.clone(), &card);
        let begin = deck
            .ask(
                &dn,
                &md,
                &mn.local_id(),
                Body::Recording(host_recording::Call::Begin {
                    id: token.clone(),
                    recording,
                }),
            )
            .await?;
        assert!(matches!(
            begin,
            Body::RecordingReply(host_recording::Reply::Preparing(_))
        ));
        let cancel = deck
            .ask(
                &dn,
                &md,
                &mn.local_id(),
                Body::Recording(host_recording::Call::Cancel { id: token }),
            )
            .await?;
        assert!(matches!(
            cancel,
            Body::RecordingReply(host_recording::Reply::Cancelled)
        ));
        assert!(mac.recording_jobs.lock().unwrap().is_empty());

        // Device and friend trust are unrelated: the confirmed external
        // friend cannot request the private catalog or marker state.
        let catalog = Body::Chat(private_chat::Call::Catalog { after: None });
        let outsider_route = SecretKey::generate().public().to_string();
        let forged = Envelope::sign(
            &sender.key()?,
            &md,
            &outsider_route,
            [5; 16],
            catalog.clone(),
        )?;
        assert!(
            mac.receive(
                &outsider_route,
                &mn.local_id(),
                &serde_json::to_vec(&forged)?
            )
            .is_err()
        );
        assert!(
            serde_json::from_slice::<super::super::Call>(&serde_json::to_vec(&catalog)?).is_err()
        );
        let old_request = Envelope::sign(&deck.key()?, &md, &dn.local_id(), [9; 16], catalog)?;
        assert!(
            mac.receive(
                &dn.local_id(),
                &mn.local_id(),
                &serde_json::to_vec(&old_request)?
            )
            .is_ok()
        );
        mac.devices.forget(&dd)?;
        assert!(
            mac.receive(
                &dn.local_id(),
                &mn.local_id(),
                &serde_json::to_vec(&old_request)?
            )
            .is_err()
        );

        receiving.abort();
        sending.abort();
        ms.abort();
        ds.abort();
        for n in [sn, mr, mn, dn] {
            n.close().await;
        }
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
