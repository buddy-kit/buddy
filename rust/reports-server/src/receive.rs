use anyhow::{Context, Result};
use dk2b_report_wire::{
    ALPN, MAX_COMPRESSED, PROFILE_ALPN, Receipt, ReceiptQuery, ReportClaim, ReportRequest,
    STATUS_ALPN,
};
use iroh::{
    Endpoint, SecretKey,
    endpoint::{Connection, presets},
};
use iroh_mdns_address_lookup::MdnsAddressLookup;
use sqlx::PgPool;
use std::{
    io::{self, Write},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::Semaphore, time::timeout};

fn key(path: &Path, create: bool) -> Result<SecretKey> {
    let read = || -> Result<SecretKey> {
        let bytes = std::fs::read(path)?;
        let raw: [u8; 32] = bytes
            .as_slice()
            .try_into()
            .context("Expected a 32-byte iroh secret key file")?;
        Ok(SecretKey::from_bytes(&raw))
    };
    match read() {
        Err(e)
            if create
                && e.downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            let mut file =
                tempfile::NamedTempFile::new_in(path.parent().context("Key directory missing")?)?;
            let key = SecretKey::generate();
            file.write_all(&key.to_bytes())?;
            file.as_file().sync_all()?;
            match file.persist_noclobber(path) {
                Ok(_) => Ok(key),
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => read(),
                Err(e) => Err(e.error.into()),
            }
        }
        result => result,
    }
}

pub async fn bind(data: &Path) -> Result<Endpoint> {
    let identity = match std::env::var_os("DK2B_REPORT_KEY_FILE") {
        Some(path) => key(Path::new(&path), false)?,
        None => key(&data.join("report-identity.key"), true)?,
    };
    let endpoint = Endpoint::builder(presets::N0)
        .secret_key(identity)
        .alpns(vec![
            ALPN.to_vec(),
            PROFILE_ALPN.to_vec(),
            STATUS_ALPN.to_vec(),
        ])
        .bind()
        .await?;
    match MdnsAddressLookup::builder()
        .service_name("dk2b-party")
        .build(endpoint.id())
    {
        Ok(mdns) => endpoint.address_lookup()?.add(mdns),
        Err(e) => eprintln!("Report LAN discovery unavailable: {e}"),
    }
    Ok(endpoint)
}

pub async fn serve(endpoint: Endpoint, pool: PgPool) {
    // Handshakes and receipt lookups must not consume the two full-import slots.
    let connections = Arc::new(Semaphore::new(64));
    let imports = Arc::new(Semaphore::new(2));
    while let Some(incoming) = endpoint.accept().await {
        let remote = format!("{:?}", incoming.remote_addr());
        let Ok(permit) = connections.clone().try_acquire_owned() else {
            incoming.refuse();
            eprintln!("Report connection refused remote={remote}: connection capacity reached");
            continue;
        };
        let db = pool.clone();
        let receiver = endpoint.id().to_string();
        let imports = imports.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let conn = match timeout(Duration::from_secs(20), incoming).await {
                Ok(Ok(conn)) => conn,
                Ok(Err(error)) => {
                    // UDP noise / rejected QUIC initials have no authenticated sender
                    // and are not failed report uploads.
                    eprintln!("Report handshake rejected remote={remote}: {error}");
                    return;
                }
                Err(_) => {
                    eprintln!("Report handshake timed out remote={remote}");
                    return;
                }
            };
            let sender = conn.remote_id();
            if conn.alpn() == STATUS_ALPN {
                match timeout(Duration::from_secs(10), receive_status(conn, db)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        eprintln!("Report receipt lookup failed sender={sender}: {error:#}")
                    }
                    Err(_) => eprintln!("Report receipt lookup timed out sender={sender}"),
                }
                return;
            }
            let Ok(_import) = imports.try_acquire_owned() else {
                conn.close(1u8.into(), b"Report receiver busy; retry later");
                eprintln!("Report import refused sender={sender}: receiver busy");
                return;
            };
            eprintln!("Report connection accepted sender={sender} remote={remote}");
            match timeout(Duration::from_secs(310), receive_one(conn, db, receiver)).await {
                Err(_) => eprintln!("Report import timed out sender={sender}"),
                Ok(Err(error)) => eprintln!("Report upload failed sender={sender}: {error:#}"),
                Ok(Ok(())) => {}
            }
        });
    }
}

