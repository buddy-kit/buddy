# Buddy platform updates

The Plugin page has a separate **Check updates / Install updates** split button
for Buddy itself. Existing plugin catalog updates are unchanged. The auto-check
runs at startup and every three hours in eligible official installs, and never
downloads or installs. Stable is always the default, including on an installed
RC. The chevron lists verified newer RC releases; select an exact one, then
explicitly press Install. The choice is not persisted. Drafts, downgrades, nightly
versions, wrong assets, missing release digests and conflicting metadata are rejected.

## Official release artifacts

The tagged GitHub workflow marks its builds as official. Local/source, package
manager, and system-owned builds cannot self-update. The updater trusts only the
buddy-kit/buddy official GitHub HTTPS release metadata and requires its SHA-256
asset digest. Download size and digest are checked before extraction; the helper
checks the exact release and staged digest again. Archive paths, duplicate files,
symlinks, expanded size, and version probe are checked. Mac app signatures are
verified with codesign; ad-hoc signing supplies integrity, not publisher identity.

| Installation | Exact updater package | Behavior |
|---|---|---|
| Registered user Windows Inno | buddy-update-setup-VERSION-x86_64-pc-windows-msvc.zip | Verified setup plus exact executable probe, quiet per-user upgrade without elevation |
| Portable Windows | buddy-update-VERSION-x86_64-pc-windows-msvc.zip | Native ReplaceFileW transaction with prior file backup |
| SteamOS/Linux portable x64 | buddy-update-VERSION-x86_64-unknown-linux-gnu.zip | User-owned executable with backup and atomic rename |
| Mac ARM64/Intel | buddy-update-VERSION-TARGET.zip | Complete codesigned Buddy.app atomic bundle exchange |

For Steam Deck, extract the official portable ZIP into a writable directory under
home, e.g. ~/.local/bin. Mac needs a writable installed Buddy.app; read-only and
translocated mounts are excluded. System and package-manager installations should
use their own regular installer or package manager.

## Install lifecycle

Only pressing Install starts a bounded background download. Cancel leaves the
existing installation intact. After preflight the UI closes its own windows and
workers. The old executable creates a private same-filesystem stage/helper; the
helper derives the fixed destination from its own location, rechecks the original
release and archive, and replaces the platform after UI exit. Windows waits for
the originating process handle. Original arguments and inherited profile directory
configuration are preserved. A transient lock pauses only Buddy's standalone
network worker; Mac uses its existing agent prepare/finish hooks. Network choices,
plugins, archives, and private profile contents are not rewritten. If replacement
or relaunch fails, the helper attempts to restore the prior host and displays the
failure; the stage retains the previous executable/bundle for manual recovery.
The Windows installer case also relies on Inno Setup's transaction.

## Verification

Local tests cover stable versus explicit RC, the actual split-button menu, exact
asset/target selection, digest/size/cancellation, archive traversal, duplicate
paths, replacement/rollback primitives and real isolated portable executable
replacement/relaunch using an authored fixture. The PR CI matrix builds and
packages Windows x64, Linux x64, both Mac architectures, and includes native Mac
bundle exchange and ephemeral Windows Setup registration/quiet upgrade. These
tests never upgrade the user's live installation.
