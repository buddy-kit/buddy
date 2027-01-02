//! One local, packaged adapter per service. No network-selected executables.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
    sync::{Mutex, OnceLock},
};

struct Worker {
    child: Child,
    output: BufReader<ChildStdout>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Adapter {
    program: PathBuf,
    root: PathBuf,
    worker: Mutex<Option<Worker>>,
}
static INSTANCE: OnceLock<Adapter> = OnceLock::new();
static DESCRIPTION: OnceLock<(String, Vec<String>)> = OnceLock::new();

pub fn start(root: &Path) -> Result<bool> {
    let dir = env::var_os("BUDDY_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/local/libexec/buddy"));
    if !dir.try_exists()? {
        return Ok(false);
    }
    let mut candidates = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry
                .file_name()
                .to_string_lossy()
                .starts_with("buddy-server-")
        {
            candidates.push(entry.path());
        }
    }
    let program = match &candidates[..] {
        [] => return Ok(false),
        [p] => p.clone(),
        _ => bail!("Configure a directory with one game adapter"),
    };
    INSTANCE
        .set(Adapter {
            program,
            root: root.to_owned(),
            worker: Mutex::new(None),
        })
        .map_err(|_| anyhow::anyhow!("Already initialized"))?;
    let description = request("describe", "")?;
    let protocol = description["protocol"]
        .as_str()
        .context("Missing protocol")?;
    ensure!(
        !protocol.is_empty() && protocol.len() <= 255,
        "Invalid protocol"
    );
    let artwork = serde_json::from_value(description["art"].clone())?;
    DESCRIPTION
        .set((protocol.into(), artwork))
        .map_err(|_| anyhow::anyhow!("Already initialized"))?;
    Ok(true)
}
fn request(op: &str, arg: &str) -> Result<Value> {
    let adapter = INSTANCE.get().context("No game adapter")?;
    let mut slot = adapter
        .worker
        .lock()
        .map_err(|_| anyhow::anyhow!("Plugin worker unavailable"))?;
    if slot.is_none() {
        let mut child = Command::new(&adapter.program)
            .arg("serve-v1")
            .env("BUDDY_ARCHIVE", &adapter.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = BufReader::new(child.stdout.take().context("No plugin output")?);
        *slot = Some(Worker { child, output });
    }
    let mut worker = slot.take().unwrap();
    let input = worker.child.stdin.as_mut().context("No plugin input")?;
    let mut packet = serde_json::to_vec(&(op, arg))?;
    packet.push(b'\n');
    input.write_all(&packet)?;
    let mut line = String::new();
    (&mut worker.output).take(256 << 20).read_line(&mut line)?;
    ensure!(line.ends_with('\n'), "Incomplete plugin response");
    *slot = Some(worker);
    let answer: Value = serde_json::from_str(&line)?;
    ensure!(!answer.is_null(), "Invalid plugin response");
    Ok(answer)
}
pub fn protocol() -> &'static [u8] {
    DESCRIPTION.get().unwrap().0.as_bytes()
}
pub fn archive_artwork() -> &'static [String] {
    &DESCRIPTION.get().unwrap().1
}
pub fn archive_name(name: &str) -> bool {
    request("accept", name).is_ok_and(|x| x == true)
}
pub fn valid_artwork(bytes: &[u8]) -> bool {
    request("texture", &STANDARD.encode(bytes)).is_ok_and(|x| x == true)
}
pub fn verify_archive(file: &mut fs::File) -> Result<()> {
    let program = &INSTANCE.get().context("No game adapter")?.program;
    ensure!(
        Command::new(program)
            .arg("verify")
            .stdin(file.try_clone()?)
            .status()?
            .success(),
        "Invalid recording"
    );
    Ok(())
}
pub fn list() -> Result<Value> {
    request("list", "")
}
pub fn review(key: &str) -> Result<Value> {
    request("review", key)
}
