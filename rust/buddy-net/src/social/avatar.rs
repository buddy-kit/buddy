//! Fixed-size, data-only portraits. Remote bytes are never decoded as an image
//! container, so malformed dimensions/decompression bombs cannot reach the UI.
use super::*;
use std::io::Read;

pub const AVATAR_SIDE: usize = 32;
const AVATAR_BYTES: usize = AVATAR_SIDE * AVATAR_SIDE * 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Avatar {
    rgba_hex: String,
}
impl Avatar {
    pub fn from_rgba(rgba: &[u8]) -> Result<Self> {
        ensure!(rgba.len() == AVATAR_BYTES, "Invalid portrait dimensions");
        const DIGITS: &[u8] = b"0123456789abcdef";
        let mut hex = String::with_capacity(AVATAR_BYTES * 2);
        for byte in rgba {
            hex.push(DIGITS[(byte >> 4) as usize] as char);
            hex.push(DIGITS[(byte & 15) as usize] as char);
        }
        Ok(Self { rgba_hex: hex })
    }
    pub fn pixels(&self) -> Result<Vec<u8>> {
        ensure!(
            self.rgba_hex.len() == AVATAR_BYTES * 2,
            "Invalid portrait size"
        );
        fn digit(b: u8) -> Result<u8> {
            match b {
                b'0'..=b'9' => Ok(b - b'0'),
                b'a'..=b'f' => Ok(b - b'a' + 10),
                _ => bail!("Invalid portrait encoding"),
            }
        }
        self.rgba_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| Ok(digit(pair[0])? << 4 | digit(pair[1])?))
            .collect()
    }
    pub fn digest(&self) -> Result<String> {
        Ok(blake3::hash(&self.pixels()?).to_hex().to_string())
    }
}
pub(super) fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn load(path: &Path) -> Result<Option<Avatar>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let limit = (AVATAR_BYTES * 2 + 128) as u64;
    ensure!(file.metadata()?.len() <= limit, "Oversized portrait");
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "Oversized portrait");
    let avatar: Avatar = serde_json::from_slice(&bytes)?;
    avatar.pixels()?;
    Ok(Some(avatar))
}

