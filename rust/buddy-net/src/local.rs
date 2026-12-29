//! One local control channel per game, independent of the remote wire protocol.
use crate::{
    invites::Published,
    replica::{PairRequest, Replica},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

const LIMIT: usize = 8192;
#[derive(Serialize, Deserialize)]
struct Address {
    endpoint: String,
    secret: [u8; 32],
}
#[derive(Serialize, Deserialize)]
enum Call {
    Ping,
    Settings(String, Vec<u8>),
    Invite,
    Pending,
    Answer(PairRequest, bool),
    Pair(String, String, String),
    ForgetDevice(String),
    ForwardChat(String, String, crate::chat::Payload),
    ForwardRename(String),
    ForwardInvisible(bool),
    AuthorizeReport(crate::ReportRequest),
}
#[derive(Serialize, Deserialize)]
struct Packet {
    version: u8,
    secret: [u8; 32],
    call: Call,
}
type Reply = std::result::Result<serde_json::Value, String>;

async fn read<T: serde::de::DeserializeOwned>(io: &mut (impl AsyncRead + Unpin)) -> Result<T> {
    let n = io.read_u32().await? as usize;
    ensure!(n <= LIMIT, "Oversized local request");
    let mut bytes = vec![0; n];
    io.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}
async fn write(io: &mut (impl AsyncWrite + Unpin), value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= LIMIT, "Oversized local response");
    io.write_u32(bytes.len() as u32).await?;
    io.write_all(&bytes).await?;
    io.flush().await?;
    Ok(())
}
#[derive(Clone)]
pub struct Client(PathBuf);
impl Client {
    pub fn new(dir: &Path) -> Self {
        Self(dir.join("control-v1.json"))
    }
    async fn call<T: serde::de::DeserializeOwned>(&self, call: Call, secs: u64) -> Result<T> {
        timeout(Duration::from_secs(secs), async {
            let addr: Address = serde_json::from_slice(
                &std::fs::read(&self.0).context("Networking is unavailable")?,
            )?;
            #[cfg(unix)]
            let mut io = tokio::net::UnixStream::connect(&addr.endpoint).await?;
            #[cfg(windows)]
            let mut io = loop {
                // A concurrent heartbeat/UI request can momentarily occupy the
                // sole listening instance before the server creates the next.
                // Keep the existing authenticated channel and bounded timeout.
                match ClientOptions::new().open(&addr.endpoint) {
                    Ok(pipe) => break pipe,
                    Err(e) if e.raw_os_error() == Some(231) => {
                        tokio::time::sleep(Duration::from_millis(25)).await
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            write(
                &mut io,
                &Packet {
                    version: 1,
                    secret: addr.secret,
                    call,
                },
            )
            .await?;
            let reply: Reply = read(&mut io).await?;
            Ok(serde_json::from_value(reply.map_err(anyhow::Error::msg)?)?)
        })
        .await?
    }
    pub async fn ping(&self) -> Result<()> {
        self.call(Call::Ping, 2).await
    }
    pub async fn settings(&self, id: &str, body: &[u8]) -> Result<Vec<u8>> {
        ensure!(body.len() <= 1024, "Invalid request");
        self.call(Call::Settings(id.into(), body.to_vec()), 12)
            .await
    }
    pub async fn invite(&self) -> Result<Published> {
        self.call(Call::Invite, 60).await
    }
    pub async fn pending(&self) -> Result<Option<PairRequest>> {
        self.call(Call::Pending, 2).await
    }
    pub async fn answer(&self, req: &PairRequest, yes: bool) -> Result<()> {
        self.call(Call::Answer(req.clone(), yes), 2).await
    }
    pub async fn authorize_report(
        &self,
        request: crate::ReportRequest,
    ) -> Result<crate::ReportClaim> {
        self.call(Call::AuthorizeReport(request), 45).await
    }
    pub async fn forward_invisible(&self, invisible: bool) -> Result<()> {
        self.call(Call::ForwardInvisible(invisible), 45).await
    }
    pub async fn forward_rename(&self, name: &str) -> Result<()> {
        self.call(Call::ForwardRename(name.into()), 45).await
    }
    pub async fn forward_chat(
        &self,
        peer: &str,
        id: &str,
        payload: crate::chat::Payload,
    ) -> Result<()> {
        self.call(Call::ForwardChat(peer.into(), id.into(), payload), 45)
            .await
    }
    pub async fn forget_device(&self, id: &str) -> Result<()> {
        self.call(Call::ForgetDevice(id.into()), 45).await
    }
    pub async fn pair(&self, id: &str, code: &str, name: &str) -> Result<bool> {
        self.call(Call::Pair(id.into(), code.into(), name.into()), 345)
            .await
    }
}

async fn dispatch(peer: &Replica, call: Call) -> Result<serde_json::Value> {
    use serde_json::to_value;
    Ok(match call {
        Call::Ping => to_value(())?,
        Call::Settings(id, body) => to_value(peer.local_request(&id, &body).await?)?,
        Call::Invite => to_value(peer.open_pairing().await?)?,
        Call::Pending => to_value(peer.incoming_pair())?,
        Call::Answer(req, yes) => to_value(peer.answer_pair(&req, yes)?)?,
        Call::ForgetDevice(id) => to_value(peer.forget_profile_device(&id).await?)?,
        Call::ForwardInvisible(value) => to_value(peer.forward_profile_invisible(value).await?)?,
        Call::ForwardRename(name) => to_value(peer.forward_profile_rename(&name).await?)?,
        Call::AuthorizeReport(request) => {
            to_value(peer.forward_report_authorization(request).await?)?
        }
        Call::ForwardChat(friend, id, payload) => {
            to_value(peer.forward_profile_chat(&friend, &id, payload).await?)?
        }
        Call::Pair(id, code, name) => {
            peer.prepare_pair_request()?;
            to_value(peer.request_pair(&id, &code, &name).await?)?
        }
    })
}
async fn handle(
    mut io: impl AsyncRead + AsyncWrite + Unpin,
    peer: Replica,
    secret: [u8; 32],
) -> Result<()> {
    let packet: Packet = timeout(Duration::from_secs(2), read(&mut io)).await??;
    ensure!(
        packet.version == 1 && secret == packet.secret,
        "Invalid local session"
    );
    let reply: Reply = tokio::select! {
        result=dispatch(&peer,packet.call)=>result.map_err(|e|e.to_string()),
        _=io.read_u8()=>return Ok(()),
    };
    timeout(Duration::from_secs(2), write(&mut io, &reply)).await??;
    Ok(())
}

/// Keep the adapter alive only while its SDK parent holds the control pipe.
/// A successful ping verifies the same local endpoint used by desktop clients.
pub async fn adapter(peer: Replica, dir: &Path) -> Result<()> {
    use std::io::Read;
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = std::io::stdin().read(&mut [0u8; 1]);
        let _ = tx.send(());
    });
    async fn heartbeat(client: Client) -> Result<()> {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            client.ping().await?;
            let mut out = std::io::stdout().lock();
            out.write_all(b"ok\n")?;
            out.flush()?;
        }
    }
    tokio::select! {
        _=rx=>Ok(()),
        result=serve(peer,dir)=>result,
        result=heartbeat(Client::new(dir))=>result,
    }
}

