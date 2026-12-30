//! Private own-device profile authority. No profile signing secret or private
//! device roster is sent to friends. A signed chain identifies the current
//! authority; each authority and transport key are distinct per installation.
//! This RC uses one writable authority, not distributed consensus.
use crate::{canonical_id, invites};
use anyhow::{Context, Result, ensure};
use iroh::{EndpointId, SecretKey, Signature};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
const MAX_HANDOFFS: usize = 16;
const CERT_TTL: u64 = 300;
const MAX_MEMBERS: usize = 32;
pub(crate) const PREFIX: &[u8] = b"buddy-private-profile/1:";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Change {
    next: String,
    signature: Vec<u8>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chain {
    genesis: String,
    changes: Vec<Change>,
}
fn sign(key: &SecretKey, body: &impl Serialize) -> Result<Vec<u8>> {
    Ok(key.sign(&serde_json::to_vec(body)?).to_bytes().to_vec())
}
fn verify(id: &str, body: &impl Serialize, signature: &[u8]) -> Result<()> {
    let id: EndpointId = id.parse()?;
    let sig = Signature::from_bytes(signature.try_into().context("Invalid profile signature")?);
    id.verify(&serde_json::to_vec(body)?, &sig)?;
    Ok(())
}
impl Chain {
    pub fn id(&self) -> &str {
        &self.genesis
    }
    fn current(&self) -> &str {
        self.changes.last().map_or(&self.genesis, |c| &c.next)
    }
    fn hash(&self) -> Result<String> {
        Ok(blake3::hash(&serde_json::to_vec(self)?)
            .to_hex()
            .to_string())
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            canonical_id(&self.genesis)? == self.genesis && self.changes.len() <= MAX_HANDOFFS,
            "Invalid profile chain"
        );
        let mut prefix = Self {
            genesis: self.genesis.clone(),
            changes: vec![],
        };
        for c in &self.changes {
            ensure!(
                canonical_id(&c.next)? == c.next && c.next != prefix.current(),
                "Invalid authority transition"
            );
            verify(
                prefix.current(),
                &("buddy-profile-handoff/1", prefix.hash()?, &c.next),
                &c.signature,
            )?;
            prefix.changes.push(c.clone());
        }
        Ok(())
    }
    pub fn extends(&self, old: &Chain) -> bool {
        self.genesis == old.genesis && self.changes.starts_with(&old.changes)
    }
    fn advance(&self, key: &SecretKey, next: &str) -> Result<Self> {
        self.validate()?;
        ensure!(
            key.public().to_string() == self.current() && self.changes.len() < MAX_HANDOFFS,
            "Profile authority unavailable"
        );
        ensure!(
            canonical_id(next)? == next && next != self.current(),
            "Invalid successor"
        );
        let mut new = self.clone();
        new.changes.push(Change {
            next: next.into(),
            signature: sign(key, &("buddy-profile-handoff/1", self.hash()?, next))?,
        });
        Ok(new)
    }
}
/// A single-report authorization, signed by the stable profile authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportRequest {
    pub report_id: String,
    pub digest: String,
    pub receiver: String,
    pub uploader: String,
}
impl ReportRequest {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.report_id.len() == 36
                && self
                    .report_id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || b == b'-'),
            "Invalid report ID"
        );
        ensure!(
            self.digest.len() == 64
                && self
                    .digest
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "Invalid report digest"
        );
        ensure!(
            canonical_id(&self.receiver)? == self.receiver
                && canonical_id(&self.uploader)? == self.uploader,
            "Invalid report route"
        );
        Ok(())
    }
}
const REPORT_TTL: u64 = 600;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportClaim {
    chain: Chain,
    name: String,
    request: ReportRequest,
    expires: u64,
    signature: Vec<u8>,
}
impl ReportClaim {
    pub fn id(&self) -> &str {
        self.chain.id()
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn chain(&self) -> &Chain {
        &self.chain
    }
    pub fn verify(&self, expected: &ReportRequest) -> Result<()> {
        self.request.validate()?;
        self.chain.validate()?;
        ensure!(
            &self.request == expected,
            "Report authorization does not match upload"
        );
        ensure!(
            crate::device_identity::normalize(&self.name)? == self.name,
            "Invalid profile name"
        );
        let now = invites::now();
        ensure!(
            self.expires > now && self.expires <= now + REPORT_TTL + 30,
            "Expired report authorization"
        );
        verify(self.chain.current(), &self.body()?, &self.signature)
    }
    fn body(&self) -> Result<(&'static str, String, &str, &ReportRequest, u64)> {
        Ok((
            "buddy-profile-report/1",
            self.chain.hash()?,
            &self.name,
            &self.request,
            self.expires,
        ))
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Proof {
    pub(crate) chain: Chain,
    pub(crate) route: String,
    expires: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    visibility: Option<(u64, bool)>,
    signature: Vec<u8>,
}
impl Proof {
    pub(crate) fn id(&self) -> &str {
        self.chain.id()
    }
    fn body(&self) -> Result<serde_json::Value> {
        let hash = self.chain.hash()?;
        Ok(match self.visibility {
            Some((revision, invisible)) => serde_json::to_value((
                "buddy-profile-route/2",
                hash,
                &self.route,
                self.expires,
                revision,
                invisible,
            ))?,
            None => {
                serde_json::to_value(("buddy-profile-route/1", hash, &self.route, self.expires))?
            }
        })
    }
    pub(crate) fn invisible(&self) -> bool {
        self.visibility.is_some_and(|(_, value)| value)
    }
    pub(crate) fn newer_visibility(&self, old: &Proof) -> bool {
        self.visibility.map(|v| v.0) > old.visibility.map(|v| v.0)
    }
    pub(crate) fn verify(&self, authenticated_route: &str) -> Result<()> {
        self.chain.validate()?;
        ensure!(
            self.route == canonical_id(authenticated_route)?
                && self.expires > invites::now()
                && self.expires <= invites::now() + CERT_TTL + 30,
            "Invalid or expired profile route"
        );
        verify(self.chain.current(), &self.body()?, &self.signature)
    }
    pub(crate) fn accepts(&self, old: &Proof) -> bool {
        self.chain.extends(&old.chain)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Member {
    authority: String,
    route: String,
}
impl Member {
    fn validate(&self) -> Result<()> {
        ensure!(
            canonical_id(&self.authority)? == self.authority
                && canonical_id(&self.route)? == self.route,
            "Invalid profile member"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Document {
    chain: Chain,
    head: Option<String>,
    members: BTreeMap<String, Member>,
    revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    invisible: Option<(u64, bool)>,
    signature: Vec<u8>,
}
impl Document {
    fn body(&self) -> Result<serde_json::Value> {
        let hash = self.chain.hash()?;
        Ok(match self.invisible {
            Some(invisible) => serde_json::to_value((
                "buddy-private-membership/2",
                hash,
                &self.head,
                &self.members,
                self.revision,
                invisible,
            ))?,
            None => serde_json::to_value((
                "buddy-private-membership/1",
                hash,
                &self.head,
                &self.members,
                self.revision,
            ))?,
        })
    }
    fn sign(&mut self, key: &SecretKey) -> Result<()> {
        self.signature = sign(key, &self.body()?)?;
        Ok(())
    }
    fn validate(&self) -> Result<()> {
        self.chain.validate()?;
        ensure!(self.members.len() <= MAX_MEMBERS, "Too many devices");
        if let Some(head) = &self.head {
            ensure!(
                self.members
                    .get(head)
                    .is_some_and(|m| m.authority == self.chain.current()),
                "Invalid profile head"
            );
        } else {
            ensure!(self.members.is_empty(), "Invalid unbound profile");
        }
        for (id, m) in &self.members {
            ensure!(canonical_id(id)? == *id, "Invalid private device ID");
            m.validate()?;
        }
        // During a handoff the departing authority signs the final document.
        // Its signature is accepted only for the immediate successor chain.
        if verify(self.chain.current(), &self.body()?, &self.signature).is_err() {
            let prev = self
                .chain
                .changes
                .len()
                .checked_sub(1)
                .context("Invalid membership signature")?;
            let mut old = self.chain.clone();
            old.changes.truncate(prev);
            verify(old.current(), &self.body()?, &self.signature)?;
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Bundle {
    document: Document,
    pub(crate) roster: serde_json::Value,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) chat_history: Option<serde_json::Value>,
    #[serde(default)]
    pub(crate) presence: BTreeMap<String, u64>,
    #[serde(default)]
    pub(crate) avatar_sync: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) avatar_version: Option<crate::social::AvatarVersion>,
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Call {
    Join(Member),
    Sync,
    Remove(String),
    Update(Bundle),
    ForwardRename(String),
    ForwardInvisible(bool),
    AuthorizeReport(ReportRequest),
    ForwardChat {
        peer: String,
        id: String,
        payload: crate::chat::Payload,
    },
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Reply {
    Bundle(Bundle),
    Denied(String),
    Updated,
    ChatQueued(String),
    NameUpdated,
    InvisibleUpdated,
    ReportAuthorized(ReportClaim),
}
#[derive(Clone)]
pub(crate) struct Store(PathBuf);
fn save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let dir = path.parent().context("Missing profile path")?;
    fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut f, value)?;
    f.flush()?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}
impl Store {
    pub(crate) fn at(root: PathBuf) -> Self {
        Self(root)
    }
    fn lock(&self) -> Result<fs::File> {
        fs::create_dir_all(&self.0)?;
        let f = fs::File::options()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(self.0.join("profile.lock"))?;
        f.lock()?;
        Ok(f)
    }
    fn key(&self) -> Result<SecretKey> {
        let dir = self.0.join("authority");
        fs::create_dir_all(&dir)?;
        crate::identity(&dir)
    }
    fn path(&self) -> PathBuf {
        self.0.join("profile-v1.json")
    }
    fn document_unlocked(&self) -> Result<Document> {
        match fs::read(self.path()) {
            Ok(raw) => {
                let d: Document = serde_json::from_slice(&raw)?;
                d.validate()?;
                Ok(d)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let key = self.key()?;
                let mut d = Document {
                    chain: Chain {
                        genesis: key.public().to_string(),
                        changes: vec![],
                    },
                    head: None,
                    members: BTreeMap::new(),
                    revision: 0,
                    invisible: None,
                    signature: vec![],
                };
                d.sign(&key)?;
                save(&self.path(), &d)?;
                Ok(d)
            }
            Err(e) => Err(e.into()),
        }
    }
    fn document(&self) -> Result<Document> {
        let _lock = self.lock()?;
        self.document_unlocked()
    }
    pub(crate) fn id(&self) -> Result<String> {
        Ok(self.document()?.chain.id().into())
    }
    pub(crate) fn authoritative(&self) -> Result<bool> {
        Ok(self.document()?.chain.current() == self.key()?.public().to_string())
    }
    pub(crate) fn proof(&self, route: &str) -> Result<Proof> {
        let d = self.document()?;
        let k = self.key()?;
        ensure!(
            d.chain.current() == k.public().to_string(),
            "Use the controlling device for social changes"
        );
        let mut p = Proof {
            chain: d.chain,
            route: canonical_id(route)?,
            expires: invites::now() + CERT_TTL,
            visibility: Some(d.invisible.unwrap_or((0, false))),
            signature: vec![],
        };
        p.signature = sign(&k, &p.body()?)?;
        Ok(p)
    }
    pub(crate) fn report_claim(
        &self,
        requester: Option<&str>,
        request: ReportRequest,
        name: String,
    ) -> Result<ReportClaim> {
        request.validate()?;
        let _lock = self.lock()?;
        let d = self.document_unlocked()?;
        if let Some(requester) = requester {
            ensure!(d.members.contains_key(requester), "Device not in profile");
        }
        let key = self.authorize(&d)?;
        let mut claim = ReportClaim {
            chain: d.chain,
            name: crate::device_identity::normalize(&name)?,
            request,
            expires: invites::now() + REPORT_TTL,
            signature: vec![],
        };
        claim.signature = sign(&key, &claim.body()?)?;
        Ok(claim)
    }
    pub(crate) fn member(&self, route: &str) -> Result<Member> {
        Ok(Member {
            authority: self.key()?.public().to_string(),
            route: canonical_id(route)?,
        })
    }
    fn authorize(&self, d: &Document) -> Result<SecretKey> {
        let k = self.key()?;
        ensure!(
            d.chain.current() == k.public().to_string(),
            "Profile control is on another device"
        );
        Ok(k)
    }
    pub(crate) fn head(&self) -> Result<Option<String>> {
        Ok(self.document()?.head)
    }
    pub(crate) fn bind(&self, private_id: &str, route: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut d = self.document_unlocked()?;
        if d.head.is_none() {
            let key = self.authorize(&d)?;
            let id = canonical_id(private_id)?;
            d.members.insert(id.clone(), self.member(route)?);
            d.head = Some(id);
            d.revision += 1;
            d.sign(&key)?;
            save(&self.path(), &d)?;
        }
        Ok(())
    }
    pub(crate) fn invisible(&self) -> Result<bool> {
        Ok(self.document()?.invisible.is_some_and(|(_, value)| value))
    }
    pub(crate) fn set_invisible(&self, invisible: bool) -> Result<()> {
        let _lock = self.lock()?;
        let mut d = self.document_unlocked()?;
        let key = self.authorize(&d)?;
        if d.invisible.is_some_and(|(_, value)| value) != invisible {
            d.revision = d
                .revision
                .checked_add(1)
                .context("Profile revision exhausted")?;
            d.invisible = Some((d.revision, invisible));
            d.sign(&key)?;
            save(&self.path(), &d)?;
        }
        Ok(())
    }
    pub(crate) fn bump(&self) -> Result<()> {
        let _lock = self.lock()?;
        let mut d = self.document_unlocked()?;
        let key = self.authorize(&d)?;
        d.revision = d
            .revision
            .checked_add(1)
            .context("Profile revision exhausted")?;
        d.sign(&key)?;
        save(&self.path(), &d)
    }
    pub(crate) fn fresh(&self) -> Result<bool> {
        let d = self.document()?;
        Ok(d.members.len() <= 1 && d.chain.changes.is_empty())
    }
    pub(crate) fn eligible(&self) -> Result<bool> {
        let d = self.document()?;
        let local = self.key()?.public().to_string();
        Ok(d.head.is_none() || d.members.values().any(|m| m.authority == local))
    }
    pub(crate) fn members(&self) -> Result<Vec<String>> {
        Ok(self.document()?.members.into_keys().collect())
    }
    pub(crate) fn bundle(&self, roster: serde_json::Value, name: String) -> Result<Bundle> {
        let d = self.document()?;
        self.authorize(&d)?;
        Ok(self.export(d, roster, name))
    }
    pub(crate) fn has_member(&self, id: &str) -> Result<bool> {
        Ok(self.document()?.members.contains_key(id))
    }
    fn export(&self, d: Document, roster: serde_json::Value, name: String) -> Bundle {
        Bundle {
            document: d,
            roster,
            name,
            chat_history: None,
            presence: BTreeMap::new(),
            avatar_sync: false,
            avatar_version: None,
        }
    }
    pub(crate) fn handle(
        &self,
        peer: &str,
        call: Call,
        roster: serde_json::Value,
        name: String,
    ) -> Result<Bundle> {
        let peer = canonical_id(peer)?;
        let _lock = self.lock()?;
        let mut d = self.document_unlocked()?;
        match call {
            Call::Join(member) => {
                // Explicit trusted-device consent is checked by the transport
                // adapter before this handler is reached.
                let key = self.authorize(&d)?;
                member.validate()?;
                ensure!(d.head.is_some(), "Profile is not linked to local device");
                ensure!(
                    d.members.get(&peer).is_none_or(|old| old == &member),
                    "Device credential changed; remove it before re-enrolling"
                );
                ensure!(
                    d.members.contains_key(&peer) || d.members.len() < MAX_MEMBERS,
                    "Too many devices"
                );
                if d.members.insert(peer, member).is_none() {
                    d.revision += 1;
                    d.sign(&key)?;
                    save(&self.path(), &d)?;
                }
            }
            Call::Sync => {
                ensure!(d.members.contains_key(&peer), "Device is not a member");
                // Active head exports; former head may retry delivery of the
                // last signed handoff only to its designated successor.
                if self.authorize(&d).is_err() {
                    ensure!(
                        d.head.as_deref() == Some(&peer),
                        "Profile control is on another device"
                    );
                }
            }
            Call::Update(_)
            | Call::ForwardChat { .. }
            | Call::ForwardRename(_)
            | Call::ForwardInvisible(_)
            | Call::AuthorizeReport(_) => {
                anyhow::bail!("Requires authenticated adapter dispatch")
            }
            Call::Remove(target) => {
                let key = self.authorize(&d)?;
                ensure!(d.members.contains_key(&peer), "Device is not a member");
                ensure!(
                    d.members.contains_key(&target) && d.members.len() > 1,
                    "Cannot remove last device"
                );
                if d.head.as_deref() == Some(&target) {
                    ensure!(
                        peer != target,
                        "A surviving device must request authority transfer"
                    );
                    let successor = d.members.get(&peer).context("Successor not enrolled")?;
                    d.chain = d.chain.advance(&key, &successor.authority)?;
                    d.head = Some(peer.clone());
                }
                d.members.remove(&target);
                d.revision += 1;
                d.sign(&key)?;
                save(&self.path(), &d)?;
            }
        }
        Ok(self.export(d, roster, name))
    }
    pub(crate) fn accept(
        &self,
        source: &str,
        local: &str,
        bundle: &Bundle,
        allow_join: bool,
        empty_roster: bool,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let mut d = self.document_unlocked()?;
        let incoming = &bundle.document;
        incoming.validate()?;
        let local = canonical_id(local)?;
        let source = canonical_id(source)?;
        let ours = incoming
            .members
            .get(&local)
            .context("This device was not enrolled or was revoked")?;
        ensure!(
            ours.authority == self.key()?.public().to_string(),
            "Wrong profile member credential"
        );
        if d.chain.id() != incoming.chain.id() {
            ensure!(
                allow_join && empty_roster && d.members.len() <= 1 && d.chain.changes.is_empty(),
                "Local profile already contains data; explicit migration required"
            );
            ensure!(
                incoming.head.as_deref() == Some(&source),
                "Join must be authorized by inviter"
            );
        } else {
            ensure!(
                incoming.chain.extends(&d.chain) && incoming.revision >= d.revision,
                "Stale or divergent profile state"
            );
            ensure!(
                d.head.as_deref() == Some(&source) || incoming.head.as_deref() == Some(&source),
                "Not the profile head"
            );
        }
        d = incoming.clone();
        // Current successor signs the transferred private state using its OWN
        // key, never a key copied from the departing device.
        if self.authoritative_for(&d)? {
            d.sign(&self.key()?)?;
        }
        save(&self.path(), &d)?;
        Ok(())
    }
    fn authoritative_for(&self, d: &Document) -> Result<bool> {
        Ok(d.chain.current() == self.key()?.public().to_string())
    }
    pub(crate) fn remove_local_member(&self, local: &str, target: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut d = self.document_unlocked()?;
        if !d.members.contains_key(target) {
            return Ok(());
        }
        let key = self.authorize(&d)?;
        ensure!(
            d.head.as_deref() == Some(local) && target != local && d.members.len() > 1,
            "Cannot remove controlling device here"
        );
        d.members.remove(target);
        d.revision += 1;
        d.sign(&key)?;
        save(&self.path(), &d)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn id() -> String {
        SecretKey::generate().public().to_string()
    }
    #[test]
    fn report_claim_binds_every_upload_field_and_rejects_stale_chain() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("a"));
        let b = Store::at(tmp.path().join("b"));
        let (ad, bd, ar, br) = (id(), id(), id(), id());
        a.bind(&ad, &ar)?;
        b.bind(&bd, &br)?;
        let request = ReportRequest {
            report_id: "12345678-1234-1234-1234-123456789012".into(),
            digest: "a".repeat(64),
            receiver: id(),
            uploader: id(),
        };
        let original = a.report_claim(None, request.clone(), "Personal profile".into())?;
        original.verify(&request)?;
        assert_eq!(original.id(), a.id()?);
        assert_eq!(original.name(), "Personal profile");
        let mut wrong = request.clone();
        wrong.digest = "b".repeat(64);
        assert!(original.verify(&wrong).is_err());
        wrong = request.clone();
        wrong.uploader = id();
        assert!(original.verify(&wrong).is_err());
        wrong = request.clone();
        wrong.receiver = id();
        assert!(original.verify(&wrong).is_err());
        let mut forged = original.clone();
        forged.name = "Someone else".into();
        assert!(forged.verify(&request).is_err());
        forged = original.clone();
        forged.expires = invites::now() - 1;
        assert!(forged.verify(&request).is_err());
        assert!(
            a.report_claim(Some(&bd), request.clone(), "Personal profile".into())
                .is_err()
        );
        let bundle = a.handle(
            &bd,
            Call::Join(b.member(&br)?),
            serde_json::json!({}),
            "Personal profile".into(),
        )?;
        b.accept(&ad, &bd, &bundle, true, true)?;
        let forwarded = a.report_claim(Some(&bd), request.clone(), "Personal profile".into())?;
        forwarded.verify(&request)?;
        let handoff = a.handle(
            &bd,
            Call::Remove(ad.clone()),
            serde_json::json!({}),
            "Personal profile".into(),
        )?;
        b.accept(&ad, &bd, &handoff, false, false)?;
        let successor = b.report_claim(None, request.clone(), "Renamed profile".into())?;
        successor.verify(&request)?;
        assert_eq!(original.id(), successor.id());
        assert!(successor.chain().extends(original.chain()));
        assert!(!original.chain().extends(successor.chain()));
        assert!(
            a.report_claim(None, request.clone(), "Personal profile".into())
                .is_err()
        );
        let wire = serde_json::to_string(&successor)?;
        assert!(
            !wire.contains(&ad)
                && !wire.contains(&bd)
                && !wire.contains(&ar)
                && !wire.contains(&br)
        );
        Ok(())
    }
    #[test]
    fn signed_head_handoff_and_no_private_roster_in_route() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = Store::at(tmp.path().join("a"));
        let b = Store::at(tmp.path().join("b"));
        let outsider = Store::at(tmp.path().join("c"));
        let (ad, bd, cd, ar, br) = (id(), id(), id(), id(), id());
        a.bind(&ad, &ar)?;
        b.bind(&bd, &br)?;
        let initial = a.id()?;
        let old = a.proof(&ar)?;
        old.verify(&ar)?;
        let payload = serde_json::json!({"friends":{"f":"known"}});
        let package = a.handle(
            &bd,
            Call::Join(b.member(&br)?),
            payload.clone(),
            "Profile".into(),
        )?;
        b.accept(&ad, &bd, &package, true, true)?;
        assert_eq!(a.id()?, b.id()?);
        assert!(!b.authoritative()?);
        assert!(b.proof(&br).is_err());
        assert!(
            a.handle(&cd, Call::Sync, payload.clone(), "Profile".into())
                .is_err()
        );
        assert!(outsider.accept(&ad, &cd, &package, true, true).is_err());
        let handoff = a.handle(
            &bd,
            Call::Remove(ad.clone()),
            payload.clone(),
            "Profile".into(),
        )?;
        b.accept(&ad, &bd, &handoff, false, false)?;
        assert_eq!(handoff.roster, payload);
        assert_eq!(b.id()?, initial);
        assert!(b.authoritative()?);
        assert!(!a.authoritative()?);
        assert!(!b.has_member(&ad)?);
        assert!(
            b.handle(&ad, Call::Sync, payload.clone(), "Profile".into())
                .is_err()
        );
        let new = b.proof(&br)?;
        new.verify(&br)?;
        assert!(new.accepts(&old));
        assert!(!old.accepts(&new));
        let wire = serde_json::to_string(&new)?;
        assert!(!wire.contains(&ad) && !wire.contains(&bd) && !wire.contains(&ar));
        assert!(new.verify(&ar).is_err());
        assert!(a.proof(&ar).is_err());
        assert!(b.accept(&ad, &bd, &package, false, false).is_err());
        Ok(())
    }
}
