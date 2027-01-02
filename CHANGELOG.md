# Changelog

## [Unreleased]

### Added

- **Desktop** — Social shows a rack for paired servers and a FreeBSD badge on FreeBSD servers and desktops.

### Changed

- **CLI** — Paired devices now see the server’s short hostname by default. Local aliases still take precedence.
- **CLI** — FreeBSD now packages the archive service and Ravenswatch viewer separately. Install both `buddy-server` and `buddy-server-ravenswatch` to continue browsing runs. Keep your existing private archive when upgrading.
- **Installer** — The server can bind to a private IPv4 address behind a TLS proxy and check its configured ZFS mount before starting. Loopback remains the default.

### Fixed

- **Desktop** — Add device works without an installed game or a responsive game worker. You can enter the other device’s code while Buddy generates your own. Game sync pauses while the pairing endpoint uses the device identity and resumes afterward.

## [0.4.2-rc3] - 2027-01-02

This preview adds private plugin library sync and a FreeBSD server for reviewing your own recordings. Existing stable installations stay on the stable channel.

### Added

- **Desktop** — Plugins can sync private collections across confirmed personal devices. Concurrent edits retain both copies. Friends do not gain library access. [#54](https://github.com/buddy-kit/buddy/pull/54)
- **CLI** — Pair a FreeBSD 15 server, import recordings and review Ravenswatch runs in the browser. The authenticated viewer listens on loopback. Keep the archive and device identity private. [#55](https://github.com/buddy-kit/buddy/pull/55)
- **Installer** — [FreeBSD instructions](https://buddy-kit.github.io/freebsd/) cover signed amd64 and arm64 preview repositories, service setup and upgrades. Back up the archive before changing versions.

[Full comparison](https://github.com/buddy-kit/buddy/compare/v0.4.2-rc2...v0.4.2-rc3)

## 0.4.2-rc2

- Add device-local Windows overlay lifecycle, renderer selection, shortcut capture and shared appearance settings. Opt-in adapters only; old and non-Windows plugins retain their existing behavior.
- Add verified self-update from GitHub Releases with explicit RC selection; stable installs remain the default.
- Keep the plugin Preview builds checkbox opt-in; advanced arbitrary hosted widget layout editing remains a follow-up.

## [0.4.1] - 2026-12-30

- Synchronize durable user avatars across trusted devices independently of active plugins; never erase a known avatar with an empty presence update.
- Shared game cards carry lightweight inventory timelines and open full recordings on demand.
- Report Server supports signed v2 and legacy v1 submissions, compiles the stable Dota 0.2.0 renderer and Ravenswatch 0.7.0 adapter, and displays its actual build version.
- Report viewer reuses the native Dota review dashboard, party outlines, and recorded recommendations; raw data stays behind a compact explicit action.

## [0.4.0] - 2026-12-30

Open Social with Options, Menu, + or F7. Chat with friends, exchange runs and builds, and switch between games without leaving Buddy. Existing Plugin API 1 packages remain compatible.

**Before updating** — Update both peers for the new Social features. On macOS with **Always available**, [check signing compatibility](https://github.com/buddy-kit/buddy/blob/v0.4.0/README.md#replacing-a-mac-app-bundle) before replacing the app. Ad hoc signatures differ between builds. If the check fails, keep the installed host and update plugins separately.

### Added

- Pair your own devices to share friends, recent messages and supported game settings. Each device keeps its own keys. Accepting a friend request grants no device or recording access.
- Confirmed friends can see your 32×32 Steam portrait when available, even with Steam name sync off. Local portrait overrides take priority. [#37](https://github.com/buddy-kit/buddy/pull/37)
- Open a conversation from its notification. Review the recipient before sharing, and track pending friend requests. [#38](https://github.com/buddy-kit/buddy/pull/38)
- Preview runs and builds across games, open supported replays in place and import a private build copy. Sharing a build alone keeps the recording private.
- Sync favorites in supported games. Optional history cleanup waits for paired devices and removes cached copies after the recording device confirms deletion.
- Keep Buddy in the Windows or Linux tray. Supported games can keep the HUD running while hidden.

### Changed

- Look for the Grimoire on the desktop, Steam and the website. Active games keep their own icon with a Buddy badge. [#33](https://github.com/buddy-kit/buddy/pull/33) [#36](https://github.com/buddy-kit/buddy/pull/36)
- Switch Social and Plugins with bumpers, tabs with triggers and list selections with the D-pad. Use R3 or F1 for contextual help. Mouse users get a compact drawer.
- Report v2 verifies signed profile authors. Older reports remain readable.
- **Rust integrations** — Explicit `buddy_net::social::Friend` initializers need `avatar_digest: None` or `..Default::default()`. Plugin API 1 is unchanged.

### Fixed

- Keep controller focus visible in chat, pairing and Networking. Restore controller input after closing Social on Mac.
- Refresh paired device status and platform icons during background sync. Serialize rapid presence changes.
- Keep chat drafts and replay positions when switching inputs. Use local high-resolution build artwork when available.

[Full comparison](https://github.com/buddy-kit/buddy/compare/v0.3.0...v0.4.0)

## [0.3.0] - 2026-12-28

Choose when Buddy syncs, manage versions from one game card and follow download progress. Games can now ship with Buddy in a single installer. Existing plugin API 1 packages remain compatible.

### Added

- Plugins can style the game and manager footers with compact body text.
- Game releases can offer combined installers alongside regular catalog ZIPs. A bundled host can install its included game offline and preserve subsequent version choices.

- Follow plugin downloads by byte count, then watch verification and installation progress.
- On Windows, Buddy uses the selected game’s icon for its window and taskbar entry. Pinned shortcuts keep their existing icons.
- Plugins can fetch missing artwork from confirmed personal devices into one shared cache. Existing valid files and locally installed assets are reused.
- Choose background, desktop-only or disabled networking per computer. Windows recommends desktop-only. Compatible plugins can keep syncing at sign-in without opening a window.
- Launch a supported game through its active Bridge and manage local sync from the command line.
- Shared device and connection action icons for plugin settings, with local platform and hardware detection.

### Changed

- Compare installed and available versions, update, repair or switch versions from a single game card. [#8](https://github.com/buddy-kit/buddy/pull/8)
- **Website** — Switch between Sun Wukong and The Snow Queen in the [Ravenswatch demo](https://buddy-kit.github.io/demo/index.html?game=ravenswatch). Both victories include the full timeline and HUD.

### Fixed

- **Website** — The Ravenswatch HUD and replay panel now show the same whole damage total.
- Keep rapid changes to shared settings in sync with the embedded plugin.
- Show which version resumes when the running game plugin differs from the selected version.
- Publish the legacy plugin catalog from main so SDK tags avoid blocked Pages deployments.

## [0.2.0] - 2026-12-27

Buddy now follows the active game’s branding and lets you manage games with a controller. Existing plugin API 1 packages remain compatible.

### Added

- Open the game menu by pressing both sticks. Navigate the picker with the D-pad or left stick and cycle focus with the shoulders. [#4](https://github.com/buddy-kit/buddy/pull/4)
- Plugins can supply picker colors, a heading font and a window or Dock icon. [#1](https://github.com/buddy-kit/buddy/pull/1) and [#4](https://github.com/buddy-kit/buddy/pull/4)
- Plugins can share a device identity while keeping sharing and editing permissions separate for each game. [#1](https://github.com/buddy-kit/buddy/pull/1)
- Linux integrations can reuse the Vulkan overlay layer and rendering bridge. [#1](https://github.com/buddy-kit/buddy/pull/1)

### Fixed

- Report views recover from transient connection failures. [#2](https://github.com/buddy-kit/buddy/pull/2)

[Unreleased]: https://github.com/buddy-kit/buddy/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/buddy-kit/buddy/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/buddy-kit/buddy/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/buddy-kit/buddy/compare/v0.1.2...v0.2.0