pub async fn serve(peer: Replica, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let guard = std::fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("control.lock"))?;
    guard.try_lock()?;

    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|_| anyhow::anyhow!("No local session key"))?;
    #[cfg(unix)]
    let tmp = tempfile::Builder::new()
        .prefix("buddy-")
        .tempdir_in("/tmp")?;
    #[cfg(unix)]
    let endpoint = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o700))?;
        tmp.path().join("control").to_string_lossy().into_owned()
    };
    #[cfg(unix)]
    let listener = tokio::net::UnixListener::bind(&endpoint)?;
    #[cfg(windows)]
    let endpoint = format!(
        r"\\.\pipe\buddy-{:032x}",
        getrandom::u64().map_err(|_| anyhow::anyhow!("No pipe identifier"))?
    );
    #[cfg(windows)]
    let mut listener = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&endpoint)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec(&Address {
        endpoint: endpoint.clone(),
        secret: key,
    })?)?;
    file.persist(Client::new(dir).0)?;
    let mut jobs = tokio::task::JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let mut worker = None::<tokio::task::JoinHandle<Result<()>>>;
    loop {
        tokio::select! {
            _=tick.tick()=>{
                if worker.as_ref().is_some_and(|t|t.is_finished()){
                    worker.take().unwrap().await??;
                }
                if worker.is_none() && (peer.configured()||peer.pairing_active()){
                    let p=peer.clone();worker=Some(tokio::spawn(async move{p.serve().await}));
                }
            },
            _=jobs.join_next(),if !jobs.is_empty()=>{},
            io=async{
                #[cfg(unix)]
                { listener.accept().await.map(|p|p.0) }
                #[cfg(windows)]
                { listener.connect().await?;
                  let next=ServerOptions::new().reject_remote_clients(true).create(&endpoint)?;
                  Ok::<_,std::io::Error>(std::mem::replace(&mut listener,next)) }
            },if jobs.len()<32=>{jobs.spawn(handle(io?,peer.clone(),key));}
        }
    }
}

#[tokio::test]
async fn control_requires_current_secret_and_explicit_grants() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_owned();
    let library = crate::recordings::Library {
        protocol: b"control-test",
        originals: dir.join("src"),
        cache: dir.join("cache"),
        accept: |_| false,
        validate: |_| Ok(()),
        live: None,
    };
    static SERVICE: crate::replica::PeerService =
        crate::replica::PeerService::new(|_, _| Ok(vec![]));
    let replica = Replica::new(dir.clone(), library).with_service(&SERVICE);
    let client = Client::new(&dir);
    let other = replica.clone();
    let worker = tokio::spawn(async move { serve(replica, &dir).await });
    for _ in 0..50 {
        if client.0.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    client.ping().await.unwrap();
    assert!(client.pending().await.unwrap().is_none());
    assert!(client.settings("stranger", b"Read").await.is_err());
    assert!(serve(other, tmp.path()).await.is_err());
    let mut addr: Address = serde_json::from_slice(&std::fs::read(&client.0).unwrap()).unwrap();
    addr.secret[0] ^= 1;
    std::fs::write(&client.0, serde_json::to_vec(&addr).unwrap()).unwrap();
    assert!(client.ping().await.is_err());
    worker.abort();
}
