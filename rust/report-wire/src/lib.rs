//! A single upload and its post-commit receipt occupy one authenticated QUIC stream.
use anyhow::{Context, Result, ensure};
use dk2b_report_types::Report;
use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use iroh::{Endpoint, EndpointId};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufReader, Read},
    time::Duration,
};

pub const ALPN: &[u8] = b"dk2b/report/1";
/// Authenticated stable Buddy profile author header, then unchanged compressed archive.
pub const PROFILE_ALPN: &[u8] = b"buddy/report/2";
pub const MAX_AUTHOR_HEADER: usize = 8192;
pub use buddy_net::{ProfileChain, ReportClaim, ReportRequest};
/// Optional, authenticated lookup of a previously committed upload.
pub const STATUS_ALPN: &[u8] = b"dk2b/report-status/1";
/// Read the bounded author prefix on a v2 QUIC stream. Legacy has no prefix.
pub async fn read_author_header(input: &mut iroh::endpoint::RecvStream) -> Result<ReportClaim> {
    let mut len = [0u8; 4];
    input.read_exact(&mut len).await?;
    let n = u32::from_be_bytes(len) as usize;
    ensure!(
        n > 0 && n <= MAX_AUTHOR_HEADER,
        "Invalid author header size"
    );
    let mut header = vec![0u8; n];
    input.read_exact(&mut header).await?;
    Ok(serde_json::from_slice(&header)?)
}
pub const MAX_COMPRESSED: usize = 96 * 1024 * 1024;
const MAX_JSON: u64 = 768 * 1024 * 1024;

/// Same persisted General settings path used by both hosted games. Portable
/// profiles never read the real desktop user's existing destination.
pub fn general_settings_path() -> Option<std::path::PathBuf> {
    let default = directories::ProjectDirs::from("io", "Buddy", "Buddy")?;
    let local = default.data_local_dir();
    if let Some(root) = std::env::var_os("BUDDY_DATA_DIR") {
        let root = std::path::PathBuf::from(root);
        if root != local.join("platform-v1") {
            return Some(root.join("general.json"));
        }
    }
    Some(local.join("general.json"))
}
/// Read only the report destination field; do not copy unrelated preferences.
pub fn configured_target() -> Result<Option<ReportTarget>> {
    use std::io::Read as _;
    let path = general_settings_path().context("No Buddy General settings directory")?;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1024 * 1024, "Oversized General settings");
    #[derive(Deserialize)]
    struct Settings {
        #[serde(default)]
        report_endpoint: Option<String>,
    }
    let settings: Settings = serde_json::from_slice(&bytes)?;
    settings
        .report_endpoint
        .filter(|s| !s.trim().is_empty())
        .map(|s| ReportTarget::parse(&s))
        .transpose()
}

