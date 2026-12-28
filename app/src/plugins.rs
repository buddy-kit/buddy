//! Versioned package discovery and install, with no native Rust ABI across projects.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub const API: u32 = 1;
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
const MAX_CATALOG: u64 = 4 * 1024 * 1024;
const MAX_FILES: usize = 4096;
const INSTALL_RECEIPT: &str = ".buddy-install.json";
pub const OFFICIAL_CATALOG: &str = "https://buddy-kit.github.io/index.json";

/// Migrate only known historical official defaults; custom repositories remain
/// untouched. The organization and project Pages sites are case-sensitive.
pub fn normalize_catalog_url(value: &str, default: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return normalize_catalog_url(default, OFFICIAL_CATALOG);
    }
    const OLD_OFFICIAL: [&str; 3] = [
        "https://buddy-kit.github.io/index.json",
        "https://buddy-kit.github.io/buddy/index.json",
        "https://dk2b-buddy.github.io/Buddy/index.json",
    ];
    if OLD_OFFICIAL
        .iter()
        .any(|old| trimmed.eq_ignore_ascii_case(old))
    {
        OFFICIAL_CATALOG.into()
    } else {
        trimmed.into()
    }
}

pub fn target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        _ => "unsupported",
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub api: u32,
    pub target: String,
    pub entrypoint: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub game_processes: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Package {
    pub target: String,
    pub url: String,
    pub sha256: String,
    pub entrypoint: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Release {
    pub id: String,
    pub name: String,
    pub version: String,
    pub api: u32,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub prerelease: bool,
    pub packages: Vec<Package>,
}
#[derive(Debug, Deserialize)]
struct Catalog {
    schema: u32,
    plugins: Vec<Release>,
}
#[derive(Debug, Deserialize)]
struct Info {
    id: String,
    version: String,
    api: u32,
}

fn id_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && s.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
}
fn safe_relative(s: &str) -> bool {
    !s.is_empty()
        && !s.contains('\\')
        && !s.contains(':')
        && s.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}
fn version(s: &str) -> Result<semver::Version> {
    let v = semver::Version::parse(s)?;
    ensure!(s.len() <= 80, "version too long");
    Ok(v)
}
fn check_release(r: &Release) -> Result<()> {
    ensure!(id_ok(&r.id), "invalid plugin ID");
    version(&r.version)?;
    for p in &r.packages {
        ensure!(safe_relative(&p.entrypoint), "invalid entrypoint");
        ensure!(
            p.sha256.len() == 64 && p.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid package hash"
        );
        ensure!(
            reqwest::Url::parse(&p.url)?.scheme() == "https",
            "insecure package URL"
        );
    }
    Ok(())
}
fn http() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent(concat!("Buddy/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(180))
        .build()?)
}
pub fn catalog_all(url: &str) -> Result<Vec<Release>> {
    ensure!(
        reqwest::Url::parse(url)?.scheme() == "https",
        "catalog must use HTTPS"
    );
    let mut res = http()?
        .get(url)
        .timeout(Duration::from_secs(15))
        .send()?
        .error_for_status()?;
    ensure!(
        res.url().scheme() == "https",
        "catalog redirected to insecure URL"
    );
    let mut bytes = Vec::new();
    res.by_ref().take(MAX_CATALOG + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_CATALOG, "catalog too large");
    let cat: Catalog = serde_json::from_slice(&bytes)?;
    ensure!(cat.schema == 1, "unsupported catalog schema");
    compatible_releases(cat.plugins)
}

