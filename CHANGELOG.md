# Changelog

## [Unreleased]

### Added

- Recognize Buddy by its Grimoire icon on the desktop and website. Active games keep their own icons.

- Open a plugin-provided build while watching a shared replay. Return to the replay or import a private copy.
- Jump from a build to a matching replay already shared in the conversation. Sharing a build alone keeps the recording private.
- Let plugins choose card sections, artwork namespaces, lead cells and inventory layout.

- Choose a friend from the sharing preview with the D-pad or mouse. Confirm the named recipient to queue the attachment and open the conversation.
- Open supported chat replays inside Buddy with a fitted view and return to the conversation with Back or Escape.
- Open shared builds from one Social card. Icons sit together in a compact row, with an ellipsis only when more goals are hidden. Scroll the grouped plan and import a private copy without changing the active build.
- Show a local portrait for a friend when one is available.
- Desktop themes can select compact or regular Social sizing. Mouse and keyboard navigation preserves footer height and shows the plugin version first, followed by Buddy and API versions.

- Windows and Linux can keep Buddy in the tray. Linux falls back to minimizing if the tray is unavailable. Opted-in embedded games can keep their HUD running when hidden. Windows installers and window icons now use the Buddy artwork.

- Plugins can sync run favorites across paired devices. Optional retention waits for every paired device and removes matching cached copies only after cleanup on the recording device.

- Switch between Social and Plugins with the bumpers. Triggers switch tabs and the D-pad stays in the list. Open Social settings with the west button and view contextual help with R3 or F1.
- Device status dots appear to the left of the hardware icons. Keyboard and mouse drawers use a single border.

- Mac updaters can check signing continuity before closing Buddy, then detach and resume the login agent around an app replacement while keeping the selected networking mode.
- Host-owned Social footer with Friends and Devices tabs and plugin palette/font styling.
- Explicit reciprocal friend requests; both open viewers refresh without restart. Friend trust does not grant recording or device access.
- Personal groups for participating plugins. Pair once to share your device list, game settings access, friends and recent messages across your own computers. Each device retains its own keys.
- Controller chat in the main window with contextual replies, a message keyboard and replay seeking. Open Social with Options, Menu, + or F7.
- Detached chat with text, compact game-specific metadata cards, interactive sampled timelines and lazy verified recording downloads with local cache.
- Social side drawer with larger tabs, per-tab selection, eight-character invitations and three short chat replies. Device removal requires confirmation.

- Chat replies to messages and game previews, compact role-aligned bubbles, local unread counts and five vector emoji.
- Opt-in plugin notifications through the shared Buddy host, native notifications while unfocused.
- Report v2: the server verifies signed profile authors rather than trusting device labels; legacy reports remain readable.

### Changed

- Center the profile name and presence beside a smaller settings gear in the desktop Social header. Controller sizing stays the same.

- Reduce Social drawer width, roster spacing and expanded footer height for mouse and keyboard while keeping handheld and controller targets unchanged.

- Social uses a compact desktop roster and larger handheld targets, matching blue unread badges and device details for the current computer. Invisible has its own local color.
- Hosted games can supply local keyboard and controller artwork for Social prompts. Mouse input hides the shortcut strip.

- Social now expands the footer, matches the active game’s drawer theme and opens profile settings from the gear. Device cards show available platform and presence information, with local nicknames and confirmed removal for remote devices.
- Controller chat offers three contextual replies and keeps the selected message in view. Keyboard and mouse users get a full-width message field in the same space. Drafts survive input changes.
- The footer pairs a Social icon with a body-font game switcher and shows Buddy, active plugin and API versions.
- Friend conversations show messages and replay or build previews across games, even without the matching plugin. Only opening a full share requires a compatible viewer.

- Private build Buddy 0.4.0-rc11, changed SDK/network/report crates 0.2.0-rc1. Native plugin API 1 is retained through optional capability negotiation; the profile/chat wire requires updated peers for new social features.
- Game cards have explicitly bounded rows, an in-header View game action, six inventory slots where recorded and labeled chart plots.

### Fixed

- Match Back and Settings in the desktop Social header while keeping the full controller buttons.

- Prefer high-resolution local artwork for shared builds in chat and the expanded plan.

- Show equipment names in two rows on Dota 2 replay cards missing item artwork. Omit duplicate hero labels when portraits are unavailable.

- Center each line of wrapped Social quick replies within its button.

- Center desktop chat controls and keep the message field and its border visible as drafts grow.

- Show a single highlight in Friends and Devices. Mouse hover takes over from navigation, and the outlined selection returns with controller input.

- Keep controller navigation responsive on idle Networking screens. Show the selected mode with a filled row and use an outline for focus, without a font-dependent checkmark.

- Add friend and Add device now underline the character that Up and Down change. Tab and the triggers switch between the code field and Copy or Retry without losing a partial code.

- Private device sync now refreshes the sender’s status and platform icon even with the viewer closed. Rapid presence changes wait for the previous Social worker to exit.
- Social retains its height across page changes and keeps pairing codes visible. Controller focus skips disabled rows and Back discards a pending chat draft at confirmation.

- Hosted macOS plugins now receive controller events while focused and resume polling after returning from Social.
- The plugin manager fits the handheld display and follows keyboard and controller focus. Networking uses consistent action sizes.

- Shared items with identical recording references keep independent preview positions. Controller input no longer requests downloads for your own messages.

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
