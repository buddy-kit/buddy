//! Only public social routes leave the private device group. Each installation
//! independently proves its own identity and retains its own transport keys.
use super::*;

type Routes = BTreeMap<String, String>;
#[derive(Serialize, Deserialize)]
pub(crate) struct Directory {
    identity: (String, String),
    roster: Roster,
    pub(crate) history: Option<serde_json::Value>,
}

impl Roster {
    pub(super) fn changed(&mut self, id: &str, removed: bool) -> Result<()> {
        let version = self.changes.entry(id.into()).or_default();
        *version = (
            version
                .0
                .checked_add(1)
                .context("Friend revision overflow")?,
            removed,
        );
        Ok(())
    }
    pub(super) fn owner(&self, proof: &profile::Proof) -> Result<String> {
        let id = proof.id();
        if self.friends.contains_key(id) {
            return Ok(id.into());
        }
        let mut matches = self.links.iter().filter(|(friend, links)| {
            self.friends.contains_key(*friend) && links.get(id) == Some(&proof.route)
        });
        let (owner, _) = matches.next().context("Unconfirmed friend route")?;
        ensure!(matches.next().is_none(), "Ambiguous friend route");
        Ok(owner.clone())
    }
    pub(super) fn remove_contact(&mut self, id: &str) {
        self.friends.remove(id);
        self.receipts.remove(id);
        self.routes.remove(id);
        self.links.remove(id);
        self.link_versions.remove(id);
        self.active.remove(id);
    }
}
impl Store {
    pub(crate) fn directory(&self) -> Result<Directory> {
        let identity = (self.id()?, self.route_id()?);
        let _lock = self.lock()?;
        let mut roster = self.roster()?;
        roster.receipts.clear();
        roster.active.clear();
        let history = self
            .chat()
            .recent(&roster.friends.keys().cloned().collect(), 12 * 1024)
            .ok();
        Ok(Directory {
            identity,
            roster,
            history,
        })
    }
    pub(crate) fn merge_directory(
        &self,
        peer: &str,
        d: Directory,
        trusted: &BTreeSet<String>,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let mut siblings: BTreeMap<String, (String, String)> =
            read(&self.0.join("personal-routes.json"))?;
        let old = siblings.clone();
        siblings.retain(|device, _| trusted.contains(device));
        siblings.insert(
            peer.into(),
            (canonical_id(&d.identity.0)?, canonical_id(&d.identity.1)?),
        );
        if old != siblings {
            put(&self.0.join("personal-routes.json"), &siblings)?
        }
        let mut local = self.roster()?;
        let mut dirty = false;
        for (id, event) in &d.roster.changes {
            let id = canonical_id(id)?;
            if event.1 && local.changes.get(&id).is_none_or(|v| event > v) {
                local.remove_contact(&id);
                local.changes.insert(id, *event);
                dirty = true;
            }
        }
        for (id, friend) in &d.roster.friends {
            let id = canonical_id(id)?;
            if id == self.id()? {
                continue;
            }
            let event = d.roster.changes.get(&id).copied().unwrap_or_default();
            if event.1 || local.changes.get(&id).is_some_and(|v| *v > event) {
                continue;
            }
            let proof = d.roster.routes.get(&id).context("Missing friend proof")?;
            ensure!(proof.id() == id, "Invalid friend profile");
            if !local.friends.contains_key(&id) || local.changes.get(&id).is_none_or(|v| *v < event)
            {
                proof.verify(&proof.route)?;
                let mut friend = friend.clone().validate()?;
                if let Some(old) = local.friends.get(&id) {
                    friend.preserve_newer_avatar(old);
                }
                local.friends.insert(id.clone(), friend);
                local.routes.insert(id.clone(), proof.clone());
                local.changes.insert(id.clone(), event);
                dirty = true;
            }
            if let Some(links) = d.roster.links.get(&id) {
                let rev = d.roster.link_versions.get(&id).copied().unwrap_or_default();
                if rev > local.link_versions.get(&id).copied().unwrap_or_default() {
                    local.link_versions.insert(id.clone(), rev);
                    local.links.insert(id, links.clone());
                    dirty = true;
                }
            }
        }
        if dirty {
            put(&self.0.join("friends-v1.json"), &local)?
        }
        if let Some(mut history) = d.history {
            if let Some(map) = history.as_object_mut() {
                map.retain(|id, _| local.friends.contains_key(id));
            }
            self.chat()
                .import_history(history, &local.friends.into_keys().collect())?;
        }
        Ok(())
    }

