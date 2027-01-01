//! Game-independent private chat anti-entropy over the same mutually verified
//! device endpoint as avatars. Discovery carries ROUTING ONLY; Iroh encrypts
//! the connection, and every request/reply is signed and bound to the peer,
//! expiry, route and request nonce. No friend Call/Reply contains read state.
use super::*;
use private_chat::{Call, Entry, Reply};

impl Service {
    pub(super) fn chat_reply(&self, call: Call) -> Result<Reply> {
        // receive() already holds the trusted-device registry lock.
        let _lock = self.store.lock()?;
        ensure!(self.store.eligible()?, "Profile device revoked");
        let confirmed = self.store.roster()?.friends.into_keys().collect();
        self.store.chat().private_reply(call, &confirmed)
    }
    fn local_entries(&self, friend: &str) -> Result<BTreeMap<String, Entry>> {
        let _lock = self.store.lock()?;
        ensure!(
            self.store.eligible()? && self.store.roster()?.friends.contains_key(friend),
            "Friend not confirmed on this device"
        );
        self.store.chat().private_entries(friend)
    }
    async fn ask_chat(
        &self,
        net: &Transport,
        peer: &str,
        route: &str,
        call: Call,
    ) -> Result<Reply> {
        match self.ask(net, peer, route, Body::Chat(call)).await? {
            Body::ChatReply(reply) => Ok(reply),
            _ => bail!("Invalid private chat acknowledgement"),
        }
    }
    fn import_entry(&self, device: &str, friend: &str, entry: &Entry, data: &[u8]) -> Result<()> {
        self.devices.with_trusted_avatar_peer(device, || {
            let _lock = self.store.lock()?;
            ensure!(
                self.store.eligible()? && self.store.roster()?.friends.contains_key(friend),
                "Friend not confirmed on this device"
            );
            self.store.chat().private_import(friend, entry, data)
        })
    }
    fn import_markers(&self, device: &str, friend: &str, ids: &BTreeSet<String>) -> Result<()> {
        self.devices.with_trusted_avatar_peer(device, || {
            let _lock = self.store.lock()?;
            ensure!(
                self.store.eligible()? && self.store.roster()?.friends.contains_key(friend),
                "Friend not confirmed on this device"
            );
            self.store.chat().mark_read(friend, ids)
        })
    }
    async fn fetch_entry(
        &self,
        net: &Transport,
        peer: &str,
        route: &str,
        friend: &str,
        entry: &Entry,
    ) -> Result<Vec<u8>> {
        entry.validate()?;
        let mut data = Vec::with_capacity(entry.size);
        while data.len() < entry.size {
            let Reply::Chunk { offset, bytes } = self
                .ask_chat(
                    net,
                    peer,
                    route,
                    Call::Fetch {
                        peer: friend.into(),
                        entry: entry.clone(),
                        offset: data.len(),
                    },
                )
                .await?
            else {
                bail!("Invalid private chat chunk reply");
            };
            let chunk = private_chat::decode_chunk(&bytes)?;
            ensure!(
                offset == data.len()
                    && chunk.len() == (entry.size - data.len()).min(private_chat::CHUNK_BYTES),
                "Invalid private chat chunk offset or length"
            );
            data.extend(chunk);
        }
        Ok(data)
    }
    async fn sync_contact(
        &self,
        net: &Transport,
        peer: &str,
        route: &str,
        friend: &str,
        local: BTreeMap<String, Entry>,
    ) -> Result<()> {
        let mut after = None::<String>;
        let mut remaining = 64usize;
        for _ in 0..=512 / private_chat::INDEX_PAGE {
            let Reply::Index { entries, next } = self
                .ask_chat(
                    net,
                    peer,
                    route,
                    Call::Index {
                        peer: friend.into(),
                        after: after.clone(),
                    },
                )
                .await?
            else {
                bail!("Invalid private index reply");
            };
            ensure!(
                entries
                    .first()
                    .is_none_or(|entry| after.as_ref().is_none_or(|a| &entry.key > a)),
                "Nonadvancing private index"
            );
            let mut markers = BTreeSet::new();
            for entry in entries {
                if let Some(old) = local.get(&entry.key)
                    && old.digest == entry.digest
                    && old.size == entry.size
                {
                    if entry.read && !old.read {
                        markers.insert(entry.key[1..].to_owned());
                    }
                    continue;
                }
                let data = self.fetch_entry(net, peer, route, friend, &entry).await?;
                self.import_entry(peer, friend, &entry, &data)?;
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
            }
            if !markers.is_empty() {
                self.import_markers(peer, friend, &markers)?;
            }
            if remaining == 0 || next.is_none() {
                return Ok(());
            }
            after = next;
        }
        bail!("Private index exceeded bound")
    }
    pub(super) async fn sync_private_chat(
        &self,
        net: &Transport,
        peer: &str,
        route: &str,
    ) -> Result<()> {
        // Rotate the bounded catalog page each round, so an unavailable or
        // massive conversation cannot starve the rest. The durable per-message
        // merge (not a cursor) is the acknowledgement; after an offline gap
        // both sides rediscover everything missing from their local digest.
        let after = self.chat_cursors.lock().unwrap().get(peer).cloned();
        let Reply::Catalog { contacts, next } = self
            .ask_chat(
                net,
                peer,
                route,
                Call::Catalog {
                    after: after.clone(),
                },
            )
            .await?
        else {
            bail!("Invalid private catalog reply");
        };
        ensure!(
            contacts
                .first()
                .is_none_or(|c| after.as_ref().is_none_or(|a| &c.peer > a)),
            "Nonadvancing private catalog"
        );
        {
            let mut cursors = self.chat_cursors.lock().unwrap();
            if let Some(next) = next {
                cursors.insert(peer.into(), next);
            } else {
                cursors.remove(peer);
            }
        }
        for contact in contacts {
            let Ok(entries) = self.local_entries(&contact.peer) else {
                continue;
            };
            let digest = blake3::hash(&serde_json::to_vec(&entries)?)
                .to_hex()
                .to_string();
            if digest != contact.digest {
                // Refuse conflicting or malformed entries without stopping
                // another conversation. The next catalog retry will attempt it.
                let _ = self
                    .sync_contact(net, peer, route, &contact.peer, entries)
                    .await;
            }
        }
        Ok(())
    }
}
