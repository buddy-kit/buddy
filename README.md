# Buddy

A game companion platform for your devices and friends. Game-specific integrations own their data, analysis and UI; Buddy manages discovery, compatible releases and shared services.

## Repositories

All are sibling checkouts during development.

- `buddy-kit/buddy`: platform, common Rust libraries, versioned plugin API, plugin release workflows, website and catalog.
- `buddy-kit/mod-dota`: Dota 2 collector, live/history UI, replay analysis, assets and Vulkan layer.
- `buddy-kit/mod-ravenswatch`: original Ravenswatch implementation, recorder, analysis and viewer.

## Install Buddy

Download [Buddy for Windows, Linux or macOS](https://github.com/buddy-kit/buddy/releases/latest).
Choose the Windows setup executable, Linux x64 ZIP or Arch package, or the DMG for your Mac’s processor. Compare the downloaded file with the release’s `SHA256SUMS`.

Open **Your games**, select **Refresh**, then install and open a game. Buddy reopens your last game on startup. Use the bottom game menu to switch games or return to **Plugin Manager**. Press Options, Menu or + to open Social. Use the bumpers to switch between Social and Plugins, the triggers to change tabs and the D-pad to move. Select with the south button and go back with the east button. Click the right stick for help. Text fields still require text input. See [controller and theme support](docs/plugin-ui.md#optional-game-picker-theme).

## Networking

Choose once on first desktop launch. Change it in **Settings → General → Networking**
in supported games or **Plugin Manager → Settings**. This choice stays on this
computer. It does not erase pairings or cached recordings.

- **Always available** starts at user sign-in and keeps syncing after Buddy quits.
  SteamOS and Linux use a systemd user unit. macOS 13+ uses a signed app bundle
  and an SMAppService login agent. Install Buddy.app in Applications and enable
  Buddy in Login Items & Extensions if requested. Windows uses a per-user startup entry.
- **While Buddy is open** runs the supervisor inside the desktop app. Recommended
  on Windows and when background registration is unavailable.
- **Disabled** stops SDK-managed sync. Local recording and playback continue.
  Plugin updates and older plugins with their own networking are independent.

Run `buddy --status` to check the local owner. Use `buddy --network-mode standalone`,
`embedded` or `disabled` to change it explicitly. `buddy --shutdown` disables sync.
The service manager runs `buddy --network`. Before manually removing Buddy, turn
networking off to remove its login entry. See [plugin integration](docs/plugin-sync.md).

### Replacing a Mac app bundle

For an Always available installation, check the candidate before closing Buddy
or changing the login agent. Run this from the SDK checkout.

```sh
scripts/check_macos_update.sh /Applications/Buddy.app /path/to/new/Buddy.app
```

If the check fails, leave the host running. You can still update plugins separately.
[Ad hoc signatures](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements/)
identify one specific build. Even after unregistering the agent, macOS can reject
the next build at launch. For repeated host upgrades, sign both builds with a
consistent identity using `BUDDY_SIGN_IDENTITY`. This check tests signing continuity
only. Verify the source of the update independently.

After a successful check, close the viewer. For builds that support the update commands, run
`/Applications/Buddy.app/Contents/MacOS/buddy --prepare-update` before replacing
the app. Wait for success, replace the bundle, then run
`/Applications/Buddy.app/Contents/MacOS/buddy --finish-update` from the installed
copy. If replacement fails, run the finish command on the restored copy.
These steps detach and re-register the login agent for Always available without
changing your preference. They leave embedded and disabled networking alone.
A Finder drag cannot run the preparation step automatically. For older builds,
turn off Always available before replacement and restore it from the new app.

## How Buddy loads games

The new **Buddy** executable builds independently, with no Dota or Ravenswatch library linked into it. It installs versioned packages in per-user storage after validating the exact platform/API, archive paths and SHA-256 from the trusted catalog. A local `--buddy-plugin-info` probe verifies identity/version/API before activation. A failed install does not replace the active version; prior versions remain available for rollback. A running plugin can continue using its old directory until it closes. **Open** displays the game inside Buddy while the integration runs in its own process. Plugins can supply an icon and [picker and footer theme](docs/plugin-ui.md). Plugin API 1 remains compatible. Games manage their own data and permissions. See [device sync](docs/plugin-sync.md) and [the Linux Vulkan layer](rust/vulkan-layer/README.md).

`legacy-host/` preserves the previously working combined host as a separately buildable compatibility entry point against the two sibling source repositories, with existing game-specific screens and shared services. It is not used in the independent platform release. The report receiver/viewer under `rust/reports-server` and `rust/reports-web` retain the existing per-game renderers against sibling sources; their independent runtime adapters are a subsequent migration. Original repositories and existing user data are unchanged.

## Build and test

```sh
cargo test --locked -p buddy -p buddy-plugin-api
cargo build --locked --release -p buddy
cargo check --manifest-path legacy-host/Cargo.toml --locked
cargo check --manifest-path rust/reports-server/Cargo.toml --locked
cargo check --manifest-path rust/reports-web/Cargo.toml --target wasm32-unknown-unknown --locked
```

In **Your games**, select **Refresh**. The official catalog defaults to `https://buddy-kit.github.io/index.json`; optionally configure a different trusted HTTPS catalog. Release previews are off by default; games with only RC versions remain visible with an explicit preview opt-in before installing. Existing v0.1.0 installs can continue using the legacy `/buddy/index.json` compatibility endpoint; newer Buddy migrates saved official aliases to the root automatically. Same-version local previews or missing files are marked Repair and replaced only after the official archive is verified, preserving old files. Local development packages and manifests may be tested in a temporary directory; the manager never needs root to install a plugin.

## Releases

Buddy uses Semantic Versioning. [0.4.0](CHANGELOG.md) is a minor release of the platform. Plugin releases, the plugin API and the reusable CI workflow have independent versions. See [release instructions](docs/Plugin-Releases.md#publishing-buddy) and [adding a game](docs/plugin-development.md).

The Report Server workflow publishes `ghcr.io/buddy-kit/report-server` (native receiver plus WASM viewer) using the built-in GitHub token. Enable GitHub Pages (Actions source) in Buddy; the Pages job publishes the small product site and release-driven `index.json` from allowed organizations' repos (the default allowlist is `mod-dota` and `mod-ravenswatch`). The desktop always downloads from GitHub Releases. An optional parallel OpenArtifact backup job attempts to preserve tagged artifacts, but never changes the primary client URL and never blocks release publication. The separately scoped OIDC permissions must be configured using the new organization/repository IDs.

## Next compatibility milestones

1. Finish native overlay surface commands and input/viewport lifecycle across process boundary; use shared `overlay-wire` where applicable.
2. Move remaining General/network/report/AI access ownership from the legacy combined host to an explicit host-to-plugin RPC, preserving existing authentication and per-game UI; retain legacy until both games pass real interactive tests.
3. Version report adapters/load game viewers independently; verify Dota and Ravenswatch server/browser behavior, including the same report at fixed viewport during timeline changes.
4. Exercise fresh Windows/Linux/macOS installation, upgrade and rollback using actual CI-generated signed or checksum-verified public artifacts. Only after these checks make the new platform the default supported release.



## Recording sync for plugin developers

Native plugins can opt into a per-user private device registry with
`Replica::new(legacy_dir, library).with_devices(DeviceStore::current()?)?`.
The store lives under the host’s local data directory in `platform-v1/devices`.
Use `DeviceStore::at` for isolated tests and portable installs. Keep private
keys local. Existing plugins keep their own identity until they opt in.

- Give each game a distinct, stable library protocol. On first use the SDK
  imports an existing identity and its recording grants once. A conflicting
  device key stops migration. Never combine grants from unrelated identities.
- Pair via `open_pairing`, `prepare_pair_request`, `request_pair` and explicit
  `answer_pair`. Keep the replica worker running on both ends. Validate the
  requesting ID on screen. Codes expire in five minutes. Friend profiles and
  private device trust are independent.
- With matching Buddy hosts, plugins can opt into [personal groups](docs/plugin-sync.md#personal-groups). Each paired computer can introduce your other devices and change settings on a selected gaming machine. Use **Social → Friends** for people outside that circle. Open Social with **Options**, **Menu**, **+** or **F7**.
- For legacy per-game access, read `trusted_devices` to offer a previously approved device in another game.
  The registry also recognizes confirmed pairs in participating games when
  their shared entry is missing. Pending pairs and directional grants stay
  local to the game. Discovery leaves the registry unchanged.
  Call `enable_trusted` only after local consent on each end. This skips code
  exchange. Sharing, following, catalog verification and remote editing grants
  remain specific to that game's protocol. Never use a display name as an ID.
- `set(id, Access::Forget)` removes one game's grants. `forget_device` revokes
  all participating games on this machine. Both retain cached history.
- Run `serve` on a dedicated runtime while the viewer or recorder is open.
  A shared lock permits one active replica worker for this identity. A waiting
  worker takes over after the owner exits. Concurrent games are not multiplexed.
  Use `sync` for an explicit pull when no worker is active.

For the host installation test set `BUDDY_TEST_RAVEN_EXE` to an absolute native
binary path and `BUDDY_TEST_RAVEN_EXE_VERSION` to the expected plugin version.
Run `cargo test --locked -p buddy --bins`. The test packages the binary, verifies
the handshake, installs into temporary storage and checks discovery.

### Desktop plugin artwork

Packages can include a square `buddy-icon.png` next to `buddy-window.json` (up to 1024 × 1024 and 2 MiB). The host uses the active plugin's name for **Buddy · Game** and retains its icon in settings and game management. Missing or invalid icons restore the platform default. macOS updates the running Dock tile only. Other desktops may use launcher artwork instead of the native window icon. Participating plugins can sync without a visible window.

Linux plugin runtime: Dota needs GTK 3 (`gtk3` on Arch; the distro GTK3 package on other Linux distributions). The v0.1.2-rc2 Linux release was linked on Ubuntu to `libxdo.so.3`, while current Arch xdotool supplies `libxdo.so.4`. Do not symlink incompatible SONAMEs. Use a newer Dota release built without the unused tray libxdo feature; the existing RC2 archive remains unchanged. The manager now reports the executable loader's diagnostic if a runtime dependency is missing.

### Game management

Buddy resumes the last installed game in the same window. The compact bottom game selector switches integrations, or opens the Plugin Manager with installed and available cards. Auto-start observes declared executable names (legacy API 1 Dota and Ravenswatch have built-in name fallbacks) while Buddy is running; it never launches the game. Use `buddy --manager` to open the manager first. For isolated development/testing set `BUDDY_DATA_DIR` to an absolute test directory and configure each plugin’s separate profile using its own documented environment variables. The catalog is refreshed on startup and cached by source for offline browsing. Enabling preview releases is required to install an RC; compatible stable releases remain preferred by default.
