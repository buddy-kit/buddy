//! Lazy, explicit View of a received attachment on a paired follower.
//! The controlling device acquires it through its existing friend grant,
//! verifies the digest and offers bounded ranges only to the requesting
//! trusted device. No credential copying, external read receipt, or new grant.
use super::*;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicU8, Ordering};
use tokio_util::sync::CancellationToken;

const MAX_JOBS: usize = 4;
const IDLE: Duration = Duration::from_secs(35);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recording {
    peer: String,
    reference: String,
    digest: String,
    size: u64,
}
fn valid_hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
impl Recording {
    pub(super) fn from_card(peer: String, card: &chat::ShareCard) -> Self {
        Self {
            peer,
            reference: card.recording_ref.clone(),
            digest: card.blake3.clone(),
            size: card.size_bytes,
        }
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            canonical_id(&self.peer)? == self.peer
                && !self.reference.is_empty()
                && self.reference.len() <= 128
                && self
                    .reference
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                && valid_hex(&self.digest, 64)
                && (1..=chat::MAX_SHARE_BYTES).contains(&self.size),
            "Invalid private recording"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) enum Call {
    Begin { id: String, recording: Recording },
    Poll { id: String },
    Range { id: String, offset: u64 },
    Cancel { id: String },
}
impl Call {
    pub fn validate(&self) -> Result<()> {
        let id = match self {
            Self::Begin { id, recording } => {
                recording.validate()?;
                id
            }
            Self::Poll { id } | Self::Cancel { id } => id,
            Self::Range { id, offset } => {
                ensure!(
                    *offset < chat::MAX_SHARE_BYTES && *offset % (chat::WIDE_BYTES as u64) == 0,
                    "Invalid own recording range"
                );
                id
            }
        };
        ensure!(valid_hex(id, 32), "Invalid private transfer ID");
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) enum Reply {
    Preparing(u8),
    Ready,
    Unavailable,
    Range(chat::ShareChunk),
    Cancelled,
}
impl Reply {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Preparing(p) => ensure!(*p <= 99, "Invalid prepare progress"),
            Self::Range(c) => ensure!(
                c.offset < chat::MAX_SHARE_BYTES
                    && !c.bytes_hex.is_empty()
                    && c.bytes_hex.len() <= 2 * chat::WIDE_BYTES
                    && c.bytes_hex.len() % 2 == 0
                    && c.bytes_hex
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')),
                "Invalid own recording chunk"
            ),
            _ => {}
        }
        Ok(())
    }
}
#[derive(Clone)]
struct Ready {
    path: PathBuf,
    modified: std::time::SystemTime,
}
pub(super) struct Job {
    recording: Recording,
    last: Instant,
    progress: Arc<AtomicU8>,
    result: Arc<Mutex<Option<Result<Ready>>>>,
    worker: tokio::task::JoinHandle<()>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.worker.abort();
    }
}
pub(super) type Jobs = BTreeMap<(String, String), Job>;