async fn receive_status(conn: Connection, db: PgPool) -> Result<()> {
    let sender = conn.remote_id().to_string();
    let (mut send, mut recv) = conn.accept_bi().await?;
    let query: ReceiptQuery = serde_json::from_slice(&recv.read_to_end(1024).await?)?;
    anyhow::ensure!(
        uuid::Uuid::parse_str(&query.id).is_ok()
            && query.digest.len() == 64
            && query.digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid report receipt query"
    );
    let committed = crate::db::has_receipt(&db, &sender, &query.id, &query.digest).await?;
    let receipt = committed.then(|| Receipt {
        id: query.id.clone(),
        digest: query.digest,
        error: None,
    });
    send.write_all(&serde_json::to_vec(&receipt)?).await?;
    send.finish()?;
    if committed {
        eprintln!(
            "Report committed receipt recovered sender={sender} id={}",
            query.id
        );
    }
    let _ = timeout(Duration::from_secs(2), send.stopped()).await;
    Ok(())
}

async fn receive_one(conn: Connection, db: PgPool, receiver: String) -> Result<()> {
    let sender = conn.remote_id().to_string();
    let started = Instant::now();
    let profile_upload = conn.alpn() == PROFILE_ALPN;
    let (mut reply, mut input) = conn.accept_bi().await?;
    let author: Option<ReportClaim> = if profile_upload {
        Some(dk2b_report_wire::read_author_header(&mut input).await?)
    } else {
        None
    };
    let bytes = input.read_to_end(MAX_COMPRESSED).await?;
    let size = bytes.len();
    eprintln!(
        "Report payload received sender={sender} compressed_bytes={size} elapsed_ms={}",
        started.elapsed().as_millis()
    );
    let result = async {
        let (header, digest, bytes) = tokio::task::spawn_blocking(move || -> Result<_> {
            let digest = blake3::hash(&bytes).to_hex().to_string();
            let header = dk2b_report_wire::peek_header(&bytes)?;
            anyhow::ensure!(
                uuid::Uuid::parse_str(&header.id).is_ok(),
                "Invalid report ID"
            );
            anyhow::ensure!(
                crate::plugins::GAMES
                    .iter()
                    .any(|g| g.id == header.game_id && g.format == header.version),
                "Unsupported report format"
            );
            Ok((header, digest, bytes))
        })
        .await??;
        if let Some(claim) = &author {
            claim.verify(&ReportRequest {
                report_id: header.id.clone(),
                digest: digest.clone(),
                receiver: receiver.clone(),
                uploader: sender.clone(),
            })?;
        }
        let id = crate::db::stage_profile(&db, &sender, &digest, &header, &bytes, author.as_ref())
            .await
            .context("Could not durably accept archive")?;
        eprintln!(
            "Report archive accepted sender={sender} id={id} compressed_bytes={size} elapsed_ms={}",
            started.elapsed().as_millis()
        );
        Ok::<_, anyhow::Error>(Receipt {
            id,
            digest,
            error: None,
        })
    }
    .await;
    let result = result.unwrap_or_else(|e| {
        eprintln!(
            "Rejected report sender={sender} compressed_bytes={size} elapsed_ms={}: {e:#}",
            started.elapsed().as_millis()
        );
        Receipt {
            id: String::new(),
            digest: String::new(),
            error: Some(e.to_string().chars().take(240).collect()),
        }
    });
    let receipt = async {
        reply.write_all(&serde_json::to_vec(&result)?).await?;
        reply.finish()?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(error) = receipt {
        if result.error.is_none() {
            eprintln!(
                "Report accepted but receipt stream unavailable sender={sender} id={}: {error:#}; sender can recover via receipt lookup",
                result.id
            );
            return Ok(());
        }
        return Err(error);
    }
    eprintln!(
        "Report receipt sent sender={sender} id={} accepted={} elapsed_ms={}",
        result.id,
        result.error.is_none(),
        started.elapsed().as_millis()
    );
    let _ = timeout(Duration::from_secs(10), reply.stopped()).await;
    Ok(())
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires isolated DK2B_INBOX_TEST_DATABASE_URL"]
async fn verified_author_v2_and_legacy_v1_real_receiver() -> Result<()> {
    use iroh::{EndpointAddr, address_lookup::memory::MemoryLookup};
    let db = PgPool::connect(&std::env::var("DK2B_INBOX_TEST_DATABASE_URL")?).await?;
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&db)
        .await?;
    anyhow::ensure!(name == "dk2b_inbox_test", "Use isolated test database only");
    crate::db::initialize(&db).await?;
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
    let lookup = MemoryLookup::new();
    lookup
        .set_endpoint_info(EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]));
    client.address_lookup()?.add(lookup);
    let server_job = tokio::spawn(serve(server.clone(), db.clone()));
    let root = tempfile::tempdir()?;
    let profile = buddy_net::social::Store::at(root.path().join("social"));
    profile.rename("Verified demo player")?;
    let target = dk2b_report_wire::ReportTarget::parse(&server.id().to_string())?;
    let create_report = |id: &str| -> Result<Vec<u8>> {
        let report = serde_json::from_value(serde_json::json!({
          "version":1,"agent_version":"fixture","id":id,"nickname":"UNTRUSTED HOSTNAME",
          "comment":"synthetic test","created_ms":2,
          "summary":{"dota_match_id":"123","hero":"sniper","mode":"turbo","result":"Win","first_seen":1,"last_seen":2},
          "cursor":{"packet_id":1,"requested_clock":40.0},
          "packets":[{"id":1,"session_id":1,"received_ms":1000,"clock":40.0,"raw":{"hero":{"name":"npc_dota_hero_sniper","level":1},"player":{"gpm":100},"map":{"clock_time":40}}}],
          "plans":[],"teammates":[],"chat":null,"timeline":{}
        }))?;
        dk2b_report_wire::encode(&report)
    };
    let id = uuid::Uuid::new_v4().to_string();
    let bytes = create_report(&id)?;
    let request = ReportRequest {
        report_id: id.clone(),
        digest: blake3::hash(&bytes).to_hex().to_string(),
        receiver: server.id().to_string(),
        uploader: client.id().to_string(),
    };
    let claim = profile.authorize_report(request.clone()).await?;
    target
        .upload_claim_with_progress(&client, &bytes, &id, claim, |_| {})
        .await?;
    assert!(crate::db::has_receipt(&db, &client.id().to_string(), &id, &request.digest).await?);
    let legacy = uuid::Uuid::new_v4().to_string();
    target
        .upload_with_progress(&client, &create_report(&legacy)?, &legacy, |_| {})
        .await?;
    let rows = crate::db::listing(&db).await?;
    let row = rows
        .iter()
        .find(|r| r["id"] == id)
        .context("Profile report missing")?;
    assert_eq!(row["nickname"], "Verified demo player");
    assert_eq!(row["author_id"], profile.id()?);
    let row = rows
        .iter()
        .find(|r| r["id"] == legacy)
        .context("Legacy report missing")?;
    assert_eq!(row["nickname"], "Legacy report");
    assert!(row["author_id"].is_null());

    let forged_id = uuid::Uuid::new_v4().to_string();
    let forged_data = create_report(&forged_id)?;
    let request = ReportRequest {
        report_id: forged_id.clone(),
        digest: blake3::hash(&forged_data).to_hex().to_string(),
        receiver: server.id().to_string(),
        uploader: client.id().to_string(),
    };
    let mut forged = serde_json::to_value(profile.authorize_report(request).await?)?;
    forged["name"] = "Pretend victim".into();
    let header = serde_json::to_vec(&forged)?;
    let conn = client.connect(server.id(), PROFILE_ALPN).await?;
    let (mut tx, mut rx) = conn.open_bi().await?;
    tx.write_all(&(header.len() as u32).to_be_bytes()).await?;
    tx.write_all(&header).await?;
    tx.write_all(&forged_data).await?;
    tx.finish()?;
    let result: Receipt = serde_json::from_slice(&rx.read_to_end(4096).await?)?;
    assert!(result.error.is_some());
    assert!(
        !crate::db::listing(&db)
            .await?
            .iter()
            .any(|r| r["id"] == forged_id)
    );
    let processor = tokio::spawn(crate::db::process_inbox(db.clone()));
    let materialized = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(report) = crate::db::manifest(&db, &id).await? {
                if let Some(old) = crate::db::manifest(&db, &legacy).await? {
                    break Ok::<_, anyhow::Error>((report, old));
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(materialized.0.nickname, "Verified demo player");
    assert_eq!(
        crate::db::author_id(&db, &id).await?.as_deref(),
        Some(profile.id()?.as_str())
    );
    assert_eq!(materialized.1.nickname, "Legacy report");
    processor.abort();
    let _ = processor.await;
    client.close().await;
    server.close().await;
    server_job.await?;
    Ok(())
}
