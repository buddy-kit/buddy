# Plugin sync boundaries

`buddy-net` provides authenticated Iroh transport and typed, bounded JSON RPC (`request_json`), short invitation lookup, and `recordings::Library` with optional `Live` adapter. Each protocol still owns authorization. The recordings service exports only local originals to mutually allowlisted endpoint IDs. Cache data and save files are never re-exported.

## Ravenswatch

The existing `buddy/ravenswatch/recordings/1` ALPN and legacy `List` / `Read` requests remain compatible. The new `LiveList` / `LiveRead` requests advertise bounded complete newline-framed prefixes. Each peer is polled independently approximately every three seconds; completed archive history is checked every minute and when an active stream disappears. Failed live probes back off; older peers without live support still exchange completed archives. A reconnect resumes from the existing validated prefix (checks a boundary chunk), and interrupted writes leave the prior prefix intact. Only verified JSONL prefixes and Zstandard archives are committed to `paired/<endpoint>/recordings` using the existing IDs. Once the valid completed archive arrives the preceding raw cache is removed. The viewer already indexes this location and suppresses raw/complete duplicates. Neither storage for locally recorded runs nor the replay format has changed. Both devices need a running sync worker. Ravenswatch can run it alongside the viewer or the headless recorder. The SDK allows a single owner per shared identity and a waiting worker can take over when the owner exits. By default each game requires its own consent. Personal groups opt into automatic introductions. See [registry and permissions](../README.md#recording-sync-for-plugin-developers).

## Dota

Dota Party exchange, departure and TeamSync now use the same typed `buddy-net::request_json` API with unchanged `Call` / `Answer` wire values and existing authenticated membership, visibility, and contact checks. Dota's game-specific telemetry projection and SQLite match history remain unchanged. Private own-device Dota history is **not** exported by this release.

A complete SQLite adapter should use `Store::read_only` (no migrations or recovery on the writer), cursor on `gsi_packets.id`, and export stable origin + `matches.id` + `capture_sessions.id`/`run_id` identities. Sessions with `ended_at` can be immutable; a match can have multiple sessions, so an interrupted session must not imply permanent match completion. Keep `Store::sanitize` applied and omit AI/chat, account secrets, configuration and unrelated tables. Reconstruct a separate, validated read-only peer cache or a dedicated remote match source; do not copy the active SQLite database/WAL or insert remote IDs into the local match table. The viewer's current `MatchSelection` addresses local IDs, so source-aware selection/import must accompany the exporter. The host currently picks one recording library and scopes its trust file by protocol. Multiplex a registry of game library adapters through the same personal-device identity and reciprocal allowlist before adding a second own-device history source. Dota Party's single writer currently lives behind `daemon.lock` and the existing daemon IPC endpoint; extracting social presence into the platform requires migrating that single owner, not starting a second Party writer beside it.

## Network hosting v1

The SDK stores the local choice in `platform-v1/network-v1.json`. The desktop
owns the chooser. A plugin can request it through `open_network(ctx)` but cannot
set a mode via the UI protocol. Old window messages remain unchanged.

A game opts into the NetworkWindow request and headless lifecycle with
`"shared_settings": true, "network_host_v1": true` in buddy-window.json.
The host supplies BUDDY_NETWORK_HOST=1 to the UI. Do not start a second listener.
Use buddy_net::local::Client with the game’s private control directory for
game settings. The headless entry point `--buddy-network-v1` runs
`buddy_net::local::adapter` using the existing Replica and the same directory.
It reserves stdin for owner lifetime and stdout for health checks. Loss of
the pipe stops the adapter. Keep UI, gameplay hooks and rendering out of it.
The SDK supervises active versions using the same loop in both hosting modes.
Adapters run as the signed-in user and inherit that user's permissions.

The control protocol uses length-limited versioned JSON over a private Unix
socket or local Windows named pipe. Its per-launch secret stays local. Remote
calls still use the game's existing Iroh protocol and paired-device permissions.
A successful local health check does not imply a particular peer is online.
A separate opt-in, `"bridge_v1": true`, maps `buddy --bridge --game ID -- ...`
to the active plugin's `play -- ...` command.

The scope is private device sync for participating games. Older plugins still
own their networking. A shared DeviceStore still serializes Replica listeners.
Concurrent games using the same identity need a multi-protocol Iroh endpoint
before a second Replica adapter can serve that identity simultaneously. Social
grants in Ravenswatch remain in the interactive session.

## Private game assets

Add `Replica::with_assets(discover)` alongside `with_catalog`. The discovery
callback runs on a blocking worker. Return `buddy_net::assets::Assets::new`
with a dedicated cache directory shared by all of this plugin's devices, a
per-file byte limit and a format validator. Register each wanted logical name
with an optional original file from the local installation. Use an allowlist,
reject paths outside the installation and never register a downloaded copy as
an original. A viewer without a game registers the same names with `None`.

Read from the installation first, then `cache.join(Assets::cache_name(name))`.
Names are stable across different local filenames. Change the name if old
bytes become incompatible. Files arrive individually by atomic replacement.
Watch the directory or refresh on a library scan. Deleting a device leaves the
shared cache available to other devices.

Only catalog-confirmed device pairs participate. Sharing a replay, following
a device and adding a friend grant no asset access. The empty archive cursor
(`{"List":""}`) probes support. Legacy workers return an empty list. A ready
peer answers `assets-v1:`. The receiver queries only missing logical IDs, up
to 512 at a time, and serializes pulls across peers. Pages carry a length and
content digest, with 30 KiB of payload at most. Each plugin can register up to
4096 names and must accept at most 4 MiB per file. Interrupted transfers retry
on later scans. Asset failures are independent of replay and save sync.

## Shared run favorites and cleanup

Plugins opt in with `Replica::with_retention(Retention { legacy_stars, groups, limit })`. Supply the initial stars for each owner, an oldest-first list of completed runs (each a group of archive filenames), and the recording device’s current limit. Zero means Unlimited. Exclude active recordings and user imports. Use `Retention::stars` and `set_star` with `None` for originals or the recording peer’s ID for a cached run. Group all parts of a resumed run together.

Call `Replica::request_cleanup()` on the recording device after a limit change or a new archive. A remote setting edit goes through the plugin’s normal settings authorization. Each owner merges stars from its confirmed devices. Any star protects the entire group, outside the count of newest unstarred runs. A disconnected device, missing grant or incompatible plugin blocks a pending cleanup until a complete round succeeds. Install the plugin on every paired device and keep their workers running together during cleanup.

The SDK stores per-owner star counters and cleanup receipts under `.retention-v1` alongside the recordings directory. Keep this state with the library. Existing stars are imported once per owner. Only an explicit cleanup receipt from the original recording device can remove the corresponding cached archive, and the filename and content hash must both match. A local star added after that scan protects the cached copy but cannot restore an already removed original. Missing files, manual deletions, save backups, friends and unrelated libraries are outside this protocol.

## Personal groups

Social uses the SDK’s `DevicePairing` with the shared `DeviceStore` even when
no game is installed. It can submit a valid remote code while local code
publication is pending. The host checks for explicit confirmation before
recording trust. Pairing alone creates no per-game recording grant.

The on-demand listener uses `buddy/devices/1` and also understands the original
Ravenswatch pairing request for earlier archive servers. It accepts only
pairing messages. The network supervisor yields the shared device identity
while this listener holds the pairing lock. The SDK waits for the worker lock
before opening the endpoint. When pairing ends the supervisor restarts the
game workers. Personal group clients then exchange their rosters, verify
mutual trust and establish their own game grants.

A managed plugin using the shared device registry can call `with_personal_devices()` when Buddy sets `BUDDY_PERSONAL_GROUP=1`. The plugin must use the same policy for its UI and its worker. Older hosts and nonparticipating plugins retain their original per-game policy.

Pair only your own devices in **Social → Devices**. Accept the code once on the other computer. A and B exchange their personal memberships over mutually approved connections. When A pairs with C, B and C can discover each other through A and sync directly once both have learned the new membership. There is no permanent coordinator. Confirmed personal devices can edit game settings. Removing a member clears grants across participating games. Revisions propagate through connected devices, and a removal wins a tie. Offline copies and downloaded files stay on disk.

Use **Social → Friends** for another player. Personal devices exchange confirmed friends and removals. Upgraded Buddy hosts also reconcile their **delivered chat history** over a separate private, authenticated device connection, independently of any running game. The bounded catalog and per-message index use content digests; only missing or changed records (including share cards and inventory metadata) are transferred. Reconnection repeats the comparison rather than trusting an ephemeral cursor. The same incoming message ID is stored once on each installation.

Read state is a monotonic set of exact incoming message IDs on the recipient's own paired installations. Old locally stored read state is migrated. The private exchange contains no read timestamps, and neither read markers nor read state are added to public friend messages, delivery acknowledgements, presence, notifications or discovery records. Friends see delivery only. The existing device trust registry and revocation tombstones authorize this entirely separate host-private exchange; it never creates a friend relationship. Both devices need an upgraded host. Older hosts retain their previous avatar, profile and public chat behavior.

A share card is metadata, not an automatic download. When a non-controlling signed-profile member selects **View**, it can request the exact authorized received recording from a paired device. The controlling device acquires it through its existing friend relationship only after this explicit request, verifies the content digest, and serves bounded private ranges. The receiver verifies the complete recording before making it available locally. Cancelling releases that transfer only; a disconnected requester expires automatically. No other friend or device inherits an outgoing grant. A previously verified local cache can open offline; acquiring new content still requires a reachable paired host with a cache or the controlling device and the original sharing computer. The old signed-profile architecture still requires its controlling device to be reachable to send a new text or share. Each installation keeps its own credentials. The originally friended profile advertises authenticated alternate routes, so leave it online until introductions reach the friend. A friend receives no private device registry, game settings or automatic recording grants.

### Controller chat

Open **Social** with R3 or F7. The drawer opens above the footer. Use the shoulders, left and right, or Page Up and Page Down to switch between Friends and Devices. Up and down select a contact. Each tab remembers its selection. Move up from the first row to reach settings. The profile name is display only.

Confirm opens a conversation or device details. The west button or F8 opens contact options. Remove and Forget require confirmation. This device opens networking settings and cannot remove itself. In a pairing code field, up and down change a character, right adds one and left deletes one.

Move up and down through the conversation. On a replay card, left and right move five seconds at a time. Confirm opens a compatible replay. From the last message, move down to the three short replies and left or right to choose. The west button or F8 replies to a specific message. The north button or F9 opens more quick phrases. Confirm a draft with **Send**, edit it or discard it. Back returns to the previous level. Shift-click a friend to open a separate window on desktop.
