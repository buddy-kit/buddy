//! An explicit platform update is independent of the plugin catalog. The only
//! trust root is GitHub's authenticated, HTTPS metadata for buddy-kit/buddy.
use anyhow::{Context, Result, ensure};
use eframe::egui;
use reqwest::blocking::Client;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

const REPO: &str = "https://api.github.com/repos/buddy-kit/buddy";
const MAX: u64 = 512 * 1024 * 1024;
const INTERVAL: Duration = Duration::from_secs(3 * 60 * 60);
const OFFICIAL: bool = matches!(option_env!("BUDDY_OFFICIAL_BUILD"), Some(_));
const HELPER: &str = "--apply-buddy-update";
const STAGE: &str = ".buddy-update-";

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
    size: u64,
    state: String,
}
#[derive(Clone, Debug, Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Clone, Debug)]
struct Update {
    version: Version,
    asset: Asset,
    sha: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Kind {
    Binary,
    App,
    Setup,
}
fn target(os: &str, arch: &str) -> Option<(&'static str, Kind)> {
    match (os, arch) {
        ("windows", "x86_64") => Some(("x86_64-pc-windows-msvc", Kind::Binary)),
        ("linux", "x86_64") => Some(("x86_64-unknown-linux-gnu", Kind::Binary)),
        ("macos", "x86_64") => Some(("x86_64-apple-darwin", Kind::App)),
        ("macos", "aarch64") => Some(("aarch64-apple-darwin", Kind::App)),
        _ => None,
    }
}
fn own_target() -> Result<(&'static str, Kind)> {
    let (triple, kind) = target(std::env::consts::OS, std::env::consts::ARCH)
        .context("This platform has no official updater asset")?;
    #[cfg(windows)]
    if platform::registered_install(&std::env::current_exe()?.canonicalize()?) {
        return Ok((triple, Kind::Setup));
    }
    Ok((triple, kind))
}
mod platform;
#[cfg(target_os = "macos")]
use platform::swap_bundle;
use platform::{swap_binary, wait_parent};
fn hex_digest(raw: &str) -> Result<String> {
    let h = raw
        .strip_prefix("sha256:")
        .context("GitHub does not supply a SHA-256 digest")?;
    ensure!(
        h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid SHA-256 digest"
    );
    Ok(h.to_ascii_lowercase())
}
fn is_rc(v: &Version) -> bool {
    v.pre.as_str().strip_prefix("rc").is_some_and(|tail| {
        let tail = tail.strip_prefix('.').unwrap_or(tail);
        tail.is_empty() || tail.bytes().all(|b| b.is_ascii_digit())
    })
}
fn pick(
    releases: Vec<Release>,
    now: &Version,
    previews: bool,
    triple: &str,
    kind: Kind,
) -> Result<Option<Update>> {
    let mut eligible = releases
        .into_iter()
        .filter_map(|r| {
            let tag = r.tag_name.strip_prefix('v')?;
            let v = Version::parse(tag).ok()?;
            if v.to_string() != tag
                || !v.build.is_empty()
                || r.draft
                || v <= *now
                || (!previews && (r.prerelease || !v.pre.is_empty()))
                || (r.prerelease != !v.pre.is_empty())
            {
                return None;
            }
            // Only the RC channel is enabled. Development/nightly builds are not upgrades.
            if !v.pre.is_empty() && !is_rc(&v) {
                return None;
            }
            Some((v, r))
        })
        .collect::<Vec<_>>();
    eligible.sort_by(|a, b| b.0.cmp(&a.0));
    let Some((version, r)) = eligible.into_iter().next() else {
        return Ok(None);
    };
    let name = if kind == Kind::Setup {
        format!("buddy-update-setup-{version}-{triple}.zip")
    } else {
        format!("buddy-update-{version}-{triple}.zip")
    };
    let mut found = r.assets.into_iter().filter(|a| a.name == name);
    let asset = found.next().context(
        "Newest release has no compatible self-update package (manual installation is available)",
    )?;
    ensure!(
        found.next().is_none() && asset.state == "uploaded" && asset.size > 0 && asset.size <= MAX,
        "Invalid or ambiguous updater asset"
    );
    ensure!(
        asset.browser_download_url
            == format!("https://github.com/buddy-kit/buddy/releases/download/v{version}/{name}"),
        "Unexpected release asset URL"
    );
    let sha = hex_digest(asset.digest.as_deref().unwrap_or_default())?;
    Ok(Some(Update {
        version,
        asset,
        sha,
    }))
}
fn client() -> Result<Client> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        let url = attempt.url();
        if attempt.previous().len() >= 5
            || url.scheme() != "https"
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || !matches!(
                url.host_str(),
                Some(
                    "github.com"
                        | "api.github.com"
                        | "release-assets.githubusercontent.com"
                        | "objects.githubusercontent.com"
                )
            )
        {
            attempt.error("Untrusted GitHub redirect")
        } else {
            attempt.follow()
        }
    });
    Ok(Client::builder()
        .user_agent(concat!("Buddy/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .redirect(policy)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(180))
        .build()?)
}
fn verify_intent(version: &Version, kind: Kind, sha: &str) -> Result<()> {
    let (triple, _) =
        target(std::env::consts::OS, std::env::consts::ARCH).context("Unknown updater platform")?;
    let response = client()?
        .get(format!("{REPO}/releases/tags/v{version}"))
        .timeout(Duration::from_secs(20))
        .send()?
        .error_for_status()?;
    let mut bytes = Vec::new();
    response.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 4 * 1024 * 1024, "Release metadata too large");
    let release = serde_json::from_slice(&bytes)?;
    let update = pick(
        vec![release],
        &Version::parse(env!("CARGO_PKG_VERSION"))?,
        !version.pre.is_empty(),
        triple,
        kind,
    )?
    .context("Release no longer eligible")?;
    ensure!(
        update.version == *version && update.sha == sha,
        "Official release digest changed"
    );
    Ok(())
}
fn data_root() -> PathBuf {
    std::env::var_os("BUDDY_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            directories::ProjectDirs::from("io", "Buddy", "Buddy")
                .expect("local data directory")
                .data_local_dir()
                .join("platform-v1")
        })
}
struct Choices {
    stable: Option<Update>,
    stable_error: Option<String>,
    rc: Vec<Update>,
}
fn choices(releases: Vec<Release>, current: &Version, triple: &str, kind: Kind) -> Choices {
    let (stable, stable_error) = match pick(releases.clone(), current, false, triple, kind) {
        Ok(update) => (update, None),
        Err(e) => (None, Some(e.to_string())),
    };
    let mut rc = releases
        .into_iter()
        .filter(|r| r.prerelease)
        .filter_map(|r| pick(vec![r], current, true, triple, kind).ok().flatten())
        .filter(|u| is_rc(&u.version))
        .collect::<Vec<_>>();
    rc.sort_by(|a, b| b.version.cmp(&a.version));
    rc.dedup_by(|a, b| a.version == b.version);
    Choices {
        stable,
        stable_error,
        rc,
    }
}
fn check() -> Result<Choices> {
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let (triple, kind) = own_target()?;
    let response = client()?
        .get(format!("{REPO}/releases?per_page=30"))
        .timeout(Duration::from_secs(20))
        .send()?
        .error_for_status()?;
    let mut data = Vec::new();
    response.take(4 * 1024 * 1024 + 1).read_to_end(&mut data)?;
    ensure!(data.len() <= 4 * 1024 * 1024, "Release metadata too large");
    Ok(choices(
        serde_json::from_slice(&data)?,
        &current,
        triple,
        kind,
    ))
}
fn exe_name() -> &'static str {
    if cfg!(windows) { "buddy.exe" } else { "buddy" }
}
fn install_target(exe: &Path, kind: Kind) -> Result<PathBuf> {
    ensure!(
        exe.file_name().and_then(|p| p.to_str()) == Some(exe_name())
            && exe.is_file()
            && !exe.is_symlink(),
        "Not an official Buddy executable location"
    );
    let installed = match kind {
        Kind::Binary | Kind::Setup => exe.to_owned(),
        Kind::App => {
            let bundle = exe
                .ancestors()
                .nth(3)
                .context("Not an installed Buddy.app")?;
            ensure!(
                bundle.file_name().and_then(|p| p.to_str()) == Some("Buddy.app")
                    && bundle.join("Contents/MacOS/buddy") == exe
                    && !bundle.is_symlink(),
                "Install the complete Buddy.app before updating"
            );
            bundle.to_owned()
        }
    };
    let parent = installed
        .parent()
        .context("Missing installation directory")?;
    let home = directories::BaseDirs::new()
        .context("No user home directory")?
        .home_dir()
        .canonicalize()?;
    let parent = parent.canonicalize()?;
    let mac_apps = cfg!(target_os = "macos") && parent == Path::new("/Applications");
    ensure!(
        parent.starts_with(home) || mac_apps,
        "System/package-manager install: use its usual installer instead"
    );
    ensure!(
        !parent.components().any(|c| matches!(
            c.as_os_str().to_str(),
            Some(
                "target"
                    | ".git"
                    | "AppTranslocation"
                    | "snap"
                    | "flatpak"
                    | "package-hub"
                    | ".cargo"
            )
        )) && !parent.ancestors().any(|p| p.join(".git").exists()),
        "Development or managed install cannot self-update"
    );
    ensure!(
        !fs::metadata(&parent)?.permissions().readonly(),
        "Install location is read-only"
    );
    Ok(installed)
}
fn eligibility() -> Result<PathBuf> {
    ensure!(
        OFFICIAL && !cfg!(debug_assertions),
        "Local/development builds do not auto-update"
    );
    let (_, kind) = own_target()?;
    install_target(&std::env::current_exe()?.canonicalize()?, kind)
}
fn hash_file(path: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && meta.len() <= MAX,
        "Invalid staged archive"
    );
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
fn valid_entry(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains(['\\', ':', '\0'])
        && name
            .trim_end_matches('/')
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}
fn extract(archive: &Path, destination: &Path, kind: Kind) -> Result<PathBuf> {
    let mut z = zip::ZipArchive::new(File::open(archive)?)?;
    ensure!(z.len() <= 128, "Too many updater archive entries");
    let mut seen = std::collections::BTreeSet::new();
    let mut total = 0u64;
    fs::create_dir(destination)?;
    for i in 0..z.len() {
        let mut file = z.by_index(i)?;
        let name = file.name().to_owned();
        ensure!(
            valid_entry(&name)
                && seen.insert(name.trim_end_matches('/').to_ascii_lowercase())
                && !file.is_symlink(),
            "Unsafe or duplicate updater archive entry"
        );
        let allowed = match kind {
            Kind::Binary => name == exe_name() || name == "README.md",
            Kind::Setup => name == exe_name() || name == "setup.exe" || name == "README.md",
            Kind::App => name == "Buddy.app/" || name.starts_with("Buddy.app/"),
        };
        ensure!(allowed, "Unexpected file in updater archive: {name}");
        total = total
            .checked_add(file.size())
            .context("Invalid archive size")?;
        ensure!(total <= MAX, "Extracted archive too large");
        let out = destination.join(&name);
        if file.is_dir() {
            fs::create_dir_all(&out)?;
            continue;
        }
        ensure!(
            file.is_file(),
            "Updater archive entry is not a regular file"
        );
        fs::create_dir_all(out.parent().unwrap())?;
        let mut dest = File::options().write(true).create_new(true).open(&out)?;
        let size = file.size();
        ensure!(
            std::io::copy(&mut (&mut file).take(size + 1), &mut dest)? == size,
            "Wrong extracted length"
        );
        dest.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = file.unix_mode().unwrap_or(0o644) & 0o777;
            fs::set_permissions(&out, fs::Permissions::from_mode(mode))?;
        }
    }
    let result = match kind {
        Kind::Binary => destination.join(exe_name()),
        Kind::App => destination.join("Buddy.app"),
        Kind::Setup => {
            ensure!(
                destination.join("setup.exe").is_file(),
                "Missing official Setup"
            );
            destination.to_owned()
        }
    };
    let exe = payload_exe(&result, kind);
    ensure!(
        exe.is_file() && !exe.is_symlink(),
        "Missing executable from update"
    );
    if kind == Kind::App {
        ensure!(
            result.join("Contents/Info.plist").is_file()
                && result
                    .join("Contents/_CodeSignature/CodeResources")
                    .is_file(),
            "Incomplete signed app bundle"
        );
    }
    Ok(result)
}
fn payload_exe(path: &Path, kind: Kind) -> PathBuf {
    match kind {
        Kind::App => path.join("Contents/MacOS/buddy"),
        Kind::Setup => path.join(exe_name()),
        Kind::Binary => path.to_owned(),
    }
}
fn verify_payload(path: &Path, kind: Kind, version: &Version) -> Result<()> {
    #[cfg(target_os = "macos")]
    if kind == Kind::App {
        ensure!(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict"])
                .arg(path)
                .status()?
                .success(),
            "macOS app signature verification failed"
        );
    }
    // The probe runs only after explicit Install and after the entire ZIP digest
    // was verified. It never starts a UI, plugins or network workers.
    let exe = payload_exe(path, kind);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            fs::metadata(&exe)?.permissions().mode() & 0o111 != 0,
            "Update binary is not executable"
        );
    }
    let mut child = Command::new(&exe)
        .arg("--buddy-update-probe")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot execute compatible update probe")?;
    let started = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if started.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Update executable probe timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success()
            && String::from_utf8_lossy(&output.stdout).trim()
                == format!("Buddy official {version}"),
        "Update binary version or build identity does not match release"
    );
    Ok(())
}

