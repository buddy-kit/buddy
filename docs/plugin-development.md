# Add a game to Buddy

Bring a permitted data source (for example a public game-state feed, replay parser or an authorized mod), decide which information helps the player, and implement the game-specific UI. AI coding agents can use this contract and the two real integrations as examples; they still need to validate the game's data format, platform limitations and tests.

## Minimal integration

1. Put the game in its own repository in `buddy-kit`. Keep a sibling checkout named `Buddy`; use a pinned platform release for builds.
2. Define `plugin.json` with `id`, `name`, `version`, `api: 1`, `description`, `author`, `homepage` and `entrypoints` mapping the four supported target triples to relative executable paths. The plugin version follows its own Cargo package version.
3. Provide a stand-alone executable. `--buddy-plugin-info` must print one JSON object `{ "id": "example", "version": "0.1.0", "api": 1 }` and exit with no side effects. Regular invocation retains the native interface and game overlay. Optionally implement `--buddy-plugin-ui` using `buddy-plugin-api::serve` (experimental in this migration). Own your game-specific analytics, theme, game history, overlay and storage. Use shared library crates for protocol/storage/widgets/AI as appropriate.
4. Provide `scripts/build-plugin.py --target <rust-target> --stage <directory>`. It must compile against the pinned SDK and stage executable, native resources and required notices; it may do additional checks and packaging. Copy the thin caller from `mod-dota` or `mod-ravenswatch`. Other jobs are free to run before or after it.
5. Run native CI, verify the plugin report/UI and actual supported overlay backend, then publish an immutable matching `v<VERSION>` tag. The common workflow builds and validates artifacts; once approved, add the repository/id to Buddy's `catalog-plugins.json` to make the package visible. The client only attempts compatible packages.

## Design the player experience

Start with the [desktop UI contract](plugin-ui.md) and its [playtest checklist](plugin-ui.md#playtest-checklist). Use the same game vocabulary in the desktop viewer, overlay and shared cards. A player should be able to open a run, inspect an event, share it and return to the same selection with either a controller or a mouse.

- Give the game its own palette, type and licensed artwork. Ship a clean `buddy-icon.png`. Buddy adds the Grimoire badge to the active window. Leave room for the host footer and use the [theme settings](plugin-ui.md#optional-game-picker-theme) instead of changing window scale.
- Handle only input owned by the focused game view. When Social or the manager opens, pause game navigation. Restore focus, scroll position and unsent edits when control returns.
- Keep a working path through empty history, offline play and missing artwork. Explain what data is unavailable and how to continue. Confirm destructive actions and name the affected device or library.
- For sharing, provide a self-contained preview with meaningful labels. The recipient may have no viewer installed. Show the difference between sending a recording and sending a plan, and let Buddy handle recipient confirmation.

Include tested platforms, input families, smallest viewport and any untested paths in the plugin PR. Capture the normal and compact layouts using synthetic data.

## API scope

The package discovery and install contract (API 1) and experimental local paint protocol are already executable. A Rust native trait object is not a plugin ABI. Process isolation allows independently compiled game UI and analytics to evolve safely. Native window lifecycle, overlay routing, host-owned connection and AI RPC, and independent report viewer adapters will be formalized before the new hosted client is treated as production-ready. Plugin authors should avoid assuming those methods are remotely available until specified. Existing linked reference implementations remain in the compatibility build.

## Dota background lifecycle (Linux and Windows)

The opt-in Dota implementation stages `buddy-background-v1` containing `dota-vulkan` on Linux or `dota-vulkan-windows-v1` on Windows. A supporting platform-matched Buddy host sets `BUDDY_DOTA_BACKGROUND_V1=1` for that child only (never for a share viewer). The child services its existing Vulkan bridge with no desktop frames, keeps one owner and never opens a secondary native overlay or tray. Older hosts and offline previews remain UI-only; regular standalone Dota invocation keeps the native integration. A host keeps the running Dota child while switching games and reuses it when reopened. A shared-report startup argument may replace it after an orderly stop; selecting a different Dota version requires restarting Buddy. Closing the main Windows/Linux Buddy window preserves children (hiding in a reachable tray, minimizing otherwise); explicit Exit stops children. This is a Dota-specific transitional capability, not a general plugin ABI.

## Official publishing

See [Plugin Releases](Plugin-Releases.md) for the ZIP layout, native platform matrix, exact release/SDK tag rules, catalog generation, optional immediate Pages refresh and backup. The GitHub catalog is generated from verified immutable releases; user-defined external catalogs are not part of the current official trust model.

### Sharing a build

Plugins with replay sharing enabled can offer a separate UTF-8 `.buddybuild` via the same staging directory and `share::offer`. Use `buddy_plugin_api::build::FORMAT` (`buddybuild-v1`) for the draft, the same title as the build name, and up to seven preview cells (1 KiB per PNG and 5 KiB total). Keep the existing replay capability in `buddy-share.json`.

```json
{"format":"buddy.build","version":1,"plugin":"example","build_version":1,"name":"Starter","build":{"talents":["Sprint"]}}
```

Validate with `Build::parse` before offering. The host checks the envelope, plugin ID, file size (64 KiB), nesting and duplicate keys. Only include public goals and catalog identifiers. Never embed a save, player identity or full recording. Recipients can inspect the plan even without a viewer. Import archives one copy per content hash in `builds/<plugin>/` under the platform data directory. The plugin owns game validation and activation. Import never switches the active plan.

The optional local `build-art/<plugin>.json` index maps each goal ID (or `hero/id`) to `[display name, hex PNG]`. Keep this index under 4 MiB and each thumbnail under 1 KiB at up to 32×32. Buddy falls back to card thumbnails and then initials. Do not put artwork in the portable file. Local friend portraits use `portraits/<friend-id>.png` and stay on this device.

### Optional card views and replay plans

Use `share::CardView` to describe a card without requiring a game-specific renderer. Existing `share::offer` calls continue to work. A replay can use `lead` to identify a portrait cell by label and `slots` to reserve one to six inventory positions. Order cells by position or end each tooltip with ` | Slot N` (one-based). Missing artwork falls back to labels.

For a plan, list ordered pairs of payload keys and section titles in `groups`. A group contains IDs or objects with `id` and an optional `count`. Use `scope` to name the scalar field that prefixes locally cached art keys. Provide count stats keyed by group for accurate overflow indicators before the file arrives.

```rust
share::CardView {
    groups: &[("skills", "Skills"), ("gear", "Equipment")],
    scope: Some("class"),
    source_blake3: None,
    ..Default::default()
}.offer(draft)?;
```

Hints use the existing eight-stat budget. Each group, scope, lead label, slot count and optional source uses one entry. Keys starting with `@` are reserved. Older readers may display these entries as text.

- To offer a standalone plan, omit the source. To link a previously shared run, supply the lowercase BLAKE3 digest of the exact sanitized replay file as `source_blake3`. Buddy keeps that digest local and looks up a matching outgoing replay for the chosen recipient and plugin. Only its message ID travels with the plan. Viewing the original requires a matching incoming card, a compatible viewer and an explicit action.
- To expose a build inside an embedded replay, derive it after validating the received recording and call `share::replay_plan(&plan)` once. The host provides a session-specific output path, reads a bounded portable plan and removes the temporary directory when the viewer closes. Include the same group hints on the replay draft. An unavailable plan should leave replay playback usable.
- In the viewer, F8 or the controller's west face button opens the derived plan. In a linked build, F9 or the north button opens the original replay. Back closes the plan without importing it.