/// Ordered revision of the user's shared portrait. Origin resolves concurrent
/// edits deterministically; the origin is an opaque random value, not a device ID.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AvatarVersion {
    counter: u64,
    origin: String,
}
impl AvatarVersion {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.counter > 0 && valid_digest(&self.origin),
            "Invalid avatar revision"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SharedAvatar {
    pub(crate) version: AvatarVersion,
    pub(super) avatar: Avatar,
}
impl SharedAvatar {
    pub(super) fn validate(&self) -> Result<()> {
        self.version.validate()?;
        self.avatar.pixels()?;
        Ok(())
    }
}

impl Store {
    fn avatar_origin(&self) -> Result<String> {
        let path = self.0.join("avatar-origin-v1.json");
        if let Some(origin) = read::<Option<String>>(&path)? {
            ensure!(valid_digest(&origin), "Invalid avatar origin");
            return Ok(origin);
        }
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)?;
        let origin = blake3::hash(&bytes).to_hex().to_string();
        put(&path, &origin)?;
        Ok(origin)
    }
    pub(super) fn shared_avatar_unlocked(&self) -> Result<Option<SharedAvatar>> {
        let path = self.0.join("shared-avatar-v2.json");
        if let Some(state) = read::<Option<SharedAvatar>>(&path)? {
            state.validate()?;
            return Ok(Some(state));
        }
        // Migrate the legacy host portrait once. It originated in the local
        // Steam cache, so record that source without treating it as a new edit.
        let Some(avatar) = load(&self.0.join("avatar-v1.json"))? else {
            return Ok(None);
        };
        let state = SharedAvatar {
            version: AvatarVersion {
                counter: 1,
                origin: self.avatar_origin()?,
            },
            avatar,
        };
        put(&path, &state)?;
        let digest = state.avatar.digest()?;
        if !self.0.join("avatar-source-v1.json").exists() {
            put(&self.0.join("avatar-source-v1.json"), &digest)?;
        }
        Ok(Some(state))
    }
    pub(crate) fn shared_avatar(&self) -> Result<Option<SharedAvatar>> {
        let _lock = self.lock()?;
        self.shared_avatar_unlocked()
    }
    pub(crate) fn merge_shared_avatar(&self, incoming: Option<SharedAvatar>) -> Result<()> {
        let Some(incoming) = incoming else {
            return Ok(());
        };
        incoming.validate()?;
        let _lock = self.lock()?;
        ensure!(self.eligible()?, "Device revoked");
        let current = self.shared_avatar_unlocked()?;
        if let Some(current) = current {
            if incoming.version == current.version {
                ensure!(
                    incoming.avatar == current.avatar,
                    "Conflicting avatar revision"
                );
                return Ok(());
            }
            if incoming.version < current.version {
                return Ok(());
            }
        }
        put(&self.0.join("shared-avatar-v2.json"), &incoming)
    }
    /// Observe the current local Steam source, not an unconditional overwrite
    /// of the shared profile. Importing an image must not change this observed
    /// fingerprint: an unchanged old local cache cannot win back on restart.
    pub fn set_avatar(&self, avatar: &Avatar) -> Result<()> {
        let digest = avatar.digest()?;
        let _lock = self.lock()?;
        ensure!(self.eligible()?, "Device revoked");
        let current = self.shared_avatar_unlocked()?;
        let source = self.0.join("avatar-source-v1.json");
        let previous: Option<String> = read(&source)?;
        if previous.as_ref() == Some(&digest) {
            return Ok(());
        }
        // First observation after receiving a shared portrait is only a local
        // baseline. Subsequent real changes can publish from any linked device.
        let changed = previous.is_some() || current.is_none();
        if changed && current.as_ref().is_none_or(|v| v.avatar != *avatar) {
            let counter = current
                .as_ref()
                .map_or(0, |v| v.version.counter)
                .checked_add(1)
                .context("Avatar revision exhausted")?;
            let state = SharedAvatar {
                version: AvatarVersion {
                    counter,
                    origin: self.avatar_origin()?,
                },
                avatar: avatar.clone(),
            };
            put(&self.0.join("shared-avatar-v2.json"), &state)?;
        }
        put(&source, &digest)
    }
    pub fn avatar(&self) -> Result<Option<Avatar>> {
        Ok(self.shared_avatar()?.map(|state| state.avatar))
    }
    fn avatar_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self
            .0
            .join("friend-avatars")
            .join(format!("{}.json", canonical_id(id)?)))
    }
    pub(super) fn cached_avatar_digest(&self, id: &str) -> Option<String> {
        load(&self.avatar_path(id).ok()?)
            .ok()
            .flatten()?
            .digest()
            .ok()
    }
    /// A previously verified portrait remains visible while a newer advertised
    /// image is being fetched. Only a confirmed identity can access its cache.
    pub fn friend_avatar(&self, id: &str) -> Result<Option<Avatar>> {
        let id = canonical_id(id)?;
        if !self.friends()?.contains_key(&id) {
            return Ok(None);
        }
        load(&self.avatar_path(&id)?)
    }
    pub(super) fn cache_friend_avatar(&self, id: &str, avatar: Avatar) -> Result<()> {
        let id = canonical_id(id)?;
        let digest = avatar.digest()?;
        let _lock = self.lock()?;
        ensure!(self.authoritative()?, "Profile control moved");
        ensure!(
            self.roster()?
                .friends
                .get(&id)
                .and_then(|f| f.avatar_digest.as_ref())
                == Some(&digest),
            "Portrait no longer belongs to current confirmed friend"
        );
        let path = self.avatar_path(&id)?;
        if self.cached_avatar_digest(&id).as_deref() != Some(&digest) {
            put(&path, &avatar)?;
        }
        Ok(())
    }
}