struct Prepared {
    dir: tempfile::TempDir,
    lock: File,
    sha: String,
    version: Version,
    kind: Kind,
}
#[derive(Serialize, Deserialize)]
struct Intent {
    sha: String,
    version: String,
    pid: u32,
    kind: Kind,
}
fn copy_verified(
    mut input: impl Read,
    mut out: impl Write,
    expected: u64,
    sha: &str,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    ensure!(
        expected > 0 && expected <= MAX,
        "Invalid declared download size"
    );
    let mut hash = Sha256::new();
    let mut total = 0;
    let mut buf = [0u8; 65536];
    let mut previous = 0;
    loop {
        ensure!(!cancel.load(Ordering::Relaxed), "Update cancelled");
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= expected, "Update download exceeds declared size");
        out.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        if total - previous >= 512 * 1024 {
            progress(total, expected);
            previous = total;
        }
    }
    ensure!(
        total == expected && format!("{:x}", hash.finalize()) == sha,
        "Downloaded asset SHA-256 mismatch"
    );
    progress(total, total);
    Ok(())
}
fn prepare(
    update: Update,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<Prepared> {
    let installed = eligibility()?;
    let (_, kind) = own_target()?;
    let parent = installed.parent().unwrap();
    // Staging is a private, random sibling on the same filesystem as the target.
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join(".buddy-platform-update.lock"))?;
    lock.try_lock()
        .context("Another Buddy instance is updating")?;
    let dir = tempfile::Builder::new().prefix(STAGE).tempdir_in(parent)?;
    let archive = dir.path().join("payload.zip");
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .open(&archive)?;
    let mut response = client()?
        .get(&update.asset.browser_download_url)
        .send()?
        .error_for_status()?;
    ensure!(
        response
            .content_length()
            .is_none_or(|n| n == update.asset.size),
        "Release size changed"
    );
    copy_verified(
        &mut response,
        &mut file,
        update.asset.size,
        &update.sha,
        cancel,
        &mut progress,
    )?;
    file.sync_all()?;
    drop(file);
    ensure!(!cancel.load(Ordering::Relaxed), "Update cancelled");
    let payload = extract(&archive, &dir.path().join("verified"), kind)?;
    verify_payload(&payload, kind, &update.version)?;
    ensure!(!cancel.load(Ordering::Relaxed), "Update cancelled");
    Ok(Prepared {
        dir,
        lock,
        sha: update.sha,
        version: update.version,
        kind,
    })
}