/// A frozen platform-configured delivery destination. The existing v1 upload
/// and receipt wire formats are unchanged; callers own the compatible payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportTarget(EndpointId);
impl ReportTarget {
    pub fn parse(value: &str) -> Result<Self> {
        Ok(Self(
            value
                .trim()
                .parse::<EndpointId>()
                .context("Set the report endpoint in Settings")?,
        ))
    }
    pub fn id(&self) -> String {
        self.0.to_string()
    }
    /// Read-only application round-trip to the existing receipt service.
    /// A nil report ID and zero digest cannot acknowledge an uploaded report.
    pub async fn check(&self, endpoint: &Endpoint) -> Result<Duration> {
        tokio::time::timeout(Duration::from_secs(12), async {
            let conn = endpoint.connect(self.0, STATUS_ALPN).await?;
            let started = std::time::Instant::now();
            let (mut send, mut recv) = conn.open_bi().await?;
            let query = ReceiptQuery {
                id: "00000000-0000-0000-0000-000000000000".into(),
                digest: "0".repeat(64),
            };
            send.write_all(&serde_json::to_vec(&query)?).await?;
            send.finish()?;
            let receipt: Option<Receipt> = serde_json::from_slice(&recv.read_to_end(4096).await?)?;
            ensure!(receipt.is_none(), "Unexpected report status response");
            Ok(started.elapsed())
        })
        .await
        .context("Report Server check timed out")?
    }
    pub async fn upload_with_progress(
        &self,
        endpoint: &Endpoint,
        bytes: &[u8],
        report_id: &str,
        progress: impl FnMut(usize) + Send,
    ) -> Result<()> {
        upload_with_progress(endpoint, self.0, bytes, report_id, progress).await
    }
    /// V2 explicitly uses the shared profile; never falls back to an unsigned legacy nickname.
    pub async fn upload_profile_with_progress(
        &self,
        endpoint: &Endpoint,
        bytes: &[u8],
        report_id: &str,
        progress: impl FnMut(usize) + Send,
    ) -> Result<()> {
        let profile = buddy_net::social::Store::current()?;
        let request = ReportRequest {
            report_id: report_id.into(),
            digest: blake3::hash(bytes).to_hex().to_string(),
            receiver: self.id(),
            uploader: endpoint.id().to_string(),
        };
        let claim = profile.authorize_report(request.clone()).await?;
        self.upload_claim_with_progress(endpoint, bytes, report_id, claim, progress)
            .await
    }
    /// Upload an already-issued, archive-specific profile claim.
    pub async fn upload_claim_with_progress(
        &self,
        endpoint: &Endpoint,
        bytes: &[u8],
        report_id: &str,
        claim: ReportClaim,
        progress: impl FnMut(usize) + Send,
    ) -> Result<()> {
        claim.verify(&ReportRequest {
            report_id: report_id.into(),
            digest: blake3::hash(bytes).to_hex().to_string(),
            receiver: self.id(),
            uploader: endpoint.id().to_string(),
        })?;
        upload_inner(endpoint, self.0, bytes, report_id, Some(claim), progress).await
    }
}
/// Cloneable handle supplied by the platform to all game plugins. A plugin
/// snapshots the destination when it prepares an explicitly requested upload.
#[derive(Clone, Default)]
pub struct ReportAccess(std::sync::Arc<std::sync::RwLock<Option<ReportTarget>>>);
impl ReportAccess {
    pub fn update(&self, value: &str) -> Result<()> {
        let target = if value.trim().is_empty() {
            None
        } else {
            Some(ReportTarget::parse(value)?)
        };
        let mut stored = self
            .0
            .write()
            .map_err(|_| anyhow::anyhow!("Report configuration unavailable"))?;
        if *stored != target {
            *stored = target;
        }
        Ok(())
    }
    pub fn target(&self) -> Option<ReportTarget> {
        self.0.read().ok().and_then(|value| value.clone())
    }
    pub fn enabled(&self) -> bool {
        self.target().is_some()
    }
}

pub fn encode(report: &Report) -> Result<Vec<u8>> {
    report.validate().map_err(anyhow::Error::msg)?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    serde_json::to_writer(&mut encoder, report)?;
    let bytes = encoder.finish()?;
    ensure!(
        bytes.len() <= MAX_COMPRESSED,
        "Compressed report exceeds 96 MiB"
    );
    Ok(bytes)
}

pub fn decode(bytes: &[u8]) -> Result<Report> {
    ensure!(
        bytes.len() <= MAX_COMPRESSED,
        "Compressed report exceeds 96 MiB"
    );
    let mut reader = BufReader::new(GzDecoder::new(bytes).take(MAX_JSON + 1));
    let decoded = serde_json::from_reader::<_, Report>(&mut reader);
    let bounded = reader.into_inner();
    ensure!(bounded.limit() > 0, "Expanded report exceeds 768 MiB");
    let report = decoded.context("Invalid report archive")?;
    ensure!(
        bounded.into_inner().into_inner().is_empty(),
        "Trailing compressed data"
    );
    report.validate().map_err(anyhow::Error::msg)?;
    Ok(report)
}

