# Changelog

## [Unreleased]

### Added

- Host-owned Social footer with Friends and Devices tabs and plugin palette/font styling.
- Explicit reciprocal friend requests; both open viewers refresh without restart. Friend trust does not grant recording or device access.
- Personal groups for participating plugins. Pair once to share your device list, game settings access, friends and recent messages across your own computers. Each device retains its own keys.
- Controller chat in the main window with contextual replies, a message keyboard and replay seeking. Open Social with R3 or F7.
- Detached chat with text, compact game-specific metadata cards, interactive sampled timelines and lazy verified recording downloads with local cache.
- Fixed-layout social header, inline profile name, separate eight-character invitation input, and bounded scrollable friend roster.

- Chat replies to messages and game previews, compact role-aligned bubbles, local unread counts and five vector emoji.
- Opt-in plugin notifications through the shared Buddy host, native notifications while unfocused.
- Report v2: the server verifies signed profile authors rather than trusting device labels; legacy reports remain readable.

### Changed

- Proposed release: Buddy 0.4.0-rc2; changed SDK/network/report crates 0.2.0-rc1. Native plugin API 1 is retained through optional capability negotiation; the profile/chat wire requires updated peers for new social features.
- Game cards have explicitly bounded rows, an in-header View game action, six inventory slots where recorded and labeled chart plots.

### Fixed

- A device confirmed in one game now appears in other games’ device lists even when its shared entry is missing. Games that opt into personal groups sync automatically.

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

[Unreleased]: https://github.com/buddy-kit/buddy/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/buddy-kit/buddy/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/buddy-kit/buddy/compare/v0.1.2...v0.2.0
