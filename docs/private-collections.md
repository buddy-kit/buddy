# Private collections

Register one versioned `replica::Objects` per game replica with `with_objects`.
Use a personal device store and `with_personal_devices`. Both ends check
the confirmed pairing and the current trusted device set. Social contacts and
legacy one-way recording readers cannot use this route.

The callback receives None for a snapshot or a complete, validated remote
collection. Serialize writers, reconcile local changes by object and revision,
merge any remote state, validate game data, then commit state and local
projection together. Return the committed collection. Keep local-only flags
out of the payload. Fail without committing on invalid data or storage errors.
The callback can run concurrently. Keep it short.

Each edit replaces one observed revision. Concurrent edits retain both heads.
After a concurrent delete, the surviving edit is flagged until explicitly
saved as a new object or discarded. Keep retirement markers when compacting
local data. Removing the history while devices are offline can resurrect data.
Snapshots are bounded to 8 MiB including retirement markers. Pages carry the
same digest and are discarded on change. Incompatible peers continue using
their existing game features. The protocol is intended for small collections,
not replay archives.