impl Service {
    pub(in crate::social) fn has_paired_devices(&self) -> bool {
        self.trusted().is_ok_and(|peers| !peers.is_empty())
    }
    pub(in crate::social) fn host(store: Store, public: Transport) -> Result<Self> {
        let mut service = Self::new(store)?;
        service.public_net = Some(public);
        Ok(service)
    }
    pub(super) fn reap_recordings(&self, peers: &BTreeSet<String>) {
        self.recording_jobs
            .lock()
            .unwrap()
            .retain(|(device, _), j| peers.contains(device) && j.last.elapsed() < IDLE);
    }
    fn received_card(&self, recording: &Recording) -> Result<chat::ShareCard> {
        let _lock = self.store.lock()?;
        ensure!(
            self.store.eligible()? && self.store.roster()?.friends.contains_key(&recording.peer),
            "Recording access revoked"
        );
        self.store.chat().received_card(
            &recording.peer,
            &recording.reference,
            &recording.digest,
            recording.size,
        )
    }
    fn job_status(job: &Job) -> Reply {
        match job.result.lock().unwrap().as_ref() {
            None => Reply::Preparing(job.progress.load(Ordering::Relaxed).min(99)),
            Some(Ok(_)) => Reply::Ready,
            Some(Err(_)) => Reply::Unavailable,
        }
    }
    pub(super) fn recording_call(&self, device: &str, call: Call) -> Result<Reply> {
        // Outer receive() holds the paired-device authorization lock and
        // verifies the signed request. Every range additionally rechecks the
        // original friend/card; transfer IDs belong to one device only.
        call.validate()?;
        let mut jobs = self.recording_jobs.lock().unwrap();
        match call {
            Call::Begin { id, recording } => {
                let card = self.received_card(&recording)?;
                let key = (device.to_owned(), id);
                if let Some(job) = jobs.get_mut(&key) {
                    ensure!(recording == job.recording, "Private transfer ID collision");
                    job.last = Instant::now();
                    return Ok(Self::job_status(job));
                }
                ensure!(jobs.len() < MAX_JOBS, "Too many private recording requests");
                let progress = Arc::new(AtomicU8::new(0));
                let progress_out = progress.clone();
                let result = Arc::new(Mutex::new(None));
                let result_out = result.clone();
                let store = self.store.clone();
                let public = self.public_net.clone();
                let peer = recording.peer.clone();
                let worker = tokio::spawn(async move {
                    let result = async {
                        let cached = store.chat().cached_share(&peer, &card, true)?;
                        let path = if let Some(path) = cached {
                            path
                        } else {
                            ensure!(
                                store.authoritative()?,
                                "Owning device has no cached recording"
                            );
                            let net = public.context("Public recording service unavailable")?;
                            timeout(
                                Duration::from_secs(180),
                                download_recording(
                                    store.clone(),
                                    net,
                                    peer,
                                    card.clone(),
                                    progress_out.clone(),
                                ),
                            )
                            .await??
                        };
                        let meta = path.symlink_metadata()?;
                        ensure!(
                            meta.is_file()
                                && !meta.file_type().is_symlink()
                                && meta.len() == card.size_bytes,
                            "Invalid received recording"
                        );
                        Ok(Ready {
                            path,
                            modified: meta.modified()?,
                        })
                    }
                    .await;
                    *result_out.lock().unwrap() = Some(result);
                });
                jobs.insert(
                    key,
                    Job {
                        recording,
                        last: Instant::now(),
                        progress,
                        result,
                        worker,
                    },
                );
                Ok(Reply::Preparing(0))
            }
            Call::Cancel { id } => {
                jobs.remove(&(device.to_owned(), id));
                Ok(Reply::Cancelled)
            }
            Call::Poll { ref id } | Call::Range { ref id, .. } => {
                let job = jobs
                    .get_mut(&(device.to_owned(), id.clone()))
                    .context("Unknown private transfer")?;
                let _card = self.received_card(&job.recording)?;
                job.last = Instant::now();
                match call {
                    Call::Poll { .. } => Ok(Self::job_status(job)),
                    Call::Range { offset, .. } => {
                        let ready = job
                            .result
                            .lock()
                            .unwrap()
                            .as_ref()
                            .and_then(|v| v.as_ref().ok())
                            .cloned()
                            .context("Private recording not ready")?;
                        let meta = ready.path.symlink_metadata()?;
                        ensure!(
                            meta.is_file()
                                && !meta.file_type().is_symlink()
                                && meta.len() == job.recording.size
                                && meta.modified()? == ready.modified
                                && offset < job.recording.size,
                            "Private recording changed"
                        );
                        let mut file = fs::File::open(&ready.path)?;
                        file.seek(SeekFrom::Start(offset))?;
                        let size =
                            (job.recording.size - offset).min(chat::WIDE_BYTES as u64) as usize;
                        let mut bytes = vec![0u8; size];
                        file.read_exact(&mut bytes)?;
                        Ok(Reply::Range(chat::ShareChunk {
                            recording_ref: job.recording.reference.clone(),
                            offset,
                            bytes_hex: private_chat::encode_recording_chunk(&bytes),
                        }))
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
    async fn ask_recording(
        &self,
        net: &Transport,
        device: &str,
        route: &str,
        call: Call,
    ) -> Result<Reply> {
        match self.ask(net, device, route, Body::Recording(call)).await? {
            Body::RecordingReply(reply) => Ok(reply),
            _ => bail!("Invalid own recording response"),
        }
    }
    async fn get_route(&self, net: &Transport, dht: &AsyncDht, device: &str) -> Result<String> {
        let hint = read::<Option<String>>(&self.hint(device)?).ok().flatten();
        if let Some(route) = hint
            && self
                .ask_with_caps(net, device, &route, Body::Version)
                .await
                .is_ok_and(|(body, cap)| matches!(body, Body::VersionReply(_)) && cap)
        {
            return Ok(route);
        }
        let route = resolve(dht, device).await?;
        ensure!(
            self.ask_with_caps(net, device, &route, Body::Version)
                .await
                .is_ok_and(|(body, cap)| matches!(body, Body::VersionReply(_)) && cap),
            "Paired device does not support private recording transfer"
        );
        Ok(route)
    }
    async fn fetch_from(
        &self,
        net: &Transport,
        device: &str,
        route: &str,
        recording: Recording,
        card: &chat::ShareCard,
        progress: Arc<AtomicU8>,
        cancel: &CancellationToken,
    ) -> Result<PathBuf> {
        let id = chat::new_message_id()?;
        let result = async {
            let mut reply = self
                .ask_recording(
                    net,
                    device,
                    route,
                    Call::Begin {
                        id: id.clone(),
                        recording: recording.clone(),
                    },
                )
                .await?;
            loop {
                match reply {
                    Reply::Ready => break,
                    Reply::Preparing(p) => {
                        progress.store(p / 2, Ordering::Relaxed);
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        reply = self
                            .ask_recording(net, device, route, Call::Poll { id: id.clone() })
                            .await?;
                    }
                    _ => bail!("Recording unavailable on own device"),
                }
            }
            let mut download = self
                .store
                .chat()
                .begin_download(&recording.peer, card, true)?;
            while download.offset() < recording.size {
                let mut jobs = JoinSet::new();
                for i in 0..4 {
                    let offset = download.offset() + i * chat::WIDE_BYTES as u64;
                    if offset >= recording.size {
                        break;
                    }
                    let (service, net, device, route, id) = (
                        self.clone(),
                        net.clone(),
                        device.to_owned(),
                        route.to_owned(),
                        id.clone(),
                    );
                    jobs.spawn(async move {
                        let Reply::Range(chunk) = service
                            .ask_recording(&net, &device, &route, Call::Range { id, offset })
                            .await?
                        else {
                            bail!("Own recording range unavailable");
                        };
                        ensure!(chunk.offset == offset, "Own recording range mismatch");
                        Ok::<_, anyhow::Error>((offset, chunk))
                    });
                }
                let mut chunks = BTreeMap::new();
                while let Some(r) = jobs.join_next().await {
                    let (offset, chunk) = r??;
                    chunks.insert(offset, chunk);
                }
                ensure!(
                    self.store.friends()?.contains_key(&recording.peer),
                    "Friend access revoked"
                );
                self.devices.with_trusted_avatar_peer(device, || Ok(()))?;
                for (_, chunk) in chunks {
                    download.append_with_limit(chunk, chat::WIDE_BYTES)?;
                    progress.store(
                        (50 + download.offset() * 49 / recording.size).min(99) as u8,
                        Ordering::Relaxed,
                    );
                }
            }
            download.finish()
        };
        let outcome = tokio::select! {
            biased;
            _=cancel.cancelled()=>Err(anyhow::anyhow!("Download cancelled")),
            result=timeout(Duration::from_secs(180),result)=>result.context("Own recording timed out. Retry").and_then(|r|r),
        };
        // Release the exact private job on success/failure/cancel; if the
        // connection vanished the server's idle TTL aborts it instead.
        let _ = timeout(
            Duration::from_secs(2),
            self.ask_recording(net, device, route, Call::Cancel { id }),
        )
        .await;
        outcome
    }
    pub(in crate::social) async fn download_private(
        &self,
        friend: String,
        card: chat::ShareCard,
        progress: Arc<AtomicU8>,
        cancel: CancellationToken,
    ) -> Result<PathBuf> {
        ensure!(!cancel.is_cancelled(), "Download cancelled");
        ensure!(
            self.store.friends()?.contains_key(&friend),
            "Not a confirmed friend"
        );
        if let Some(path) = self.store.chat().cached_share(&friend, &card, true)? {
            return Ok(path);
        }
        let recording = Recording::from_card(friend, &card);
        let (net, dht) = self
            .connected
            .lock()
            .unwrap()
            .clone()
            .context("Own device service connecting. Retry")?;
        let mut peers = self.trusted()?.into_iter().collect::<Vec<_>>();
        let head = self.store.private_head()?.unwrap_or_default();
        peers.sort_by_key(|peer| peer != &head);
        ensure!(!peers.is_empty(), "No paired device available");
        for device in peers {
            if cancel.is_cancelled() {
                bail!("Download cancelled");
            }
            let route = tokio::select! {
                result=self.get_route(&net,&dht,&device)=>result,
                _=cancel.cancelled()=>bail!("Download cancelled"),
            };
            let Ok(route) = route else { continue };
            if let Ok(path) = self
                .fetch_from(
                    &net,
                    &device,
                    &route,
                    recording.clone(),
                    &card,
                    progress.clone(),
                    &cancel,
                )
                .await
            {
                return Ok(path);
            }
        }
        ensure!(!cancel.is_cancelled(), "Download cancelled");
        bail!("Recording unavailable. Keep a paired device with access online and retry.")
    }
}