/// Inbox metadata, taken from the unchanged v1 archive. The packet array is
/// intentionally not traversed on the receive/acknowledgement path.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReportHeader {
    pub id: String,
    #[serde(default = "legacy_game")]
    pub game_id: String,
    pub version: u32,
    #[serde(default)]
    pub nickname: String,
    #[serde(default)]
    pub comment: String,
    pub created_ms: i64,
    pub summary: dk2b_report_types::Summary,
    pub cursor: dk2b_report_types::Cursor,
}
fn legacy_game() -> String {
    dk2b_report_types::DOTA_GAME_ID.into()
}
impl From<&Report> for ReportHeader {
    fn from(r: &Report) -> Self {
        Self {
            id: r.id.clone(),
            game_id: r.game_id.clone(),
            version: r.version,
            nickname: r.nickname.clone(),
            comment: r.comment.clone(),
            created_ms: r.created_ms,
            summary: r.summary.clone(),
            cursor: r.cursor,
        }
    }
}

/// The producer writes metadata before `packets`. Legacy/reordered JSON is
/// still accepted via the full decoder; correctly ordered uploads stop before
/// the first packet. Bound even an adversarial header to 64 MiB uncompressed.
pub fn peek_header(bytes: &[u8]) -> Result<ReportHeader> {
    use serde::de::{Error as _, IgnoredAny, MapAccess, Visitor};
    ensure!(
        bytes.len() <= MAX_COMPRESSED,
        "Compressed report exceeds 96 MiB"
    );
    struct Prefix<'a>(&'a mut Option<ReportHeader>);
    impl<'de> Visitor<'de> for Prefix<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("report metadata before packets")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
            let mut fields = serde_json::Map::new();
            while let Some(key) = map.next_key::<String>()? {
                if key == "packets" {
                    *self.0 = Some(
                        serde_json::from_value(serde_json::Value::Object(fields))
                            .map_err(A::Error::custom)?,
                    );
                    return Err(A::Error::custom("metadata prefix complete"));
                }
                if matches!(
                    key.as_str(),
                    "id" | "game_id"
                        | "version"
                        | "nickname"
                        | "comment"
                        | "created_ms"
                        | "summary"
                        | "cursor"
                ) {
                    fields.insert(key, map.next_value::<serde_json::Value>()?);
                } else {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Err(A::Error::custom("archive packets missing"))
        }
    }
    let mut result = None;
    let mut reader = serde_json::Deserializer::from_reader(
        BufReader::new(GzDecoder::new(bytes)).take(64 * 1024 * 1024),
    );
    let _ = serde::Deserializer::deserialize_map(&mut reader, Prefix(&mut result));
    let header = if let Some(h) = result {
        h
    } else {
        ReportHeader::from(&decode(bytes)?)
    };
    ensure!(
        header.comment.len() <= dk2b_report_types::MAX_COMMENT_BYTES
            && header.nickname.len() <= 1024
            && header.summary.hero.len() <= 256
            && header.game_id.len() <= 128,
        "Report metadata too large"
    );
    Ok(header)
}

#[derive(Serialize, Deserialize)]
pub struct Receipt {
    pub id: String,
    pub digest: String,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ReceiptQuery {
    pub id: String,
    pub digest: String,
}

pub async fn committed_receipt(
    endpoint: &Endpoint,
    server: EndpointId,
    query: &ReceiptQuery,
) -> Result<Option<Receipt>> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let conn = endpoint.connect(server, STATUS_ALPN).await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(&serde_json::to_vec(query)?).await?;
        send.finish()?;
        let receipt: Option<Receipt> = serde_json::from_slice(&recv.read_to_end(4096).await?)?;
        if let Some(receipt) = &receipt {
            ensure!(
                receipt.id == query.id && receipt.digest == query.digest && receipt.error.is_none(),
                "Report receipt mismatch"
            );
        }
        Ok(receipt)
    })
    .await
    .context("Report receipt lookup timed out")?
}

pub async fn upload(
    endpoint: &Endpoint,
    server: EndpointId,
    bytes: &[u8],
    report_id: &str,
) -> Result<()> {
    upload_with_progress(endpoint, server, bytes, report_id, |_| {}).await
}

/// Legacy upload path for old clients, migration tools and existing tests.
pub async fn upload_with_progress(
    endpoint: &Endpoint,
    server: EndpointId,
    bytes: &[u8],
    report_id: &str,
    progress: impl FnMut(usize) + Send,
) -> Result<()> {
    upload_inner(endpoint, server, bytes, report_id, None, progress).await
}