pub fn compatible_releases(releases: Vec<Release>) -> Result<Vec<Release>> {
    let mut available = Vec::new();
    for r in releases {
        check_release(&r)?;
        if r.api == API && r.packages.iter().any(|p| p.target == target()) {
            available.push(r);
        }
    }
    Ok(available)
}
#[cfg(test)]
fn catalog(url: &str, include_rc: bool) -> Result<Vec<Release>> {
    select_releases(catalog_all(url)?, include_rc)
}
pub fn select_releases(releases: Vec<Release>, include_rc: bool) -> Result<Vec<Release>> {
    let mut stable: BTreeMap<String, Release> = BTreeMap::new();
    let mut preview: BTreeMap<String, Release> = BTreeMap::new();
    for r in releases {
        check_release(&r)?;
        let v = version(&r.version)?;
        if r.api != API || !r.packages.iter().any(|p| p.target == target()) {
            continue;
        }
        let map = if r.prerelease || !v.pre.is_empty() {
            &mut preview
        } else {
            &mut stable
        };
        if map
            .get(&r.id)
            .is_none_or(|old| v > version(&old.version).expect("validated"))
        {
            map.insert(r.id.clone(), r);
        }
    }
    // A game with no stable release still appears as a clearly marked RC.
    // Its Install button remains gated by the user's preview opt-in.
    for (id, r) in preview {
        if stable.get(&id).is_none_or(|old| {
            include_rc
                && version(&r.version).expect("validated")
                    > version(&old.version).expect("validated")
        }) {
            stable.insert(id, r);
        }
    }
    Ok(stable.into_values().collect())
}

#[derive(Clone, Debug)]
pub struct Installed {
    pub manifest: Manifest,
    pub dir: PathBuf,
}

#[derive(Debug, Deserialize, Serialize)]
struct InstallReceipt {
    sha256: String,
    files: Vec<String>,
}

pub fn installed_matches_release(installed: &Installed, release: &Release) -> bool {
    installed.manifest.id == release.id
        && installed.manifest.version == release.version
        && release.api == API
        && release
            .packages
            .iter()
            .find(|package| package.target == target())
            .is_some_and(|package| matches_package(installed, package))
}