    pub(super) fn public_links(&self) -> Result<Routes> {
        let siblings: BTreeMap<String, (String, String)> =
            read(&self.0.join("personal-routes.json"))?;
        let trusted = crate::replica::DeviceStore::at(
            self.0.parent().context("Missing root")?.join("devices"),
        )
        .trusted_devices()?;
        let mut links: Routes = siblings
            .into_iter()
            .filter(|(id, _)| trusted.contains(id))
            .map(|(_, v)| v)
            .collect();
        links.insert(self.id()?, self.route_id()?);
        Ok(links)
    }

    pub(super) fn remember_links(
        &self,
        id: &str,
        proof: &profile::Proof,
        links: Routes,
    ) -> Result<()> {
        ensure!(
            links.len() <= 32 && links.get(proof.id()) == Some(&proof.route),
            "Invalid public route list"
        );
        for (person, route) in &links {
            ensure!(
                canonical_id(person)? == *person && canonical_id(route)? == *route,
                "Invalid social identity"
            );
        }
        let _lock = self.lock()?;
        let mut r = self.roster()?;
        ensure!(r.owner(proof)? == id, "Unknown social identity");
        // An alternate may chat, but cannot extend the trust chain.
        if proof.id() != id {
            return Ok(());
        }
        if r.links.get(id) != Some(&links) {
            let v = r.link_versions.entry(id.into()).or_default();
            *v = v.checked_add(1).context("Link revision overflow")?;
            r.links.insert(id.into(), links);
            put(&self.0.join("friends-v1.json"), &r)?;
        }
        Ok(())
    }

    pub(super) fn verified_alternate(
        &self,
        id: &str,
        proof: &profile::Proof,
        friend: Option<Friend>,
    ) -> Result<()> {
        proof.verify(&proof.route)?;
        let _lock = self.lock()?;
        let mut r = self.roster()?;
        ensure!(r.owner(proof)? == id, "Unknown alternate identity");
        let mut dirty = r.active.get(id) != Some(&proof.route);
        r.active.insert(id.into(), proof.route.clone());
        if let Some(friend) = friend {
            let mut friend = friend.validate()?;
            if let Some(old) = r.friends.get(id) {
                friend.preserve_newer_avatar(old);
            }
            dirty |= r.friends.get(id) != Some(&friend);
            r.friends.insert(id.into(), friend);
        }
        if dirty {
            put(&self.0.join("friends-v1.json"), &r)?
        }
        Ok(())
    }
    pub(super) fn destinations(&self, id: &str) -> Result<Vec<String>> {
        let r = self.roster()?;
        let mut routes = vec![self.route(id)?];
        for route in r
            .routes
            .get(id)
            .map(|p| &p.route)
            .into_iter()
            .chain(r.links.get(id).into_iter().flat_map(|l| l.values()))
        {
            if !routes.contains(route) {
                routes.push(route.clone())
            }
        }
        Ok(routes)
    }
}

#[test]
fn alternate_chat_route_expires_when_removed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let make = |name| Store::at(dir.path().join(name));
    let a = make("a");
    let b = make("b");
    let x = make("x");
    let stranger = make("unknown");
    x.test_confirm_friend(&a)?;
    let mut inbox = Inbox::new();
    let route = |s: &Store| -> Result<_> { Ok((s.id()?, s.route_id()?)) };
    let ping = |inbox: &mut Inbox, s: &Store| {
        inbox.receive(&x, &s.route_id()?, Call::Profile(s.profile()?, s.proof()?))
    };
    assert!(matches!(ping(&mut inbox, &b)?, Reply::Denied));
    inbox.receive(
        &x,
        &a.route_id()?,
        Call::Links([route(&a)?, route(&b)?].into(), a.proof()?),
    )?;
    assert!(matches!(ping(&mut inbox, &b)?, Reply::Profile(..)));
    inbox.receive(
        &x,
        &b.route_id()?,
        Call::Links([route(&b)?, route(&stranger)?].into(), b.proof()?),
    )?;
    assert!(matches!(ping(&mut inbox, &stranger)?, Reply::Denied));
    inbox.receive(
        &x,
        &a.route_id()?,
        Call::Links([route(&a)?].into(), a.proof()?),
    )?;
    assert!(matches!(ping(&mut inbox, &b)?, Reply::Denied));
    assert_eq!(x.route(&a.id()?)?, a.route_id()?);
    Ok(())
}