/// Progress counts archive bytes queued to QUIC; delivery requires final receipt.
async fn upload_inner(
    endpoint: &Endpoint,
    server: EndpointId,
    bytes: &[u8],
    report_id: &str,
    author: Option<ReportClaim>,
    mut progress: impl FnMut(usize) + Send,
) -> Result<()> {
    ensure!(
        bytes.len() <= MAX_COMPRESSED,
        "Compressed report exceeds 96 MiB"
    );
    let query = ReceiptQuery {
        id: report_id.into(),
        digest: blake3::hash(bytes).to_hex().to_string(),
    };
    // A retry after a lost ACK must not send the entire archive again.
    if committed_receipt(endpoint, server, &query)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        progress(bytes.len());
        return Ok(());
    }
    let alpn = if author.is_some() { PROFILE_ALPN } else { ALPN };
    let connection = connect_report(endpoint, server, report_id, alpn).await?;
    tokio::time::timeout(Duration::from_secs(300), async {
        let (mut outgoing, mut incoming) = connection.open_bi().await?;
        if let Some(author) = &author {
            let header = serde_json::to_vec(author)?;
            ensure!(header.len() <= MAX_AUTHOR_HEADER, "Oversized profile authorization");
            outgoing.write_all(&(header.len() as u32).to_be_bytes()).await?;
            outgoing.write_all(&header).await?;
        }
        for (index, chunk) in bytes.chunks(64 * 1024).enumerate() {
            outgoing.write_all(chunk).await?;
            progress(index * 64 * 1024 + chunk.len());
        }
        outgoing.finish()?;
        let read = incoming.read_to_end(4096);
        tokio::pin!(read);
        let mut disconnected = false;
        let reply: Receipt = loop {
            tokio::select! {
                result = &mut read, if !disconnected => match result {
                    Ok(bytes) => break serde_json::from_slice(&bytes)?,
                    Err(error) => {
                        eprintln!("Report receipt stream interrupted id={report_id}: {error}; checking committed status");
                        disconnected = true;
                    }
                },
                _ = tokio::time::sleep(Duration::from_secs(3)) => {
                    if let Ok(Some(receipt)) = committed_receipt(endpoint, server, &query).await {
                        break receipt;
                    }
                }
            }
        };
        if let Some(reason) = reply.error {
            anyhow::bail!("{reason}");
        }
        ensure!(
            reply.id == report_id && reply.digest == query.digest,
            "Report receipt mismatch"
        );
        Ok(())
    })
    .await
    .context("Report upload or acknowledgement timed out")?
}