fn matches_package(installed: &Installed, package: &Package) -> bool {
    let Ok(file) = fs::File::open(installed.dir.join(INSTALL_RECEIPT)) else {
        return false; // old preview/manual install, not verified from this release
    };
    let mut bytes = Vec::new();
    if file.take(MAX_CATALOG + 1).read_to_end(&mut bytes).is_err()
        || bytes.len() as u64 > MAX_CATALOG
    {
        return false;
    }
    let Ok(receipt) = serde_json::from_slice::<InstallReceipt>(&bytes) else {
        return false;
    };
    receipt.sha256.eq_ignore_ascii_case(&package.sha256)
        && installed.manifest.entrypoint == package.entrypoint
        && receipt.files.len() <= MAX_FILES
        && receipt.files.iter().any(|path| path == "manifest.json")
        && receipt.files.iter().any(|path| path == &package.entrypoint)
        && receipt
            .files
            .iter()
            .all(|path| safe_relative(path) && installed.dir.join(path).is_file())
}
fn validate_manifest(m: &Manifest, id: &str, v: &str) -> Result<()> {
    ensure!(
        id_ok(id) && m.id == id && m.version == v && m.api == API && m.target == target(),
        "mismatching plugin identity or API/target"
    );
    version(v)?;
    ensure!(safe_relative(&m.entrypoint), "invalid entrypoint");
    ensure!(
        m.game_processes.len() <= 16
            && m.game_processes
                .iter()
                .all(|n| !n.is_empty() && n.len() <= 128 && !n.contains(['/', '\\', ':', '\0'])),
        "invalid game process name"
    );
    Ok(())
}
fn read_version(base: &Path, id: &str, v: &str) -> Result<Installed> {
    ensure!(id_ok(id), "invalid plugin ID");
    version(v)?;
    let dir = base.join(id).join(v);
    let manifest: Manifest = serde_json::from_slice(&fs::read(dir.join("manifest.json"))?)?;
    validate_manifest(&manifest, id, v)?;
    ensure!(
        dir.join(&manifest.entrypoint).is_file(),
        "missing plugin executable"
    );
    Ok(Installed { manifest, dir })
}
pub fn versions(base: &Path, id: &str) -> Result<Vec<Installed>> {
    ensure!(id_ok(id), "invalid plugin ID");
    let mut out = Vec::new();
    for entry in fs::read_dir(base.join(id))? {
        let e = entry?;
        if let Some(v) = e.file_name().to_str() {
            if let Ok(p) = read_version(base, id, v) {
                out.push(p);
            }
        }
    }
    out.sort_by(|a, b| {
        version(&b.manifest.version)
            .unwrap()
            .cmp(&version(&a.manifest.version).unwrap())
    });
    Ok(out)
}
pub fn installed(base: &Path) -> Vec<Installed> {
    let Ok(items) = fs::read_dir(base) else {
        return Vec::new();
    };
    let mut out = items
        .filter_map(|e| {
            let e = e.ok()?;
            let id = e.file_name().to_str()?.to_owned();
            let v = fs::read_to_string(e.path().join("active")).ok()?;
            read_version(base, &id, v.trim()).ok()
        })
        .collect::<Vec<_>>();
    out.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    out
}
pub fn activate(base: &Path, id: &str, v: &str) -> Result<()> {
    read_version(base, id, v)?;
    let mut temp = tempfile::NamedTempFile::new_in(base.join(id))?;
    temp.write_all(v.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(base.join(id).join("active"))?;
    Ok(())
}
fn unpack<R: Read + Seek>(source: R, into: &Path) -> Result<Vec<String>> {
    let mut archive = zip::ZipArchive::new(source)?;
    ensure!(archive.len() <= MAX_FILES, "too many package entries");
    let mut total = 0u64;
    let mut paths = Vec::new();
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        let name = file.name().trim_end_matches('/');
        ensure!(safe_relative(name), "unsafe archive path");
        ensure!(
            !name.eq_ignore_ascii_case(INSTALL_RECEIPT),
            "reserved install receipt path"
        );
        let name = name.to_owned();
        let path = into.join(file.enclosed_name().context("unsafe archive entry")?);
        if let Some(mode) = file.unix_mode() {
            ensure!(mode & 0o170000 != 0o120000, "symlink not permitted");
        }
        if file.is_dir() {
            fs::create_dir_all(&path)?;
            continue;
        }
        total = total
            .checked_add(file.size())
            .context("package size overflow")?;
        ensure!(total <= MAX_PACKAGE, "expanded package too large");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?;
        paths.push(name);
        let expected = file.size();
        let n = std::io::copy(&mut file.by_ref().take(expected + 1), &mut output)?;
        ensure!(n == expected, "bad archive length");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(mode) = file.unix_mode() {
                fs::set_permissions(&path, fs::Permissions::from_mode(mode & 0o777))?;
            }
        }
    }
    Ok(paths)
}
fn handshake(in_dir: &Path, m: &Manifest) -> Result<()> {
    let executable = in_dir.join(&m.entrypoint);
    let executable = fs::canonicalize(&executable)
        .with_context(|| format!("locate extracted executable {}", executable.display()))?;
    let cwd = fs::canonicalize(in_dir).context("resolve plugin working directory")?;
    let mut cmd = Command::new(&executable);
    cmd.arg("--buddy-plugin-info").current_dir(cwd);
    // Checksum-verified package from the chosen catalog only. Drain bounded pipes
    // concurrently so a chatty/failed loader cannot deadlock the handshake.
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .with_context(|| format!("start plugin handshake executable {}", executable.display()))?;
    let output = child.stdout.take().context("missing plugin stdout")?;
    let errors = child.stderr.take().context("missing plugin stderr")?;
    let drain = |pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            pipe.take(64 * 1024 + 1).read_to_end(&mut buf)?;
            Ok::<_, std::io::Error>(buf)
        })
    };
    let output = drain(Box::new(output));
    let errors = drain(Box::new(errors));
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if start.elapsed() > Duration::from_secs(8) {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    // Do not join indefinitely if an unrelated child inherited these handles.
    let drain_deadline = std::time::Instant::now() + Duration::from_secs(1);
    while !(output.is_finished() && errors.is_finished())
        && std::time::Instant::now() < drain_deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    ensure!(
        output.is_finished() && errors.is_finished(),
        "plugin handshake output did not close"
    );
    let buf = output
        .join()
        .map_err(|_| anyhow::anyhow!("plugin stdout reader stopped"))??;
    let stderr = errors
        .join()
        .map_err(|_| anyhow::anyhow!("plugin stderr reader stopped"))??;
    let status = status.context("plugin handshake timed out")?;
    if !status.success() {
        let diagnostic: String = String::from_utf8_lossy(&stderr)
            .trim()
            .chars()
            .take(400)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        if diagnostic.is_empty() {
            bail!("plugin handshake failed ({status})");
        }
        bail!("plugin handshake failed ({status}): {diagnostic}");
    }
    ensure!(buf.len() <= 64 * 1024, "plugin handshake output too large");
    let info: Info = serde_json::from_slice(&buf).context("invalid plugin handshake")?;
    ensure!(
        info.id == m.id && info.api == m.api && info.version == m.version,
        "plugin handshake mismatch"
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallProgress {
    Downloading {
        received: u64,
        expected: Option<u64>,
    },
    Verifying,
    Installing,
}

#[cfg(test)]
pub fn install(base: &Path, r: &Release) -> Result<Installed> {
    install_with_progress(base, r, |_| {})
}

/// Reports real transfer bytes and actual installer phases. The caller owns UI
/// state; this worker continues checksumming and extracting the exact archive.
pub fn install_with_progress(
    base: &Path,
    r: &Release,
    mut progress: impl FnMut(InstallProgress),
) -> Result<Installed> {
    check_release(r)?;
    ensure!(r.api == API, "incompatible plugin API");
    let p = r
        .packages
        .iter()
        .find(|p| p.target == target())
        .context("no package for this platform")?;
    if let Ok(old) = read_version(base, &r.id, &r.version) {
        progress(InstallProgress::Verifying);
        if matches_package(&old, p) {
            progress(InstallProgress::Installing);
            activate(base, &r.id, &r.version).context("activate verified cached package")?;
            return Ok(old);
        }
        // Same-version preview/manual or incomplete package: fetch and verify
        // the release again, preserving the old files until replacement succeeds.
    }
    let plugin_dir = base.join(&r.id);
    fs::create_dir_all(&plugin_dir).context("create plugin install directory")?;
    let mut work =
        tempfile::NamedTempFile::new_in(&plugin_dir).context("create temporary download file")?;
    progress(InstallProgress::Downloading {
        received: 0,
        expected: None,
    });
    let mut res = http()?
        .get(&p.url)
        .send()
        .context("download plugin archive")?
        .error_for_status()
        .context("plugin archive HTTP status")?;
    ensure!(res.url().scheme() == "https", "insecure redirect");
    let expected = res.content_length();
    ensure!(
        expected.is_none_or(|n| n <= MAX_PACKAGE),
        "package too large"
    );
    progress(InstallProgress::Downloading {
        received: 0,
        expected,
    });
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0;
    let mut last_update = std::time::Instant::now();
    loop {
        let n = res
            .read(&mut buf)
            .context("read plugin download response")?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= MAX_PACKAGE, "package too large");
        h.update(&buf[..n]);
        work.write_all(&buf[..n])
            .context("write temporary plugin archive")?;
        // Bound the UI event queue even on a very fast connection.
        if last_update.elapsed() >= Duration::from_millis(100) {
            progress(InstallProgress::Downloading {
                received: total,
                expected,
            });
            last_update = std::time::Instant::now();
        }
    }
    progress(InstallProgress::Downloading {
        received: total,
        expected,
    });
    progress(InstallProgress::Verifying);
    ensure!(
        format!("{:x}", h.finalize()).eq_ignore_ascii_case(&p.sha256),
        "package checksum mismatch"
    );
    work.as_file()
        .sync_all()
        .context("flush verified plugin archive")?;
    progress(InstallProgress::Installing);
    install_verified_archive(base, r, p, work.path())
        .with_context(|| format!("install plugin {} {}", r.id, r.version))
}

fn install_verified_archive(
    base: &Path,
    r: &Release,
    p: &Package,
    archive: &Path,
) -> Result<Installed> {
    // The caller has already checked the SHA-256 of these exact bytes.
    let plugin_dir = base.join(&r.id);
    fs::create_dir_all(&plugin_dir)?;
    let stage = tempfile::tempdir_in(&plugin_dir).context("create plugin staging directory")?;
    let files = unpack(
        fs::File::open(archive).context("open downloaded archive")?,
        stage.path(),
    )
    .context("extract plugin archive")?;
    let m: Manifest = serde_json::from_slice(
        &fs::read(stage.path().join("manifest.json")).context("read extracted manifest.json")?,
    )
    .context("parse extracted manifest.json")?;
    validate_manifest(&m, &r.id, &r.version)?;
    ensure!(m.entrypoint == p.entrypoint, "package entrypoint mismatch");
    ensure!(
        stage.path().join(&m.entrypoint).is_file(),
        "missing plugin binary"
    );
    handshake(stage.path(), &m).context("verify plugin executable")?;
    let receipt = InstallReceipt {
        sha256: p.sha256.clone(),
        files,
    };
    let mut receipt_file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(stage.path().join(INSTALL_RECEIPT))
        .context("write verified install receipt")?;
    receipt_file.write_all(&serde_json::to_vec(&receipt)?)?;
    receipt_file.sync_all()?;
    drop(receipt_file);
    let dest = plugin_dir.join(&r.version);
    // Two managers may have fetched the same release concurrently. Reuse only
    // the exact, intact package, never a preview sharing its version string.
    if let Ok(other) = read_version(base, &r.id, &r.version) {
        if matches_package(&other, p) {
            activate(base, &r.id, &r.version)?;
            return Ok(other);
        }
    }
    let previous = if dest.exists() {
        let backup = tempfile::Builder::new()
            .prefix(".replaced-")
            .tempdir_in(&plugin_dir)
            .context("create previous-package backup")?;
        let backup_path = backup.path().join("previous");
        fs::rename(&dest, &backup_path)
            .context("preserve old same-version files; close the running plugin and retry")?;
        // Keep the earlier version files even after a successful repair.
        let _ = backup.keep();
        Some(backup_path)
    } else {
        None
    };
    if let Err(error) = fs::rename(stage.path(), &dest) {
        if let Some(old) = previous.as_ref() {
            fs::rename(old, &dest).with_context(|| {
                format!(
                    "replacement failed ({error}); old files remain at {}",
                    old.display()
                )
            })?;
        }
        return Err(error).context("move verified plugin into version directory");
    }
    activate(base, &r.id, &r.version).context("activate installed plugin version")?;
    read_version(base, &r.id, &r.version).context("read installed plugin version")
}

/// Only a host built with a pinned release descriptor can install a sidecar.
/// A generic Buddy download never looks for packages beside the executable.
pub fn bundled(root: &Path, explicit: bool) -> Result<Option<String>> {
    let Some(json) = option_env!("BUDDY_BUNDLED_RELEASE") else {
        ensure!(!explicit, "No bundled release");
        return Ok(None);
    };
    let release: Release = serde_json::from_str(json)?;
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("missing application directory")?;
    #[cfg(target_os = "macos")]
    let dir = dir.parent().context("missing Contents")?.join("Resources");
    seed(
        &root.join("plugins"),
        &release,
        &dir.join("buddy-plugin.zip"),
        explicit,
    )
}

fn seed(base: &Path, r: &Release, archive: &Path, explicit: bool) -> Result<Option<String>> {
    check_release(r)?;
    let [p] = r.packages.as_slice() else {
        bail!("Expected one bundled package")
    };
    ensure!(
        r.api == API && p.target == target(),
        "Incompatible bundled package"
    );
    let dir = base.join(&r.id);
    let stamp = dir.join(format!(".included-{}", p.sha256));
    if !explicit && stamp.try_exists()? {
        return Ok(None);
    }
    if let Ok(active) = fs::read_to_string(dir.join("active"))
        && let Ok(old) = read_version(base, &r.id, active.trim())
        && (version(&old.manifest.version)? > version(&r.version)?
            || installed_matches_release(&old, r))
    {
        fs::write(stamp, [])?;
        return Ok(None);
    }
    fs::create_dir_all(&dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    let mut input = fs::File::open(archive)?.take(MAX_PACKAGE + 1);
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    let mut size = 0;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        ensure!(size <= MAX_PACKAGE, "Bundled package too large");
        hash.update(&buf[..n]);
        tmp.write_all(&buf[..n])?;
    }
    ensure!(
        format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&p.sha256),
        "Bundled package checksum mismatch"
    );
    tmp.flush()?;
    install_verified_archive(base, r, p, tmp.path())?;
    fs::write(stamp, [])?;
    Ok(Some(r.id.clone()))
}

