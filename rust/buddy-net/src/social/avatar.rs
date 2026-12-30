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

impl Store {
    pub fn set_avatar(&self, avatar: &Avatar) -> Result<()> {
        avatar.pixels()?;
        let _lock = self.lock()?;
        ensure!(
            self.authoritative()?,
            "Use controlling device to change profile portrait"
        );
        let path = self.0.join("avatar-v1.json");
        if load(&path).ok().flatten().as_ref() != Some(avatar) {
            put(&path, avatar)?;
        }
        Ok(())
    }
    pub fn avatar(&self) -> Result<Option<Avatar>> {
        load(&self.0.join("avatar-v1.json"))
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
    /// An obsolete cached file is never shown for a new portrait or removed friend.
    pub fn friend_avatar(&self, id: &str) -> Result<Option<Avatar>> {
        let id = canonical_id(id)?;
        let Some(digest) = self
            .friends()?
            .get(&id)
            .and_then(|f| f.avatar_digest.clone())
        else {
            return Ok(None);
        };
        Ok(load(&self.avatar_path(&id)?)?.filter(|a| a.digest().is_ok_and(|d| d == digest)))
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