async fn connect_report(
    endpoint: &Endpoint,
    server: EndpointId,
    report_id: &str,
    alpn: &[u8],
) -> Result<iroh::endpoint::Connection> {
    let mut last_error = None;
    for attempt in 1..=3 {
        let result = tokio::time::timeout(Duration::from_secs(15), endpoint.connect(server, alpn))
            .await
            .context("Report endpoint connection timed out")
            .and_then(|result| result.map_err(anyhow::Error::from));
        match result {
            Ok(connection) => return Ok(connection),
            Err(error) => {
                eprintln!(
                    "Report connection attempt failed id={report_id} server={server} attempt={attempt}/3: {error:#}"
                );
                last_error = Some(error);
            }
        }
        if attempt < 3 {
            tokio::time::sleep(Duration::from_millis(300 * attempt)).await;
        }
    }
    Err(last_error.expect("at least one connection attempt"))
        .context("Could not connect to report receiver after 3 attempts")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_profile_and_legacy_v1_uploads_on_real_loopback() -> Result<()> {
        use iroh::{EndpointAddr, address_lookup::memory::MemoryLookup, endpoint::presets};
        let server = Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")?
            .alpns(vec![
                ALPN.to_vec(),
                PROFILE_ALPN.to_vec(),
                STATUS_ALPN.to_vec(),
            ])
            .bind()
            .await?;
        let client = Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")?
            .bind()
            .await?;
        let routes = MemoryLookup::new();
        routes.set_endpoint_info(
            EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]),
        );
        client.address_lookup()?.add(routes);
        let root = tempfile::tempdir()?;
        let profile = buddy_net::social::Store::at(root.path().join("social"));
        profile.rename("Loopback player")?;
        let id = "12345678-1234-1234-1234-123456789012";
        let data = b"synthetic compressed report bytes";
        let req = ReportRequest {
            report_id: id.into(),
            digest: blake3::hash(data).to_hex().to_string(),
            receiver: server.id().to_string(),
            uploader: client.id().to_string(),
        };
        let claim = profile.authorize_report(req.clone()).await?;
        let stable = profile.id()?;
        let server_task = tokio::spawn({
            let server = server.clone();
            let req = req.clone();
            async move {
                let mut seen = 0;
                while seen < 2 {
                    let conn = server.accept().await.context("Server closed")?.await?;
                    let (mut tx, mut rx) = conn.accept_bi().await?;
                    if conn.alpn() == STATUS_ALPN {
                        let _ = rx.read_to_end(1024).await?;
                        tx.write_all(b"null").await?;
                    } else {
                        if conn.alpn() == PROFILE_ALPN {
                            let auth = read_author_header(&mut rx).await?;
                            auth.verify(&req)?;
                            ensure!(
                                auth.id() == stable && auth.name() == "Loopback player",
                                "Wrong author"
                            );
                        } else {
                            ensure!(conn.alpn() == ALPN, "Wrong protocol");
                        }
                        let bytes = rx.read_to_end(MAX_COMPRESSED).await?;
                        ensure!(bytes == data, "Incorrect archive");
                        tx.write_all(&serde_json::to_vec(&Receipt {
                            id: req.report_id.clone(),
                            digest: req.digest.clone(),
                            error: None,
                        })?)
                        .await?;
                        seen += 1;
                    }
                    tx.finish()?;
                    let _ = tokio::time::timeout(Duration::from_secs(2), tx.stopped()).await;
                }
                Ok::<(), anyhow::Error>(())
            }
        });
        upload_inner(&client, server.id(), data, id, Some(claim), |_| {}).await?;
        upload(&client, server.id(), data, id).await?;
        tokio::time::timeout(Duration::from_secs(10), server_task).await???;
        client.close().await;
        server.close().await;
        Ok(())
    }

    /// Exercise the same authenticated streaming and receipt path used by an
    /// enriched recording of the reported size, with synthetic packet contents.
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "large synthetic archive; run explicitly to avoid slowing the routine suite"]
    async fn large_enriched_report_profile_upload_and_verified_receipt() -> Result<()> {
        use iroh::{EndpointAddr, address_lookup::memory::MemoryLookup, endpoint::presets};
        use dk2b_report_types::Packet;
        let id = "12345678-1234-1234-1234-123456789013";
        let mut report: Report = serde_json::from_value(json!({
            "version":1,"game_id":"dota2","agent_version":"0.2.0-fixture","id":id,
            "nickname":"","comment":"Synthetic large replay","created_ms":2,
            "summary":{"dota_match_id":"123","hero":"sniper","mode":"turbo","result":"Win","first_seen":1,"last_seen":1024_000},
            "cursor":{"packet_id":4096,"requested_clock":1024.0},
            "packets":[],"plans":[],"teammates":[],"chat":null,"timeline":{}
        }))?;
        // A deterministic, deliberately high-entropy payload reaches the
        // required compressed size without relying on a real private replay.
        let alphabet = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let mut rng = 0x4d595df4d0f33173_u64;
        for n in 1..=4096i64 {
            let mut entropy = String::with_capacity(16_384);
            for _ in 0..16_384 {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                entropy.push(alphabet[((rng >> 32) % 62) as usize] as char);
            }
            let raw = json!({
                "map":{"clock_time":n as f64 / 4.},
                "hero":{"name":"npc_dota_hero_sniper","level":(n / 160).max(1)},
                "player":{"gpm":400+n%300,"xpm":500+n%300},
                "items":{"slot0":{"name":"item_boots"}},
                "synthetic_enrichment":entropy
            });
            report.packets.push(Packet {
                id:n,session_id:1,received_ms:n*250,clock:Some(n as f64/4.),
                raw:serde_json::value::RawValue::from_string(raw.to_string())?,
            });
        }
        let bytes = encode(&report)?;
        assert!((45*1024*1024..=60*1024*1024).contains(&bytes.len()), "compressed {}", bytes.len());
        eprintln!("Synthetic large report compressed_bytes={}", bytes.len());
        drop(report);

        let server = Endpoint::builder(presets::Minimal)
            .clear_ip_transports().bind_addr("127.0.0.1:0")?
            .alpns(vec![PROFILE_ALPN.to_vec(), STATUS_ALPN.to_vec()]).bind().await?;
        let client = Endpoint::builder(presets::Minimal)
            .clear_ip_transports().bind_addr("127.0.0.1:0")?.bind().await?;
        let routes = MemoryLookup::new();
        routes.set_endpoint_info(EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]));
        client.address_lookup()?.add(routes);
        let root = tempfile::tempdir()?;
        let profile = buddy_net::social::Store::at(root.path().join("social"));
        profile.rename("Synthetic player")?;
        let request = ReportRequest {
            report_id:id.into(),digest:blake3::hash(&bytes).to_hex().to_string(),
            receiver:server.id().to_string(),uploader:client.id().to_string(),
        };
        let claim = profile.authorize_report(request.clone()).await?;
        let server_task = tokio::spawn({
            let server = server.clone();
            let request = request.clone();
            async move {
                loop {
                    let conn = server.accept().await.context("Server closed")?.await?;
                    let (mut send, mut recv) = conn.accept_bi().await?;
                    if conn.alpn() == STATUS_ALPN {
                        let _ = recv.read_to_end(1024).await?;
                        send.write_all(b"null").await?;
                        send.finish()?;
                        let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
                        continue;
                    }
                    ensure!(conn.alpn() == PROFILE_ALPN, "Wrong profile protocol");
                    read_author_header(&mut recv).await?.verify(&request)?;
                    let received = recv.read_to_end(MAX_COMPRESSED).await?;
                    assert_eq!(blake3::hash(&received).to_hex().to_string(), request.digest);
                    let header = peek_header(&received)?;
                    assert_eq!(header.id, request.report_id);
                    let decoded = tokio::task::spawn_blocking(move || decode(&received)).await??;
                    assert_eq!(decoded.packets.len(),4096);
                    assert_eq!(decoded.cursor.packet_id,4096);
                    send.write_all(&serde_json::to_vec(&Receipt {
                        id:request.report_id,digest:request.digest,error:None,
                    })?).await?;
                    send.finish()?;
                    let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
                    return Ok::<(), anyhow::Error>(());
                }
            }
        });
        let mut previous = 0;
        let target = ReportTarget::parse(&server.id().to_string())?;
        target.upload_claim_with_progress(&client, &bytes, id, claim, |sent| {
            assert!(sent >= previous && sent <= bytes.len());
            previous = sent;
        }).await?;
        assert_eq!(previous, bytes.len());
        tokio::time::timeout(Duration::from_secs(20), server_task).await???;
        client.close().await;
        server.close().await;
        Ok(())
    }

    #[test]
    fn header_is_read_before_packets_and_legacy_order_still_works() {
        use std::io::Write;
        let report: Report = serde_json::from_value(json!({
            "version": 1,"agent_version":"test","id":"00000000-0000-4000-8000-000000000001",
            "nickname":"Player","comment":"Check this snapshot","created_ms":2,
            "summary":{"dota_match_id":"123","hero":"weaver","mode":"turbo","result":"unknown","first_seen":1,"last_seen":2},
            "cursor":{"packet_id":1,"requested_clock":0.0},
            "packets":[{"id":1,"session_id":1,"received_ms":1,"clock":0.0,"raw":{"hero":{"level":1}}}],
            "plans":[],"teammates":[],"chat":null,"timeline":{}
        })).unwrap();
        let bytes = encode(&report).unwrap();
        let header = peek_header(&bytes).unwrap();
        assert_eq!(header.id, report.id);
        assert_eq!(header.nickname, "Player");
        assert_eq!(header.cursor, report.cursor);
        let text = serde_json::to_string(&report).unwrap();
        // Metadata is present, but the eventual packet parser must reject this.
        let prefix = text.split_once("\"packets\":").unwrap().0;
        let mut compressor = GzEncoder::new(Vec::new(), Compression::fast());
        compressor.write_all(prefix.as_bytes()).unwrap();
        compressor.write_all(b"\"packets\":[invalid]").unwrap();
        let invalid = compressor.finish().unwrap();
        assert_eq!(peek_header(&invalid).unwrap().id, report.id);
        assert!(decode(&invalid).is_err());
        // The metadata ordering in third party/legacy reports is not guaranteed.
        let mut compressor = GzEncoder::new(Vec::new(), Compression::fast());
        let value = serde_json::to_value(&report).unwrap();
        let mut fields = serde_json::Map::new();
        fields.insert("packets".into(), value["packets"].clone());
        for (k, v) in value.as_object().unwrap() {
            if k != "packets" {
                fields.insert(k.clone(), v.clone());
            }
        }
        serde_json::to_writer(&mut compressor, &fields).unwrap();
        let reordered = compressor.finish().unwrap();
        assert_eq!(peek_header(&reordered).unwrap().id, report.id);
    }

    #[test]
    fn comment_is_optional_in_header_and_archive() {
        let report:Report=serde_json::from_value(json!({
            "version":1,"agent_version":"test","id":"00000000-0000-4000-8000-000000000001","created_ms":2,
            "summary":{"dota_match_id":"123","hero":"weaver","mode":"turbo","result":"unknown","first_seen":1,"last_seen":2},
            "cursor":{"packet_id":1,"requested_clock":0.0},
            "packets":[{"id":1,"session_id":1,"received_ms":1,"clock":0.0,"raw":{"hero":{"level":1}}}],
            "plans":[],"teammates":[],"chat":null,"timeline":{}
        })).unwrap();
        let bytes = encode(&report).unwrap();
        assert_eq!(peek_header(&bytes).unwrap().comment, "");
        assert_eq!(decode(&bytes).unwrap().comment, "");
        let mut too_long = report;
        too_long.comment = "x".repeat(dk2b_report_types::MAX_COMMENT_BYTES + 1);
        assert!(encode(&too_long).is_err());
    }

    #[test]
    fn damaged_or_concatenated_archives_cannot_be_materialized() {
        let report: Report = serde_json::from_value(json!({
            "version": 1, "agent_version":"test", "id":"00000000-0000-4000-8000-000000000001",
            "comment":"Check this snapshot", "created_ms":2,
            "summary":{"dota_match_id":"123","hero":"weaver","mode":"turbo","result":"unknown","first_seen":1,"last_seen":2},
            "cursor":{"packet_id":1,"requested_clock":0.0},
            "packets":[{"id":1,"session_id":1,"received_ms":1,"clock":0.0,"raw":{"hero":{"level":1}}}],
            "plans":[],"teammates":[],"chat":null,"timeline":{}
        })).unwrap();
        let mut bytes = encode(&report).unwrap();
        assert_eq!(decode(&bytes).unwrap().selected().unwrap().id, 1);
        let original = bytes.len();
        bytes.extend_from_within(..);
        assert!(decode(&bytes).is_err());
        assert!(decode(&bytes[..original - 4]).is_err());
        bytes[original - 8] ^= 1;
        assert!(decode(&bytes[..original]).is_err());
    }
}

#[cfg(test)]
#[test]
fn shared_report_access_retains_frozen_target_and_disables_without_network() {
    let access = ReportAccess::default();
    let plugin = access.clone();
    assert!(!plugin.enabled());
    let id = iroh::SecretKey::generate().public().to_string();
    access.update(&id).unwrap();
    let frozen = plugin.target().unwrap();
    assert_eq!(frozen.id(), id);
    assert!(access.update("not-an-endpoint").is_err());
    assert_eq!(plugin.target(), Some(frozen.clone()));
    access.update("").unwrap();
    assert!(!plugin.enabled());
    assert_eq!(frozen.id(), id);
}