// The current process copies itself, never the download, to the helper location.
// The helper cannot target arbitrary paths: it derives the exact installation
// sibling from its own canonical path, and accepts a bounded intent via stdin.
pub struct Handoff(Arc<Mutex<Option<Prepared>>>);
impl Clone for Handoff {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl Default for Handoff {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }
}
impl Handoff {
    pub fn launch(&self) -> Result<()> {
        let Some(prepared) = self.0.lock().unwrap().take() else {
            return Ok(());
        };
        let src = std::env::current_exe()?.canonicalize()?;

        let helper = prepared.dir.path().join(if cfg!(windows) {
            "update-helper.exe"
        } else {
            "update-helper"
        });
        fs::copy(&src, &helper)?;
        let data = serde_json::to_vec(&Intent {
            sha: prepared.sha,
            version: prepared.version.to_string(),
            pid: std::process::id(),
            kind: prepared.kind,
        })?;
        let mut child = Command::new(&helper)
            .arg(HELPER)
            .args(std::env::args_os().skip(1))
            .stdin(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("Missing update helper pipe")?
            .write_all(&data)?;
        // Keep staged data after graceful host exit. Helper reacquires the lock.
        let _ = prepared.dir.keep();
        drop(prepared.lock);
        Ok(())
    }
}
fn operation(stage: &Path, intent: Intent, args: Vec<std::ffi::OsString>) -> Result<()> {
    operation_with(stage, intent, args, &data_root(), verify_intent)
}
fn operation_with(
    stage: &Path,
    intent: Intent,
    args: Vec<std::ffi::OsString>,
    root: &Path,
    confirm: impl FnOnce(&Version, Kind, &str) -> Result<()>,
) -> Result<()> {
    let (_, base_kind) =
        target(std::env::consts::OS, std::env::consts::ARCH).context("Invalid platform")?;
    let kind = intent.kind;
    ensure!(
        kind == base_kind || (cfg!(windows) && kind == Kind::Setup),
        "Wrong updater target"
    );
    let version = Version::parse(&intent.version)?;
    ensure!(
        version > Version::parse(env!("CARGO_PKG_VERSION"))?,
        "Refusing downgrade"
    );
    let parent = stage.parent().context("Missing install parent")?;
    let installed = parent.join(if kind == Kind::App {
        "Buddy.app"
    } else {
        exe_name()
    });
    let base_exe = if kind == Kind::App {
        payload_exe(&installed, kind)
    } else {
        installed.clone()
    };
    ensure!(
        install_target(&base_exe, kind)? == installed,
        "Invalid update target"
    );
    #[cfg(windows)]
    ensure!(
        (kind == Kind::Setup) == platform::registered_install(&base_exe),
        "Installation type changed"
    );
    wait_parent(intent.pid)?;
    confirm(&version, kind, &intent.sha)?;
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join(".buddy-platform-update.lock"))?;
    // On Unix the parent may still be unwinding immediately after handoff.
    let start = Instant::now();
    loop {
        if lock.try_lock().is_ok() {
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(30),
            "Update lock timed out"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let archive = stage.join("payload.zip");
    ensure!(
        hash_file(&archive)? == hex_digest(&format!("sha256:{}", intent.sha))?,
        "Staged archive SHA-256 mismatch"
    );
    // Re-extract verified bytes in a fresh directory; never trust a modified
    // executable from the preflight stage. No arbitrary files are installed.
    let verified = extract(&archive, &stage.join("apply"), kind)?;
    verify_payload(&verified, kind, &version)?;
    #[cfg(not(target_os = "macos"))]
    let pause = crate::network::pause_for_update(root)?;
    #[cfg(target_os = "macos")]
    ensure!(
        Command::new(&base_exe)
            .arg("--prepare-update")
            .status()?
            .success(),
        "Could not prepare Buddy background service"
    );
    let backup = stage.join("old-buddy");
    let exe = base_exe;
    if kind == Kind::Binary {
        fs::set_permissions(&verified, fs::metadata(&installed)?.permissions())?;
        swap_binary(&verified, &installed, &backup)?;
    }
    #[cfg(target_os = "macos")]
    if kind == Kind::App {
        swap_bundle(&verified, &installed)?;
    }
    #[cfg(windows)]
    if kind == Kind::Setup {
        fs::copy(&installed, &backup)?;
        let result = platform::run_setup(&verified.join("setup.exe"), &installed).and_then(|_| {
            ensure!(
                hash_file(&installed)? == hash_file(&verified.join(exe_name()))?,
                "Setup installed unexpected executable"
            );
            Ok(())
        });
        if let Err(e) = result {
            let _ = fs::copy(&backup, &installed);
            return Err(e);
        }
    }
    let launch_result = (|| -> Result<()> {
        #[cfg(target_os = "macos")]
        ensure!(
            Command::new(&exe)
                .arg("--finish-update")
                .status()?
                .success(),
            "Could not restore Buddy background agent"
        );
        #[cfg(not(target_os = "macos"))]
        {
            drop(pause);
            crate::network::resume_after_update(root, &exe)?;
        }
        Command::new(&exe)
            .args(&args)
            .env_remove("BUDDY_UPDATE_ERROR")
            .spawn()?;
        Ok(())
    })();
    if let Err(error) = launch_result {
        #[cfg(not(target_os = "macos"))]
        let _rollback_pause = crate::network::pause_for_update(root).ok().flatten();
        #[cfg(target_os = "macos")]
        let _ = Command::new(&exe).arg("--prepare-update").status();
        match kind {
            Kind::Binary => {
                #[cfg(unix)]
                fs::rename(&backup, &installed)?;
                #[cfg(windows)]
                {
                    platform::replace_file(&backup, &installed, &stage.join("failed-buddy"))?;
                }
            }
            Kind::Setup => {
                fs::copy(&backup, &installed)?;
            }
            Kind::App => {
                #[cfg(target_os = "macos")]
                swap_bundle(&verified, &installed)?;
            }
        }
        return Err(error.context("Restored old Buddy after update failure"));
    }
    // Retain the old image in the private stage for manual recovery if needed.
    drop(lock);
    Ok(())
}
pub fn early_command() -> Option<Result<()>> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next()?;
    if first == "--buddy-update-probe" {
        return Some((|| {
            ensure!(
                OFFICIAL && !cfg!(debug_assertions) && args.next().is_none(),
                "Not an official release build"
            );
            println!("Buddy official {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        })());
    }
    if first != HELPER {
        return None;
    }
    Some((|| {
        ensure!(OFFICIAL && !cfg!(debug_assertions), "Not official helper");
        let exe = std::env::current_exe()?.canonicalize()?;
        ensure!(
            exe.file_name().and_then(|v| v.to_str())
                == Some(if cfg!(windows) {
                    "update-helper.exe"
                } else {
                    "update-helper"
                }),
            "Invalid helper filename"
        );
        let stage = exe.parent().context("Missing helper directory")?;
        ensure!(
            stage
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.starts_with(STAGE)),
            "Invalid helper directory"
        );
        let mut data = Vec::new();
        std::io::stdin().take(4097).read_to_end(&mut data)?;
        ensure!(data.len() <= 4096, "Update intent too large");
        let intent: Intent = serde_json::from_slice(&data)?;
        let args: Vec<_> = args.collect();
        let result = operation(stage, intent, args.clone());
        if let Err(ref error) = result {
            let (_, default_kind) = target(std::env::consts::OS, std::env::consts::ARCH)
                .context("Unknown helper platform")?;
            let installed = stage.parent().unwrap().join(if default_kind == Kind::App {
                "Buddy.app"
            } else {
                exe_name()
            });
            let actual = payload_exe(&installed, default_kind);
            if install_target(&actual, default_kind).is_ok() {
                #[cfg(target_os = "macos")]
                let _ = Command::new(&actual).arg("--finish-update").status();
                #[cfg(not(target_os = "macos"))]
                let _ = crate::network::resume_after_update(&data_root(), &actual);
                let _ = Command::new(&actual)
                    .args(args)
                    .env("BUDDY_UPDATE_ERROR", format!("{error:#}"))
                    .spawn();
            }
        }
        result
    })())
}

enum Event {
    Checked(Result<Choices>),
    Progress(u64, u64),
    Prepared(Result<Prepared>),
}
pub struct State {
    next: Instant,
    last: Option<SystemTime>,
    busy: bool,
    checking: bool,
    available: Option<Update>,
    message: String,
    previous_error: Option<String>,
    progress: Option<(u64, u64)>,
    rx: mpsc::Receiver<Event>,
    tx: mpsc::Sender<Event>,
    cancel: Arc<AtomicBool>,
    pub handoff: Handoff,
    supported: bool,
    stable: Option<Update>,
    rc: Vec<Update>,
}
impl State {
    pub fn new(handoff: Handoff) -> Self {
        let (tx, rx) = mpsc::channel();
        let supported = eligibility().is_ok();
        Self {
            next: Instant::now(),
            last: None,
            busy: false,
            checking: false,
            available: None,
            message: if supported {
                String::new()
            } else {
                "Local or managed build: update manually".into()
            },
            previous_error: std::env::var("BUDDY_UPDATE_ERROR").ok(),
            progress: None,
            rx,
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
            handoff,
            supported,
            stable: None,
            rc: Vec::new(),
        }
    }
    fn check(&mut self, ctx: &egui::Context) {
        if self.busy || self.checking || !self.supported {
            return;
        }
        self.checking = true;
        self.available = None;
        self.stable = None;
        self.rc.clear();
        self.message = "Checking official releases…".into();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Event::Checked(check()));
            ctx.request_repaint();
        });
    }
    pub fn tick(&mut self, ctx: &egui::Context) -> bool {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Checked(result) => {
                    self.checking = false;
                    self.last = Some(SystemTime::now());
                    self.next = Instant::now() + INTERVAL;
                    match result {
                        Ok(result) => {
                            self.stable = result.stable;
                            self.rc = result.rc;
                            self.available = self.stable.clone();
                            self.message = if let Some(u) = &self.stable {
                                format!("Buddy {} is available", u.version)
                            } else if let Some(error) = result.stable_error {
                                format!("Stable update unavailable: {error}")
                            } else {
                                "Buddy is up to date on stable".into()
                            };
                        }
                        Err(e) => self.message = format!("Could not check updates: {e}"),
                    }
                }
                Event::Progress(n, total) => self.progress = Some((n, total)),
                Event::Prepared(result) => {
                    self.busy = false;
                    self.progress = None;
                    match result {
                        Ok(p) if self.cancel.load(Ordering::Relaxed) => {
                            drop(p);
                            self.message = "Update cancelled".into();
                        }
                        Ok(p) => {
                            *self.handoff.0.lock().unwrap() = Some(p);
                            self.message = "Verified. Restarting Buddy…".into();
                            return true;
                        }
                        Err(e) => self.message = format!("Update not installed: {e}"),
                    }
                }
            }
        }
        if self.supported && !self.busy && !self.checking && Instant::now() >= self.next {
            self.check(ctx);
        }
        if self.supported {
            ctx.request_repaint_after(
                self.next
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_secs(1)),
            );
        }
        false
    }
    fn install(&mut self, ctx: &egui::Context) {
        if self.busy || self.checking || !self.supported {
            return;
        }
        let Some(update) = self.available.clone() else {
            return;
        };
        self.busy = true;
        self.previous_error = None;
        self.cancel.store(false, Ordering::Relaxed);
        self.message = "Downloading update…".into();
        let cancel = self.cancel.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = prepare(update, &cancel, |n, total| {
                let _ = tx.send(Event::Progress(n, total));
                ctx.request_repaint();
            });
            let _ = tx.send(Event::Prepared(result));
            ctx.request_repaint();
        });
    }
    fn select_rc(&mut self, version: &Version) {
        if self.busy || self.checking {
            return;
        }
        if let Some(rc) = self.rc.iter().find(|u| &u.version == version) {
            self.available = Some(rc.clone());
            self.message = format!(
                "Selected prerelease {}. Install explicitly to update.",
                version
            );
        }
    }
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("Buddy {}", env!("CARGO_PKG_VERSION")));
                let enabled = self.supported && !self.busy && !self.checking;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    let label = if self.available.is_some() {
                        "Install updates"
                    } else {
                        "Check updates"
                    };
                    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                        if self.available.is_some() {
                            self.install(ctx);
                        } else {
                            self.check(ctx);
                        }
                    }
                    ui.add_enabled_ui(enabled, |ui| {
                        ui.menu_button("⌄", |ui| {
                            ui.label("Update channel: stable by default");
                            if ui.button("Check stable updates").clicked() {
                                self.check(ctx);
                                ui.close();
                            }
                            if let Some(stable) = self.stable.clone() {
                                if ui.button(format!("Stable {}", stable.version)).clicked() {
                                    self.available = Some(stable.clone());
                                    self.message = format!("Buddy {} is available", stable.version);
                                    ui.close();
                                }
                            }
                            ui.separator();
                            ui.strong("Release candidates");
                            if self.rc.is_empty() {
                                ui.weak("No compatible newer RC found");
                            }
                            for version in self
                                .rc
                                .iter()
                                .map(|u| u.version.clone())
                                .collect::<Vec<_>>()
                            {
                                if ui.button(format!("{} (prerelease)", version)).clicked() {
                                    self.select_rc(&version);
                                    ui.close();
                                }
                            }
                        })
                        .response
                        .on_hover_text("Choose a specific prerelease or check stable updates");
                    });
                });
                if self.busy && ui.button("Cancel").clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                }
                if self.busy || self.checking {
                    ui.spinner();
                }
            });
            ui.label(&self.message);
            if let Some(error) = &self.previous_error {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!("Previous update failed: {error}"),
                );
            }
            if let Some((n, total)) = self.progress {
                ui.add(egui::ProgressBar::new(n as f32 / total.max(1) as f32).text(
                    if n == total {
                        "Verifying update…".into()
                    } else {
                        format!(
                            "{:.1}/{:.1} MiB",
                            n as f64 / 1048576.,
                            total as f64 / 1048576.
                        )
                    },
                ));
            }
            if let Some(t) = self.last {
                if let Ok(age) = t.elapsed() {
                    ui.weak(format!("Last checked {} min ago", age.as_secs() / 60));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TRIPLE: &str = "x86_64-pc-windows-msvc";
    #[test]
    fn official_https_client_constructs() {
        client().unwrap();
    }
    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }
    fn release(tag: &str, pre: bool, kind: Kind) -> Release {
        let prefix = if kind == Kind::Setup {
            "buddy-update-setup"
        } else {
            "buddy-update"
        };
        let name = format!("{prefix}-{tag}-{TRIPLE}.zip");
        Release {
            tag_name: format!("v{tag}"),
            draft: false,
            prerelease: pre,
            assets: vec![Asset {
                browser_download_url: format!(
                    "https://github.com/buddy-kit/buddy/releases/download/v{tag}/{name}"
                ),
                name,
                digest: Some(format!("sha256:{}", "a".repeat(64))),
                size: 123,
                state: "uploaded".into(),
            }],
        }
    }
    #[test]
    fn stable_default_even_on_rc_and_exact_candidates() {
        let mut draft = release("9.0.0", false, Kind::Binary);
        draft.draft = true;
        let releases = vec![
            draft,
            release("0.5.0-rc3", true, Kind::Binary),
            release("0.5.0-rc2", true, Kind::Binary),
            release("0.4.2", false, Kind::Binary),
            release("0.4.2-rc1", true, Kind::Binary),
            release("0.5.0-nightly", true, Kind::Binary),
        ];
        for current in ["0.4.1", "0.4.2-rc1"] {
            let result = choices(releases.clone(), &v(current), TRIPLE, Kind::Binary);
            assert_eq!(result.stable.unwrap().version, v("0.4.2"));
            assert_eq!(
                result
                    .rc
                    .iter()
                    .map(|u| u.version.clone())
                    .collect::<Vec<_>>()[..2],
                [v("0.5.0-rc3"), v("0.5.0-rc2")]
            );
            assert!(
                result
                    .rc
                    .iter()
                    .all(|u| u.version > v(current) && is_rc(&u.version))
            );
        }
        let result = choices(releases, &v("0.5.0-rc3"), TRIPLE, Kind::Binary);
        assert!(result.stable.is_none() && result.rc.is_empty());
    }
    #[test]
    fn refuses_untrusted_missing_digest_wrong_arch_duplicate_draft_and_downgrade() {
        for failure in 0..5 {
            let mut r = release("0.5.0", false, Kind::Binary);
            match failure {
                0 => r.assets[0].digest = None,
                1 => r.assets[0].browser_download_url = "https://evil.invalid/buddy.zip".into(),
                2 => r.assets[0].name = "buddy-update-0.5.0-aarch64-apple-darwin.zip".into(),
                3 => r.assets.push(r.assets[0].clone()),
                _ => r.assets[0].size = MAX + 1,
            }
            assert!(pick(vec![r], &v("0.4.0"), false, TRIPLE, Kind::Binary).is_err());
        }
        let mut r = release("0.5.0", false, Kind::Setup);
        r.draft = true;
        assert!(
            pick(vec![r], &v("0.4.0"), false, TRIPLE, Kind::Setup)
                .unwrap()
                .is_none()
        );
        assert!(
            pick(
                vec![release("0.3.0", false, Kind::Binary)],
                &v("0.4.0"),
                false,
                TRIPLE,
                Kind::Binary
            )
            .unwrap()
            .is_none()
        );
        assert!(
            pick(
                vec![release("0.5.0-rcevil", true, Kind::Binary)],
                &v("0.4.0"),
                true,
                TRIPLE,
                Kind::Binary
            )
            .unwrap()
            .is_none()
        );
        assert!(target("linux", "aarch64").is_none());
        assert!(
            pick(
                vec![release("0.5.0", false, Kind::Binary)],
                &v("0.4.0"),
                false,
                TRIPLE,
                Kind::Setup
            )
            .is_err()
        );
    }
    #[test]
    fn download_checks_exact_hash_size_cancellation_and_progress() {
        let data = b"verified bytes";
        let sha = format!("{:x}", Sha256::digest(data));
        let cancel = AtomicBool::new(false);
        let mut out = Vec::new();
        let mut progress = 0;
        copy_verified(
            &data[..],
            &mut out,
            data.len() as u64,
            &sha,
            &cancel,
            |n, _| progress = n,
        )
        .unwrap();
        assert_eq!(out, data);
        assert_eq!(progress, data.len() as u64);
        assert!(
            copy_verified(
                &data[..],
                Vec::new(),
                data.len() as u64,
                &"0".repeat(64),
                &cancel,
                |_, _| {}
            )
            .is_err()
        );
        assert!(copy_verified(&data[..], Vec::new(), 1, &sha, &cancel, |_, _| {}).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(
            copy_verified(
                &data[..],
                Vec::new(),
                data.len() as u64,
                &sha,
                &cancel,
                |_, _| {}
            )
            .is_err()
        );
    }
    fn zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut writer = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, bytes) in entries {
            writer
                .start_file(
                    *name,
                    zip::write::SimpleFileOptions::default().unix_permissions(0o755),
                )
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    #[test]
    fn archive_rejects_traversal_absolute_and_case_collision_and_unexpected_file() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("input.zip");
        for (i, name) in [
            "../outside",
            "/absolute",
            "C:evil",
            "bad\\path",
            "other.exe",
        ]
        .into_iter()
        .enumerate()
        {
            zip(&archive, &[(exe_name(), b"binary"), (name, b"bad")]);
            assert!(extract(&archive, &temp.path().join(format!("out{i}")), Kind::Binary).is_err());
        }
        zip(
            &archive,
            &[
                (exe_name(), b"one"),
                (&exe_name().to_ascii_uppercase(), b"two"),
            ],
        );
        assert!(extract(&archive, &temp.path().join("collision"), Kind::Binary).is_err());
        zip(
            &archive,
            &[(exe_name(), b"binary"), ("README.md", b"readme")],
        );
        let actual = extract(&archive, &temp.path().join("good"), Kind::Binary).unwrap();
        assert_eq!(fs::read(actual).unwrap(), b"binary");
        assert!(!temp.path().join("outside").exists());
    }
    #[test]
    fn binary_replace_preserves_original_and_failure_does_not_remove_it() {
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join("old");
        let src = temp.path().join("new");
        let backup = temp.path().join("backup");
        fs::write(&dest, b"old").unwrap();
        fs::write(&src, b"new").unwrap();
        swap_binary(&src, &dest, &backup).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        assert_eq!(fs::read(&backup).unwrap(), b"old");
        assert!(
            swap_binary(
                &temp.path().join("does-not-exist"),
                &dest,
                &temp.path().join("other-backup")
            )
            .is_err()
        );
        assert_eq!(fs::read(&dest).unwrap(), b"new");
    }
    #[test]
    fn background_check_selects_only_stable_and_rc_requires_explicit_selection() {
        let ctx = egui::Context::default();
        let mut state = State::new(Handoff::default());
        // No network in this test; exercise actual completion/event and UI entry.
        state.supported = true;
        state.checking = true;
        state
            .tx
            .send(Event::Checked(Ok(choices(
                vec![release("0.5.0-rc1", true, Kind::Binary)],
                &v("0.4.2-rc1"),
                TRIPLE,
                Kind::Binary,
            ))))
            .unwrap();
        assert!(!state.tick(&ctx));
        assert!(state.available.is_none() && !state.busy);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| state.ui(ui, ctx));
        });
        state.select_rc(&v("0.5.0-rc2"));
        assert!(state.available.is_none());
        state.select_rc(&v("0.5.0-rc1"));
        assert_eq!(state.available.as_ref().unwrap().version, v("0.5.0-rc1"));
        assert!(!state.busy);
        state
            .tx
            .send(Event::Checked(Ok(choices(
                vec![
                    release("0.5.0-rc2", true, Kind::Binary),
                    release("0.4.2", false, Kind::Binary),
                ],
                &v("0.4.2-rc1"),
                TRIPLE,
                Kind::Binary,
            ))))
            .unwrap();
        assert!(!state.tick(&ctx));
        assert_eq!(state.available.unwrap().version, v("0.4.2"));
        assert!(!state.busy);
    }
    #[test]
    #[cfg(not(target_os = "macos"))]
    fn isolated_real_portable_update_verifies_archive_and_relaunches_with_arguments() {
        let home = directories::BaseDirs::new()
            .unwrap()
            .home_dir()
            .canonicalize()
            .unwrap();
        let work = tempfile::Builder::new()
            .prefix("buddy-updater-isolated-test-")
            .tempdir_in(home)
            .unwrap();
        let dest = work.path().join(exe_name());
        fs::write(&dest, b"previous executable bytes").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let source = work.path().join("fixture.rs");
        fs::write(&source,r#"fn main(){let a:Vec<_>=std::env::args_os().collect();if a[1]=="--buddy-update-probe"{println!("Buddy official 99.0.0");}else{std::fs::write(&a[2],&a[3].to_string_lossy().as_bytes()).unwrap();}}"#).unwrap();
        let candidate = work.path().join(if cfg!(windows) {
            "fixture.exe"
        } else {
            "fixture"
        });
        assert!(
            Command::new("rustc")
                .arg(&source)
                .args(["-o"])
                .arg(&candidate)
                .status()
                .unwrap()
                .success()
        );
        let candidate_bytes = fs::read(&candidate).unwrap();
        let stage = work.path().join(".buddy-update-fixture");
        fs::create_dir(&stage).unwrap();
        let archive = stage.join("payload.zip");
        zip(&archive, &[(exe_name(), &candidate_bytes)]);
        let root = work.path().join("isolated-profile");
        fs::create_dir(&root).unwrap();
        let marker = work.path().join("relaunch.txt");
        let args = vec![
            "--marker".into(),
            marker.as_os_str().to_owned(),
            "argument with spaces".into(),
        ];
        let intent = |sha: String| Intent {
            sha,
            version: "99.0.0".into(),
            pid: 0,
            kind: Kind::Binary,
        };
        let check = |ver: &Version, kind: Kind, _: &str| {
            assert_eq!(*ver, v("99.0.0"));
            assert_eq!(kind, Kind::Binary);
            Ok(())
        };
        assert!(
            operation_with(&stage, intent("0".repeat(64)), args.clone(), &root, check).is_err()
        );
        assert_eq!(fs::read(&dest).unwrap(), b"previous executable bytes");
        operation_with(
            &stage,
            intent(hash_file(&archive).unwrap()),
            args,
            &root,
            check,
        )
        .unwrap();
        let start = Instant::now();
        while !marker.exists() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read(&marker).unwrap(), b"argument with spaces");
        assert_eq!(fs::read(&dest).unwrap(), candidate_bytes);
        assert_eq!(
            fs::read(stage.join("old-buddy")).unwrap(),
            b"previous executable bytes"
        );
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }
    #[test]
    #[cfg(target_os = "macos")]
    fn full_bundle_swap_is_atomic_and_reversible() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("Buddy.app");
        let new = tmp.path().join("new.app");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&new).unwrap();
        fs::write(old.join("marker"), b"old").unwrap();
        fs::write(new.join("marker"), b"new").unwrap();
        swap_bundle(&new, &old).unwrap();
        assert_eq!(fs::read(old.join("marker")).unwrap(), b"new");
        swap_bundle(&new, &old).unwrap();
        assert_eq!(fs::read(old.join("marker")).unwrap(), b"old");
    }
    #[test]
    #[cfg(windows)]
    fn ci_setup_registration_and_unattended_upgrade() {
        // Only nominated by the isolated ephemeral CI runner.
        let Some(setup) = std::env::var_os("BUDDY_CI_SETUP_FIXTURE") else {
            return;
        };
        assert!(std::env::var_os("CI").is_some());
        let dir = directories::BaseDirs::new()
            .unwrap()
            .home_dir()
            .join("buddy-ci-updater-install");
        assert!(!dir.exists());
        let mut target = std::ffi::OsString::from("/DIR=");
        target.push(&dir);
        assert!(
            Command::new(&setup)
                .args([
                    "/VERYSILENT",
                    "/SUPPRESSMSGBOXES",
                    "/NORESTART",
                    "/NOCLOSEAPPLICATIONS",
                    "/NORESTARTAPPLICATIONS"
                ])
                .arg(target)
                .status()
                .unwrap()
                .success()
        );
        let exe = dir.join(exe_name()).canonicalize().unwrap();
        assert!(platform::registered_install(&exe));
        let before = hash_file(&exe).unwrap();
        platform::run_setup(Path::new(&setup), &exe).unwrap();
        assert_eq!(hash_file(&exe).unwrap(), before);
    }
    #[test]
    fn split_button_pointer_menu_selects_exact_rc_without_installing() {
        let ctx = egui::Context::default();
        let mut state = State::new(Handoff::default());
        state.supported = true;
        state.checking = true;
        state
            .tx
            .send(Event::Checked(Ok(choices(
                vec![
                    release("0.5.0-rc1", true, Kind::Binary),
                    release("0.5.0-rc2", true, Kind::Binary),
                ],
                &v("0.4.2"),
                TRIPLE,
                Kind::Binary,
            ))))
            .unwrap();
        assert!(!state.tick(&ctx));
        let frame = |state: &mut State, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(720., 412.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| state.ui(ui, ctx));
                },
            )
        };
        let find = |out: &egui::FullOutput, label: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                _ => None,
            })
        };
        let mut out = frame(&mut state, vec![]);
        let button = find(&out, "⌄").expect("visible split button");
        let click = |state: &mut State, pos| {
            frame(
                state,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            frame(
                state,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            )
        };
        let _ = click(&mut state, button);
        out = frame(&mut state, vec![]);
        let rc =
            find(&out, "0.5.0-rc1 (prerelease)").expect("older specific compatible RC is visible");
        let _ = click(&mut state, rc);
        assert_eq!(state.available.as_ref().unwrap().version, v("0.5.0-rc1"));
        assert!(!state.busy);
        let out = frame(&mut state, vec![]);
        assert!(find(&out, "Install updates").is_some());
    }
}
