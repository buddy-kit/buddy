use super::*;
use crate::{
    recordings::Library,
    replica::{Access, Catalog},
};
use std::cell::Cell;

fn set(dir: &Path) -> Assets {
    Assets::new(dir.to_owned(), BLOCK * 2, |b| b.starts_with(b"icon")).unwrap()
}

fn key(name: &str) -> Id {
    *blake3::hash(name.as_bytes()).as_bytes()
}

#[tokio::test]
async fn two_hosts_fill_one_cache_and_skip_cached_and_local_assets() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let original = root.join("original");
    fs::write(&original, b"icon data")?;
    let mut a = set(root);
    let mut b = set(root);
    let mut viewer = set(root);
    for name in ["legacy", "broken", "local", "new", "new", "second"] {
        viewer.register(name, (name == "local").then(|| original.clone()))?;
        if name != "second" {
            a.register(name, Some(original.clone()))?;
        }
        b.register(name, Some(original.clone()))?;
    }
    fs::write(viewer.path(&key("legacy")), b"icon cached")?;
    fs::write(viewer.path(&key("broken")), b"truncated")?;
    let mut missing = viewer.missing();
    assert_eq!(missing.len(), 3);
    for (host, expected) in [(a, 2), (b, 1)] {
        let reads = Cell::new(0);
        viewer
            .pull(&mut missing, |q| {
                if q == PROBE {
                    return std::future::ready(Ok(PREFIX.to_vec()));
                }
                if q[PREFIX.len()] == READ {
                    reads.set(reads.get() + 1);
                }
                std::future::ready(Ok(host.reply(&q).unwrap()))
            })
            .await?;
        assert_eq!(reads.get(), expected);
    }
    assert!(missing.is_empty());
    assert_eq!(fs::read(viewer.path(&key("legacy")))?, b"icon cached");
    assert!(!viewer.path(&key("local")).exists());
    assert_eq!(fs::read(viewer.path(&key("broken")))?, b"icon data");
    assert!(viewer.missing().is_empty());
    viewer
        .pull(&mut viewer.missing(), |_| async {
            panic!("unexpected network call")
        })
        .await?;
    assert_eq!(
        viewer.reply(&[PREFIX, &[QUERY], &key("second")].concat()),
        Some(vec![0])
    );
    Ok(())
}

#[tokio::test]
async fn bounded_pages_reject_changed_or_invalid_content_and_keep_old_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let file = dir.join("source");
    let mut data = vec![1; BLOCK * 2];
    data[..4].copy_from_slice(b"icon");
    fs::write(&file, &data)?;
    let mut a = set(dir);
    a.register("item", Some(file))?;
    let mut b = set(dir);
    b.register("item", None)?;
    let id = key("item");
    let fetch = |q: Vec<u8>| std::future::ready(Ok(a.reply(&q).unwrap()));
    assert_eq!(b.fetch(&id, &fetch).await?, data);
    assert!(
        b.fetch(&id, &|q| {
            let mut reply = a.reply(&q).unwrap();
            if q[q.len() - 2] == 1 {
                reply[0] ^= 1;
            }
            std::future::ready(Ok(reply))
        })
        .await
        .is_err()
    );
    for bytes in [vec![], vec![0; 37], vec![255; BLOCK + 36]] {
        assert!(
            b.fetch(&id, &|_| std::future::ready(Ok(bytes.clone())))
                .await
                .is_err()
        );
    }
    b.store(&id, &data)?;
    assert!(b.store(&id, b"wrong").is_err());
    assert!(b.store(&key("other"), &data).is_err());
    assert_eq!(fs::read(b.path(&id))?, data);
    assert!(
        a.reply(&[PREFIX, &[QUERY], &[0; 32 * PAGE + 32]].concat())
            .is_none()
    );
    assert!(
        a.reply(&[PREFIX, &[READ], &key("other"), &[0, 0]].concat())
            .is_none()
    );
    Ok(())
}

fn library(dir: &Path) -> Library {
    Library {
        protocol: b"test-assets/1",
        originals: dir.join("runs"),
        cache: dir.join("paired"),
        accept: |_| false,
        validate: |_| Ok(()),
        live: None,
    }
}
fn replica(dir: &Path) -> Replica {
    Replica::new(dir.join("device"), library(dir)).with_catalog(Catalog {
        export: |_| Ok(vec![1]),
        validate: |_| Ok(()),
    })
}

#[tokio::test]
async fn legacy_and_unconfirmed_peers_do_not_get_assets() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let r = replica(dir.path());
    assert_eq!(
        crate::recordings::reply(&library(dir.path()), PROBE)?,
        b"[]"
    );
    let peer = iroh::SecretKey::generate().public().to_string();
    let worker = Worker {
        source: Some(Arc::new(set(dir.path()))),
        ..Default::default()
    };
    for mode in [Access::Share, Access::Follow, Access::Pair, Access::Forget] {
        r.set(&peer, mode)?;
        let (reply, rx) = tokio::sync::oneshot::channel();
        worker.respond(
            &r,
            crate::IncomingRequest {
                peer: peer.clone(),
                bytes: PROBE.to_vec(),
                reply,
            },
        );
        assert_eq!(rx.await?, b"[]");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_workers_transfer_original_after_catalog_confirmation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("source");
    let dest = tmp.path().join("viewer");
    let target = set(&dest).path(&key("item"));
    fs::create_dir_all(&source)?;
    fs::write(source.join("asset"), b"icon bytes")?;
    let a = replica(&source).with_assets(move || {
        let mut a = set(&source);
        a.register("item", Some(source.join("asset")))?;
        Ok(a)
    });
    let b = replica(&dest).with_assets(move || {
        let mut b = set(&dest);
        b.register("item", None)?;
        Ok(b)
    });
    a.set(&b.id()?, Access::Pair)?;
    b.set(&a.id()?, Access::Pair)?;
    for r in [a, b] {
        tokio::spawn(async move { r.serve().await });
    }
    tokio::time::timeout(Duration::from_secs(40), async {
        while !target.exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    assert_eq!(fs::read(target)?, b"icon bytes");
    Ok(())
}
