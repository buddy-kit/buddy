//! Versioned package discovery and install, with no native Rust ABI across projects.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Child, Command},
    time::Duration,
};

pub const API: u32 = 1;
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
const MAX_CATALOG: u64 = 4 * 1024 * 1024;
const MAX_FILES: usize = 4096;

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
pub fn catalog(url: &str, include_rc: bool) -> Result<Vec<Release>> {
    ensure!(
        reqwest::Url::parse(url)?.scheme() == "https",
        "catalog must use HTTPS"
    );
    let mut res = http()?.get(url).send()?.error_for_status()?;
    ensure!(
        res.url().scheme() == "https",
        "catalog redirected to insecure URL"
    );
    let mut bytes = Vec::new();
    res.by_ref().take(MAX_CATALOG + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_CATALOG, "catalog too large");
    let cat: Catalog = serde_json::from_slice(&bytes)?;
    ensure!(cat.schema == 1, "unsupported catalog schema");
    let mut newest: BTreeMap<String, Release> = BTreeMap::new();
    for r in cat.plugins {
        check_release(&r)?;
        let v = version(&r.version)?;
        if r.api != API
            || !r.packages.iter().any(|p| p.target == target())
            || (!include_rc && (r.prerelease || !v.pre.is_empty()))
        {
            continue;
        }
        if newest
            .get(&r.id)
            .is_none_or(|old| v > version(&old.version).expect("validated"))
        {
            newest.insert(r.id.clone(), r);
        }
    }
    Ok(newest.into_values().collect())
}

#[derive(Clone, Debug)]
pub struct Installed {
    pub manifest: Manifest,
    pub dir: PathBuf,
}
impl Installed {
    pub fn launch(&self) -> Result<Child> {
        Ok(Command::new(self.dir.join(&self.manifest.entrypoint))
            .current_dir(&self.dir)
            .spawn()?)
    }
}
fn validate_manifest(m: &Manifest, id: &str, v: &str) -> Result<()> {
    ensure!(
        id_ok(id) && m.id == id && m.version == v && m.api == API && m.target == target(),
        "mismatching plugin identity or API/target"
    );
    version(v)?;
    ensure!(safe_relative(&m.entrypoint), "invalid entrypoint");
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
fn unpack<R: Read + Seek>(source: R, into: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(source)?;
    ensure!(archive.len() <= MAX_FILES, "too many package entries");
    let mut total = 0u64;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        let name = file.name().trim_end_matches('/');
        ensure!(safe_relative(name), "unsafe archive path");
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
    Ok(())
}
fn handshake(in_dir: &Path, m: &Manifest) -> Result<()> {
    let mut cmd = Command::new(in_dir.join(&m.entrypoint));
    cmd.arg("--buddy-plugin-info").current_dir(in_dir);
    // Avoid hanging the manager on an invalid plugin. Only checksum-verified artifacts from the chosen trusted catalog are launched.
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "plugin handshake failed");
            break;
        }
        if start.elapsed() > Duration::from_secs(8) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("plugin handshake timed out");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let mut buf = Vec::new();
    child
        .stdout
        .take()
        .context("missing plugin stdout")?
        .take(64 * 1024)
        .read_to_end(&mut buf)?;
    let info: Info = serde_json::from_slice(&buf).context("invalid plugin handshake")?;
    ensure!(
        info.id == m.id && info.api == m.api && info.version == m.version,
        "plugin handshake mismatch"
    );
    Ok(())
}
pub fn install(base: &Path, r: &Release) -> Result<Installed> {
    check_release(r)?;
    ensure!(r.api == API, "incompatible plugin API");
    let p = r
        .packages
        .iter()
        .find(|p| p.target == target())
        .context("no package for this platform")?;
    if let Ok(old) = read_version(base, &r.id, &r.version) {
        activate(base, &r.id, &r.version)?;
        return Ok(old);
    }
    let plugin_dir = base.join(&r.id);
    fs::create_dir_all(&plugin_dir)?;
    let mut work = tempfile::NamedTempFile::new_in(&plugin_dir)?;
    let mut res = http()?.get(&p.url).send()?.error_for_status()?;
    ensure!(res.url().scheme() == "https", "insecure redirect");
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0;
    loop {
        let n = res.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= MAX_PACKAGE, "package too large");
        h.update(&buf[..n]);
        work.write_all(&buf[..n])?;
    }
    ensure!(
        format!("{:x}", h.finalize()).eq_ignore_ascii_case(&p.sha256),
        "package checksum mismatch"
    );
    install_verified_archive(base, r, p, work.path())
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
    let stage = tempfile::tempdir_in(&plugin_dir)?;
    unpack(fs::File::open(archive)?, stage.path())?;
    let m: Manifest = serde_json::from_slice(&fs::read(stage.path().join("manifest.json"))?)?;
    validate_manifest(&m, &r.id, &r.version)?;
    ensure!(m.entrypoint == p.entrypoint, "package entrypoint mismatch");
    ensure!(
        stage.path().join(&m.entrypoint).is_file(),
        "missing plugin binary"
    );
    handshake(stage.path(), &m)?;
    let dest = plugin_dir.join(&r.version);
    ensure!(
        !dest.exists(),
        "version directory already exists; old files preserved"
    );
    fs::rename(stage.path(), &dest)?;
    activate(base, &r.id, &r.version)?;
    read_version(base, &r.id, &r.version)
}

#[cfg(test)]
mod tests {
    use super::*;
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
            let entry = if cfg!(windows) { entry } else { entry.trim_end_matches(".exe") };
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
