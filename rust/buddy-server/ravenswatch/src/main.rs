//! Local adapter. Only Buddy owns the network, credentials and HTTP listener.
use anyhow::{Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ravenswatch_buddy::plugin::{self, ArchiveIndex};
use serde_json::{Value, json};
use std::{
    env,
    fs::File,
    io::{self, BufRead, Write},
    os::fd::AsFd,
    path::PathBuf,
};

fn main() -> Result<()> {
    match env::args().nth(1).as_deref() {
        Some("--version") => {
            println!("Buddy Ravenswatch {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("verify") => {
            let mut file = File::from(io::stdin().as_fd().try_clone_to_owned()?);
            return plugin::verify_archive(&mut file).map_err(|e| anyhow::anyhow!("{e}"));
        }
        Some("serve-v1") => {}
        _ => bail!("Run via buddy-server"),
    }
    let root = PathBuf::from(
        env::var_os("BUDDY_ARCHIVE").ok_or_else(|| anyhow::anyhow!("Missing archive"))?,
    );
    let mut index = ArchiveIndex::default();
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let (op, arg): (String, String) = serde_json::from_str(&line?)?;
        let answer = match op.as_str() {
            "describe" => {
                json!({"protocol":"buddy/ravenswatch/recordings/1", "art":plugin::archive_artwork()})
            }
            "accept" => json!(plugin::archive_name(&arg)),
            "texture" => json!(
                STANDARD
                    .decode(arg)
                    .is_ok_and(|data| plugin::valid_artwork(&data))
            ),
            "list" => index.list(&root).unwrap_or(Value::Null),
            "review" => index.review(&arg).unwrap_or(Value::Null),
            _ => Value::Null,
        };
        serde_json::to_writer(&mut out, &answer)?;
        out.write_all(b"\n")?;
        out.flush()?;
    }
    Ok(())
}