#[test]
fn bundle_requires_exact_platform_and_bytes_and_respects_later_rollbacks() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let archive = base.join("buddy-plugin.zip");
    fs::write(&archive, b"wrong").unwrap();
    let mut r: Release = serde_json::from_value(serde_json::json!({
        "id":"example","name":"Example","api":API,"version":"1.0.0",
        "packages":[{"target":target(),"entrypoint":"example","url":"https://example.com/game.zip","sha256":"a".repeat(64)}]
    })).unwrap();
    assert!(
        seed(base, &r, &archive, false)
            .unwrap_err()
            .to_string()
            .contains("checksum")
    );
    let dir = base.join("example");
    assert!(!dir.join("active").exists());
    fs::write(dir.join(format!(".included-{}", r.packages[0].sha256)), []).unwrap();
    assert!(seed(base, &r, &archive, false).unwrap().is_none());
    assert!(seed(base, &r, &archive, true).is_err());
    r.packages[0].target = "other".into();
    assert!(seed(base, &r, &archive, false).is_err());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "downloads one real public plugin into a fresh temporary directory"]
    fn published_install_reports_progress() {
        let temp = tempfile::tempdir().unwrap();
        let releases = select_releases(catalog_all(OFFICIAL_CATALOG).unwrap(), true).unwrap();
        let release = releases.iter().find(|r| r.id == "dota2").unwrap();
        let mut events = Vec::new();
        let installed = install_with_progress(temp.path(), release, |p| events.push(p)).unwrap();
        assert!(installed_matches_release(&installed, release));
        let downloaded: Vec<_> = events
            .iter()
            .filter_map(|p| match p {
                InstallProgress::Downloading { received, expected } => Some((*received, *expected)),
                _ => None,
            })
            .collect();
        assert!(downloaded.windows(2).all(|w| w[0].0 <= w[1].0));
        let (bytes, expected) = downloaded.last().copied().unwrap();
        assert!(bytes > 0);
        if let Some(expected) = expected {
            assert_eq!(bytes, expected);
        }
        assert!(events.ends_with(&[InstallProgress::Verifying, InstallProgress::Installing]));
        println!(
            "Verified real package transfer of {bytes} bytes (Content-Length {expected:?}), {} progress events",
            events.len()
        );
    }
    /// Uses only the public organization catalog and a newly-created temp dir.
    /// Run manually; the normal offline suite never downloads or runs releases.
    #[test]
    #[ignore = "downloads and probes the public Windows/Linux/macOS release packages"]
    fn published_catalog_installs_both_plugins() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("plugins");
        let releases = catalog(OFFICIAL_CATALOG, true).expect("load canonical catalog");
        for id in ["dota2", "ravenswatch"] {
            let release = releases
                .iter()
                .find(|release| release.id == id)
                .expect("published plugin listing");
            let package = release
                .packages
                .iter()
                .find(|package| package.target == target())
                .unwrap();
            // Reproduce the real earlier preview layout: same version metadata,
            // executable present, but not sourced from the release archive.
            let old = base.join(id).join(&release.version);
            fs::create_dir_all(&old).unwrap();
            let manifest = Manifest {
                id: id.into(),
                name: release.name.clone(),
                version: release.version.clone(),
                api: API,
                target: target().into(),
                entrypoint: package.entrypoint.clone(),
                description: "Local preview".into(),
                author: String::new(),
                homepage: String::new(),
                game_processes: Vec::new(),
            };
            fs::write(
                old.join("manifest.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            fs::create_dir_all(old.join(&package.entrypoint).parent().unwrap()).unwrap();
            fs::write(old.join(&package.entrypoint), b"old preview executable").unwrap();
            fs::write(old.join("preview-note.txt"), b"preserve local preview").unwrap();
            activate(&base, id, &release.version).unwrap();
            let local = read_version(&base, id, &release.version).unwrap();
            assert!(!installed_matches_release(&local, release));
            eprintln!(
                "Repairing {id} {} {} from the live catalog",
                release.version,
                target()
            );
            let got = install(&base, release).unwrap_or_else(|error| panic!("{id}: {error:#}"));
            assert_eq!(got.manifest.id, id);
            assert!(installed_matches_release(&got, release));
            assert!(
                fs::read_dir(base.join(id)).unwrap().any(|entry| {
                    entry
                        .unwrap()
                        .path()
                        .join("previous/preview-note.txt")
                        .is_file()
                }),
                "old preview files were not preserved"
            );
            let repeat = install(&base, release).unwrap();
            assert_eq!(repeat.dir, got.dir);
            assert!(installed_matches_release(&repeat, release));
            assert!(
                fs::metadata(repeat.dir.join(&package.entrypoint))
                    .unwrap()
                    .len()
                    > 1_000_000
            );
        }
        assert_eq!(installed(&base).len(), 2);
    }

    #[test]
    fn rc_only_game_is_discoverable_without_replacing_stable_release() {
        fn release(id: &str, version: &str, prerelease: bool) -> Release {
            Release {
                id: id.into(),
                name: id.into(),
                version: version.into(),
                api: API,
                description: String::new(),
                author: String::new(),
                homepage: String::new(),
                prerelease,
                packages: vec![Package {
                    target: target().into(),
                    url: "https://example.invalid/plugin.zip".into(),
                    sha256: "a".repeat(64),
                    entrypoint: "game".into(),
                }],
            }
        }
        let entries = vec![
            release("dota2", "0.1.2-rc2", true),
            release("ravenswatch", "0.4.1", false),
            release("ravenswatch", "0.5.0-rc1", true),
        ];
        let stable = select_releases(entries.clone(), false).unwrap();
        assert_eq!(
            stable
                .iter()
                .map(|r| r.version.as_str())
                .collect::<Vec<_>>(),
            ["0.1.2-rc2", "0.4.1"]
        );
        let preview = select_releases(entries, true).unwrap();
        assert_eq!(
            preview
                .iter()
                .map(|r| r.version.as_str())
                .collect::<Vec<_>>(),
            ["0.1.2-rc2", "0.5.0-rc1"]
        );
    }

    #[test]
    fn official_defaults_migrate_but_custom_catalogs_are_preserved() {
        for old in [
            "",
            " https://buddy-kit.github.io/Buddy/index.json ",
            "https://buddy-kit.github.io/buddy/index.json",
            "https://dk2b-buddy.github.io/Buddy/index.json",
        ] {
            assert_eq!(
                normalize_catalog_url(old, OFFICIAL_CATALOG),
                OFFICIAL_CATALOG
            );
        }
        assert_eq!(
            normalize_catalog_url("https://example.invalid/plugins.json", OFFICIAL_CATALOG),
            "https://example.invalid/plugins.json"
        );
        assert_eq!(
            normalize_catalog_url("", "https://example.invalid/index.json"),
            "https://example.invalid/index.json"
        );
    }

    #[test]
    fn receipt_requires_provenance_and_complete_package() {
        let root = tempfile::tempdir().unwrap();
        let manifest = Manifest {
            id: "dota2".into(),
            name: "Dota".into(),
            version: "1.0.0".into(),
            api: API,
            target: target().into(),
            entrypoint: "game".into(),
            description: String::new(),
            author: String::new(),
            homepage: String::new(),
            game_processes: Vec::new(),
        };
        let installed = Installed {
            manifest,
            dir: root.path().to_owned(),
        };
        let p = Package {
            target: target().into(),
            url: "https://example.invalid/plugin.zip".into(),
            sha256: "a".repeat(64),
            entrypoint: "game".into(),
        };
        fs::write(root.path().join("game"), b"demo").unwrap();
        fs::write(root.path().join("manifest.json"), b"{}").unwrap();
        assert!(!matches_package(&installed, &p));
        let receipt = InstallReceipt {
            sha256: p.sha256.clone(),
            files: vec![
                "manifest.json".into(),
                "game".into(),
                "companion.dll".into(),
            ],
        };
        fs::write(
            root.path().join(INSTALL_RECEIPT),
            serde_json::to_vec(&receipt).unwrap(),
        )
        .unwrap();
        assert!(
            !matches_package(&installed, &p),
            "missing companion must trigger repair"
        );
        fs::write(root.path().join("companion.dll"), b"present").unwrap();
        assert!(matches_package(&installed, &p));
        let changed = Package {
            sha256: "b".repeat(64),
            ..p
        };
        assert!(!matches_package(&installed, &changed));
    }

    #[test]
    fn rejects_traversal_and_invalid_ids() {
        for p in ["../escape", "a/../../b", "C:/a", "/a", "a\\b", "a//b"] {
            assert!(!safe_relative(p), "{p}");
        }
        assert!(safe_relative("bin/buddy.exe"));
        assert!(!id_ok("../dota2"));
        assert!(id_ok("dota2"));
    }
    #[test]
    fn switches_versions_without_mutating_previous() {
        let t = tempfile::tempdir().unwrap();
        for v in ["1.0.0", "1.1.0"] {
            let dir = t.path().join("dota2").join(v);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("game"), v).unwrap();
            let m = Manifest {
                id: "dota2".into(),
                name: "Dota".into(),
                version: v.into(),
                api: API,
                target: target().into(),
                entrypoint: "game".into(),
                description: String::new(),
                author: String::new(),
                homepage: String::new(),
                game_processes: Vec::new(),
            };
            fs::write(dir.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        }
        activate(t.path(), "dota2", "1.0.0").unwrap();
        activate(t.path(), "dota2", "1.1.0").unwrap();
        assert_eq!(installed(t.path())[0].manifest.version, "1.1.0");
        assert_eq!(versions(t.path(), "dota2").unwrap().len(), 2);
        activate(t.path(), "dota2", "1.0.0").unwrap();
        assert_eq!(installed(t.path())[0].manifest.version, "1.0.0");
    }
    #[test]
    fn real_native_packages_install_without_rebuilding_host() {
        let t = tempfile::tempdir().unwrap();
        for (env, id, name, ver, entry) in [
            (
                "BUDDY_TEST_DOTA_EXE",
                "dota2",
                "Dota 2",
                "0.1.2-rc2",
                "dk2b.exe",
            ),
            (
                "BUDDY_TEST_RAVEN_EXE",
                "ravenswatch",
                "Ravenswatch",
                "0.4.1",
                "ravenswatch-buddy.exe",
            ),
        ] {
            let Ok(exe) = std::env::var(env) else {
                continue;
            };
            let expected = std::env::var(format!("{env}_VERSION")).ok();
            let ver = expected.as_deref().unwrap_or(ver);
            let entry = if cfg!(windows) {
                entry
            } else {
                entry.trim_end_matches(".exe")
            };
            let m = Manifest {
                id: id.into(),
                name: name.into(),
                version: ver.into(),
                api: API,
                target: target().into(),
                entrypoint: entry.into(),
                description: String::new(),
                author: String::new(),
                homepage: String::new(),
                game_processes: Vec::new(),
            };
            let path = t.path().join(format!("{id}.zip"));
            let mut writer = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            let opt = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .unix_permissions(0o755);
            writer.start_file("manifest.json", opt).unwrap();
            writer.write_all(&serde_json::to_vec(&m).unwrap()).unwrap();
            writer.start_file(entry, opt).unwrap();
            std::io::copy(&mut fs::File::open(exe).unwrap(), &mut writer).unwrap();
            writer.finish().unwrap();
            let package = Package {
                target: target().into(),
                url: "https://example.invalid/plugin.zip".into(),
                sha256: format!("{:x}", Sha256::digest(fs::read(&path).unwrap())),
                entrypoint: entry.into(),
            };
            let r = Release {
                id: id.into(),
                name: name.into(),
                version: ver.into(),
                api: API,
                description: String::new(),
                author: String::new(),
                homepage: String::new(),
                prerelease: false,
                packages: vec![package.clone()],
            };
            let base = t.path().join("plugins");
            let got = install_verified_archive(&base, &r, &package, &path).unwrap();
            assert_eq!(got.manifest.id, id);
            assert!(installed(&base).iter().any(|i| i.manifest.id == id));
        }
    }
}
