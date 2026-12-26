//! Optional read-only plugin summaries, separate from recording archives.
use super::*;
use std::io::Write;

const BLOCK: usize = 30 * 1024;
const MAX: usize = 2 << 20;
const PREFIX: &[u8] = b"catalog-v1:";

#[derive(Clone, Copy)]
pub struct Catalog {
    pub export: fn(&Path) -> Result<Vec<u8>>,
    pub validate: fn(&[u8]) -> Result<()>,
}

pub(super) struct Snapshot {
    data: Vec<u8>,
    hash: blake3::Hash,
}

impl Snapshot {
    pub(super) fn new(data: Vec<u8>) -> Result<Self> {
        ensure!(data.len() <= MAX, "Catalog too large");
        Ok(Self {
            hash: blake3::hash(&data),
            data,
        })
    }
    pub(super) fn reply(&self, request: &[u8]) -> Option<Vec<u8>> {
        let index = u16::from_le_bytes(request.strip_prefix(PREFIX)?.try_into().ok()?) as usize;
        let mut reply = self.hash.as_bytes().to_vec();
        reply.extend(self.data.get(index * BLOCK..)?.iter().take(BLOCK));
        Some(reply)
    }
}

pub(super) async fn pull(
    net: &Transport,
    peer: &str,
    lib: &Library,
    catalog: Catalog,
) -> Result<()> {
    let mut buffer = Vec::new();
    let mut revision = None;
    for index in 0..=(MAX / BLOCK) {
        let mut req = PREFIX.to_vec();
        req.extend((index as u16).to_le_bytes());
        let reply = net.request(peer, req).await?;
        ensure!((32..=32 + BLOCK).contains(&reply.len()), "Bad catalog page");
        let (hash, data) = reply.split_at(32);
        ensure!(
            revision.get_or_insert_with(|| hash.to_vec()) == hash,
            "Catalog changed"
        );
        ensure!(buffer.len() + data.len() <= MAX, "Catalog too large");
        buffer.extend(data);
        if data.len() < BLOCK {
            ensure!(
                blake3::hash(&buffer).as_bytes() == hash,
                "Incomplete catalog"
            );
            (catalog.validate)(&buffer)?;
            let dir = recordings::cache_folder(lib, peer)?;
            let dest = dir.join("catalog.bin");
            ensure!(!dest.is_symlink(), "Linked catalog");
            if fs::read(&dest).is_ok_and(|b| b == buffer) {
                return Ok(());
            }
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(&buffer)?;
            tmp.persist(dest)?;
            return Ok(());
        }
    }
    anyhow::bail!("Incomplete catalog")
}

#[test]
fn catalog_pages_are_bounded_and_revisioned() {
    let data = vec![42; BLOCK + 1];
    let snapshot = Snapshot::new(data.clone()).unwrap();
    let page = |n: u16| snapshot.reply(&[PREFIX, &n.to_le_bytes()].concat());
    assert_eq!(page(0).unwrap().len(), 32 + BLOCK);
    assert_eq!(&page(1).unwrap()[32..], &[42]);
    assert!(page(2).is_none());
    assert!(snapshot.reply(b"List").is_none());
    assert!(Snapshot::new(vec![0; MAX + 1]).is_err());
}
