use super::*;
use anyhow::Context;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    process::{Child, Command, Stdio},
    thread,
};

pub(super) fn lock(root: &Path) -> anyhow::Result<Option<File>> {
    fs::create_dir_all(root)?;
    let guard = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("network.lock"))?;
    match guard.try_lock() {
        Ok(()) => Ok(Some(guard)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Keep local adapter discovery beneath the current platform profile.
/// Reject path-like plugin IDs and links in the control directory.
pub(super) fn control_dir(root: &Path, id: &str) -> Result<PathBuf> {
    ensure!(
        id.len() <= 64
            && id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "Invalid plugin ID"
    );
    let parent = root.join("network-control");
    let dir = parent.join(id);
    for path in [&parent, &dir] {
        ensure!(!path.is_symlink(), "Linked network control directory");
        fs::create_dir_all(path)?;
        ensure!(!path.is_symlink(), "Linked network control directory");
    }
    ensure!(
        dir.canonicalize()?.starts_with(root.canonicalize()?),
        "Network adapter outside Buddy profile"
    );
    Ok(dir)
}

struct Worker {
    path: PathBuf,
    child: Child,
    started: Instant,
    heartbeat: mpsc::Receiver<()>,
    seen: Option<Instant>,
}
impl Worker {
    fn start(root: &Path, id: &str, path: PathBuf) -> anyhow::Result<Self> {
        use std::io::{BufReader, Read};
        let control = control_dir(root, id)?;
        let mut cmd = Command::new(&path);
        if let Ok(serde_json::Value::String(kind)) =
            serde_json::to_value(buddy_widgets::connections::Device::local())
        {
            cmd.env("BUDDY_DEVICE_KIND", kind);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd
            .arg("--buddy-network-v1")
            .env("BUDDY_NETWORK_HOST", "1")
            .env("BUDDY_PERSONAL_GROUP", "1")
            .env("BUDDY_DATA_DIR", root)
            .env("BUDDY_NETWORK_CONTROL_DIR", control)
            .current_dir(path.parent().context("Plugin path has no parent")?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (tx, heartbeat) = mpsc::sync_channel(1);
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        thread::spawn(move || {
            let mut msg = [0; 3];
            while stdout.read_exact(&mut msg).is_ok() && &msg == b"ok\n" {
                let _ = tx.try_send(());
            }
        });
        Ok(Self {
            path,
            child,
            started: Instant::now(),
            heartbeat,
            seen: None,
        })
    }
    fn alive(&mut self) -> bool {
        if self.heartbeat.try_recv().is_ok() {
            self.seen = Some(Instant::now());
        }
        matches!(self.child.try_wait(), Ok(None))
            && self.seen.unwrap_or(self.started).elapsed() < Duration::from_secs(30)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        for _ in 0..20 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn live(root: &Path) -> bool {
    let recent = fs::metadata(root.join("network.ready"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|v| v.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(7));
    recent && matches!(lock(root), Ok(None))
}

pub(super) fn run(root: &Path, mode: Mode, stop: mpsc::Receiver<()>) -> anyhow::Result<()> {
    let mut workers = BTreeMap::<String, Worker>::new();
    let mut retry = BTreeMap::new();
    let mut guard = None;
    let started = Instant::now();
    let devices = buddy_net::replica::DeviceStore::at(root.join("devices"));
    let ready = root.join("network.ready");
    while read(root) == Some(mode) {
        #[cfg(not(target_os="macos"))]
        if mode==Mode::Standalone && super::update_paused(root){break;}
        if guard.is_none() {
            guard = lock(root)?;
            if guard.is_none()
                && mode == Mode::Standalone
                && started.elapsed() > Duration::from_secs(6)
            {
                return Ok(());
            }
        }
        // Old adapters own the same identity. Yield it to the host pairing endpoint.
        if guard.is_some() && devices.pairing_requested()? {
            workers.clear();
            retry.clear();
            if !matches!(stop.recv_timeout(Duration::from_millis(200)), Err(mpsc::RecvTimeoutError::Timeout)) {
                break;
            }
            continue;
        }
        if guard.is_some() {
            let desired: BTreeMap<_, _> = plugins::installed(&root.join("plugins"))
                .into_iter()
                .filter(|p| {
                    embedded::window(p).is_some_and(|w| w.shared_settings && w.network_host_v1)
                })
                .map(|p| (p.manifest.id, p.dir.join(p.manifest.entrypoint)))
                .collect();
            workers.retain(|id, w| desired.get(id) == Some(&w.path) && w.alive());
            for (id, path) in &desired {
                if workers.contains_key(id)
                    || retry
                        .get(id)
                        .is_some_and(|t: &Instant| t.elapsed() < Duration::from_secs(10))
                {
                    continue;
                }
                retry.insert(id.clone(), Instant::now());
                match Worker::start(root, id, path.clone()) {
                    Ok(w) => {
                        workers.insert(id.clone(), w);
                    }
                    Err(e) => eprintln!("Could not start {id} networking: {e}"),
                }
            }
            if workers.len() == desired.len()
                && workers
                    .values()
                    .all(|w| w.seen.is_some_and(|t| t.elapsed() < Duration::from_secs(7)))
            {
                let stamp = File::options()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&ready)?;
                stamp.set_modified(std::time::SystemTime::now())?;
            } else {
                let _ = fs::remove_file(&ready);
            }
        }
        if !matches!(
            stop.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
    if guard.is_some() {
        let _ = fs::remove_file(ready);
    }
    drop(workers);
    Ok(())
}

pub(super) struct Embedded {
    stop: mpsc::Sender<()>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Embedded {
    pub fn start(root: PathBuf) -> Self {
        let (stop, rx) = mpsc::channel();
        let thread = thread::spawn(move || {
            if let Err(e) = run(&root, Mode::Embedded, rx) {
                eprintln!("Networking stopped: {e}")
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Embedded {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[test]
fn single_owner_releases_on_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let guard = lock(p).unwrap().unwrap();
    assert!(lock(p).unwrap().is_none());
    assert!(!live(p));
    drop(guard);
    atomic_json(&p.join(FILE), &Mode::Embedded).unwrap();
    let owner = Embedded::start(p.to_owned());
    for _ in 0..100 {
        if live(p) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(live(p));
    drop(owner);
    assert!(!live(p));
    assert!(lock(p).unwrap().is_some());
}

#[test]
fn control_directory_is_profile_scoped() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(
        control_dir(tmp.path(), "ravenswatch").unwrap(),
        tmp.path().join("network-control/ravenswatch")
    );
    for bad in ["..", "../a", "a/b", "C:other", "a\\b", ""] {
        assert!(control_dir(tmp.path(), bad).is_err());
    }
}
