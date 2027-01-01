//! Observed-remove objects. Retired revision IDs stay durable so an offline
//! device cannot resurrect old values. Concurrent edits retain distinct heads.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const MAX: usize = 8 << 20;
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Collection {
    heads: BTreeMap<String, BTreeMap<String, Value>>,
    retired: BTreeSet<String>,
    deleted: BTreeSet<String>,
}

fn token() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Object identity unavailable"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn valid(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Collection {
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str, &Value, bool)> {
        self.heads.iter().flat_map(|(id, versions)| {
            let conflict = versions.len() > 1 || self.deleted.contains(id);
            versions
                .iter()
                .map(move |(rev, v)| (id.as_str(), rev.as_str(), v, conflict))
        })
    }

    pub fn insert(&mut self, data: Value) -> Result<(String, String)> {
        let id = token()?;
        let rev = token()?;
        self.heads.insert(id.clone(), [(rev.clone(), data)].into());
        Ok((id, rev))
    }

    // Only retire a revision actually observed by this editor.
    pub fn remove(&mut self, id: &str, rev: &str) -> Result<()> {
        self.retire(id, rev)?;
        if !self.heads.contains_key(id) {
            self.deleted.insert(id.into());
        }
        Ok(())
    }

    fn retire(&mut self, id: &str, rev: &str) -> Result<()> {
        let heads = self
            .heads
            .get_mut(id)
            .ok_or_else(|| anyhow::anyhow!("Unknown object"))?;
        ensure!(heads.remove(rev).is_some(), "Revision changed");
        self.retired.insert(rev.into());
        if heads.is_empty() {
            self.heads.remove(id);
        }
        Ok(())
    }

    pub fn edit(&mut self, id: &str, rev: &str, data: Value) -> Result<(String, String)> {
        let next = token()?;
        let key = if self.deleted.contains(id) {
            token()?
        } else {
            id.to_owned()
        };
        self.retire(id, rev)?;
        self.heads
            .entry(key.clone())
            .or_default()
            .insert(next.clone(), data);
        Ok((key, next))
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.heads.len() <= 8192
                && self.retired.len() <= 100_000
                && self.deleted.len() <= 100_000
                && self.retired.iter().chain(&self.deleted).all(|s| valid(s)),
            "Invalid history"
        );
        let mut seen = BTreeSet::new();
        for (id, heads) in &self.heads {
            ensure!(
                valid(id) && (1..=64).contains(&heads.len()),
                "Invalid object"
            );
            for rev in heads.keys() {
                ensure!(
                    valid(rev) && !self.retired.contains(rev) && seen.insert(rev),
                    "Invalid revision"
                );
            }
        }
        ensure!(serde_json::to_vec(self)?.len() <= MAX, "Collection full");
        Ok(())
    }

    pub fn merge(&mut self, other: Self) -> Result<()> {
        other.validate()?;
        let mut next = self.clone();
        next.retired.extend(other.retired);
        next.deleted.extend(other.deleted);
        for (id, versions) in other.heads {
            let heads = next.heads.entry(id).or_default();
            for (rev, data) in versions {
                ensure!(
                    heads.get(&rev).is_none_or(|v| *v == data),
                    "Conflicting revision"
                );
                heads.insert(rev, data);
            }
        }
        next.heads.retain(|_, versions| {
            versions.retain(|rev, _| !next.retired.contains(rev));
            !versions.is_empty()
        });
        next.validate()?;
        *self = next;
        Ok(())
    }
}

#[test]
fn offline_edits_deletes_retries_and_explicit_recovery() -> Result<()> {
    let mut base = Collection::default();
    let (id, rev) = base.insert(1.into())?;
    let (mut a, mut b, mut c) = (base.clone(), base.clone(), base.clone());
    let (_, ra) = a.edit(&id, &rev, 2.into())?;
    let (_, rb) = b.edit(&id, &rev, 3.into())?;
    c.remove(&id, &rev)?;
    a.merge(b.clone())?;
    b.merge(a.clone())?;
    assert_eq!(a, b);
    assert_eq!(a.entries().filter(|v| v.3).count(), 2);
    a.remove(&id, &ra)?;
    a.merge(base.clone())?;
    assert_eq!(a.entries().count(), 1);
    assert!(!a.entries().next().unwrap().3);
    c.merge(a.clone())?;
    a.merge(c.clone())?;
    assert_eq!(a, c);
    assert!(a.entries().next().unwrap().3);
    let (new, _) = a.edit(&id, &rb, 4.into())?;
    assert_ne!(id, new);
    a.merge(b)?;
    a.merge(base)?;
    assert_eq!(a.entries().count(), 1);
    assert!(!a.entries().next().unwrap().3);
    Ok(())
}
