//! Single-user, private Buddy archive. The browser only receives indexed data.
use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use buddy_net::{
    local::{self, Client},
    recordings::Library,
    replica::{Catalog, DeviceStore, PeerService, Replica},
};
use ravenswatch_buddy::plugin::{self, ArchiveIndex};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tiny_http::{Header, Method, Response, Server};

const VERSION: &str = env!("CARGO_PKG_VERSION");
static VIEWER: PeerService = PeerService::new(|_, body| match body {
    b"\"Read\"" => Ok(br#""Viewer""#.to_vec()),
    b"viewer-device-v1" => Ok(br#""Server""#.to_vec()),
    _ => bail!("Archive is read-only"),
});
fn archive(root: &Path) -> Result<Replica> {
    let library = Library {
        protocol: b"buddy/ravenswatch/recordings/1",
        originals: root.join("outbox"),
        cache: root.join("paired"),
        accept: plugin::archive_name,
        validate: |file| plugin::verify_archive(file).map_err(|e| anyhow!("{e}")),
        live: None,
    };
    let art = root.join("artwork");
    Ok(Replica::new(root.join("network"), library)
        .with_devices(DeviceStore::at(root.join("devices")))?
        .with_personal_devices()
        .with_assets(move || {
            let mut assets = buddy_net::assets::Assets::new(
                art.clone(),
                512 * 1024 + 200,
                plugin::valid_artwork,
            )?;
            for name in plugin::archive_artwork() {
                assets.register(&name, None)?;
            }
            Ok(assets)
        })
        .with_service(&VIEWER)
        .with_device_name(|| "Buddy Server".into())
        .with_catalog(Catalog {
            export: |_| Ok(br#"{"name":"Buddy Server","saves":[]}"#.to_vec()),
            validate: |data| {
                let v: serde_json::Value = serde_json::from_slice(data)?;
                ensure!(
                    v["saves"].is_array() && v["name"].is_string(),
                    "Invalid device summary"
                );
                Ok(())
            },
        }))
}
fn import(root: &Path, path: &Path) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| plugin::archive_name(n))
        .context("Expected run-YYYYMMDD-HHMMSS-ssssss.jsonl.zst")?;
    let folder = root.join("library/recordings");
    fs::create_dir_all(&folder)?;
    let mut tmp = tempfile::NamedTempFile::new_in(&folder)?;
    let mut input = fs::File::open(path)?;
    ensure!(
        input.metadata()?.is_file() && input.metadata()?.len() <= 64 << 20,
        "Invalid archive size"
    );
    io::copy(&mut input, &mut tmp)?;
    tmp.as_file().sync_all()?;
    plugin::verify_archive(&mut fs::File::open(tmp.path())?).map_err(|e| anyhow!("{e}"))?;
    let dest = folder.join(name);
    if dest.try_exists()? {
        ensure!(
            fs::read(&dest)? == fs::read(tmp.path())?,
            "Different recording already exists"
        );
    } else {
        tmp.persist_noclobber(dest)?;
    }
    Ok(())
}
fn password(root: &Path) -> Result<String> {
    let path = root.join("web-password");
    if !path.try_exists()? {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| anyhow!("Random source unavailable"))?;
        let mut tmp = tempfile::NamedTempFile::new_in(root)?;
        writeln!(tmp, "{}", STANDARD.encode(bytes))?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&path)?;
    }
    let value = fs::read_to_string(path)?.trim().to_owned();
    ensure!(value.len() >= 32, "Invalid password file");
    Ok(value)
}
fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).unwrap()
}
fn web(server: Server, root: &Path, auth: &str) -> Result<()> {
    let web = env::var_os("BUDDY_WEB")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/local/share/buddy/web"));
    let assets = [
        ("index.html", "text/html; charset=utf-8"),
        ("reports.js", "text/javascript"),
        ("reports_bg.wasm", "application/wasm"),
    ];
    let allowed = plugin::archive_artwork()
        .into_iter()
        .map(|n| buddy_net::assets::Assets::cache_name(&n))
        .collect::<std::collections::HashSet<_>>();
    let mut index = ArchiveIndex::default();
    for req in server.incoming_requests() {
        let path = req.url().split('?').next().unwrap_or("");
        let valid = req
            .headers()
            .iter()
            .any(|h| h.field.equiv("Authorization") && h.value.as_str() == auth);
        let response = if !valid {
            Response::from_data(vec![])
                .with_status_code(401)
                .with_header(header("WWW-Authenticate", r#"Basic realm="Buddy""#))
        } else if req.method() != &Method::Get {
            Response::from_data(vec![]).with_status_code(405)
        } else if let Some((name, mime)) = assets.iter().find(|(name, _)| {
            path.strip_prefix('/') == Some(*name) || path == "/" && *name == "index.html"
        }) {
            match fs::read(web.join(name)) {
                Ok(data) => Response::from_data(data).with_header(header("Content-Type", mime)),
                Err(_) => Response::from_data(vec![]).with_status_code(503),
            }
        } else {
            let result = if let Some(keys) = path.strip_prefix("/api/art/") {
                let mut icons = serde_json::Map::new();
                for key in keys.split(',').take(8).filter(|k| allowed.contains(*k)) {
                    let file = root.join("artwork").join(key);
                    if file
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file() && m.len() <= 512 * 1024 + 200)
                        && let Ok(bytes) = fs::read(file)
                        && plugin::valid_artwork(&bytes)
                    {
                        icons.insert(key.into(), STANDARD.encode(&bytes).into());
                    }
                }
                Ok(serde_json::Value::Object(icons))
            } else if path == "/api/runs" {
                index.list(root)
            } else {
                index.review(path.strip_prefix("/api/runs/").unwrap_or(""))
            };
            match result {
                Ok(value) => Response::from_data(serde_json::to_vec(&value)?)
                    .with_header(header("Content-Type", "application/json")),
                Err(_) => Response::from_data(vec![]).with_status_code(404),
            }
        };
        let _ = req.respond(
            response
                .with_header(header("Cache-Control", "private, no-store"))
                .with_header(header("X-Frame-Options", "DENY"))
                .with_header(header("X-Content-Type-Options", "nosniff"))
                .with_header(header("Cross-Origin-Resource-Policy", "same-origin")),
        );
    }
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let op = args.first().map(String::as_str).unwrap_or("--help");
    if op == "--version" {
        println!("Buddy Server {VERSION}");
        return Ok(());
    }
    if op == "--help" {
        println!(
            "buddy-server serve | password | pair | list | status | revoke ID | import FILE..."
        );
        return Ok(());
    }
    let root = env::var_os("BUDDY_ARCHIVE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/db/buddy"));
    ensure!(root.is_absolute(), "Use an absolute archive path");
    fs::create_dir_all(&root)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            root.metadata()?.permissions().mode() & 0o077 == 0,
            "Archive must be private (mode 0700)"
        );
    }
    if op == "password" {
        println!("{}", password(&root)?);
        return Ok(());
    }
    if op == "import" {
        ensure!(args.len() > 1, "Supply at least one recording");
        for file in &args[1..] {
            import(&root, Path::new(file))?
        }
        return Ok(());
    }
    let control = root.join("control");
    let client = Client::new(&control);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    match op {
        "serve" => {
            let auth = format!(
                "Basic {}",
                STANDARD.encode(format!("buddy:{}", password(&root)?))
            );
            let port = env::var("BUDDY_PORT")
                .unwrap_or_else(|_| "8090".into())
                .parse::<u16>()?;
            let server =
                Server::http((std::net::Ipv4Addr::LOCALHOST, port)).map_err(|e| anyhow!("{e}"))?;
            let peer = archive(&root)?;
            let worker = rt.spawn(async move { local::serve(peer, &control).await });
            let browser = rt.spawn_blocking(move || web(server, &root, &auth));
            rt.block_on(async {
                tokio::select! {r=worker=>r?,r=browser=>r?}
            })?;
        }
        "pair" => rt.block_on(async {
            let invite = client.invite().await?;
            println!(
                "Enter this single-use code in Buddy Devices: {}",
                invite.code
            );
            while invite.valid() {
                if let Some(req) = client.pending().await? {
                    println!(
                        "Allow personal device {:?} ({})? Type yes to confirm.",
                        req.name, req.id
                    );
                    let mut line = String::new();
                    io::stdin().read_line(&mut line)?;
                    client.answer(&req, line.trim() == "yes").await?;
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            bail!("Pairing expired")
        })?,
        "revoke" => {
            rt.block_on(client.forget_device(args.get(1).context("Supply a device ID")?))?
        }
        "list" | "status" => {
            println!(
                "Worker: {}",
                if rt.block_on(client.ping()).is_ok() {
                    "running"
                } else {
                    "offline"
                }
            );
            let r = archive(&root)?;
            for id in r.trusted_devices()? {
                let count = fs::read_dir(root.join("paired").join(&id).join("recordings"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| plugin::archive_name(&e.file_name().to_string_lossy()))
                    .count();
                println!(
                    "{id}  {}  {count} recordings",
                    if r.confirmed_pairs().contains(&id) {
                        "confirmed"
                    } else {
                        "pending"
                    }
                );
            }
        }
        _ => bail!("Unknown command. See --help"),
    }
    Ok(())
}
