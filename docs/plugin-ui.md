# Plugin desktop UI contract

Buddy owns the desktop window, display fit and bottom game menu. Hosted plugins own their content, settings and in-game overlay choices. Avoid resizing the root viewport or changing its scale from an embedded plugin. Standalone windows may use their own sizing policy.

Use the optional `buddy_widgets::shell` defaults or supply a custom layout. Keep labels readable at minimum size, retain visible controller focus and ship license notices for bundled artwork and fonts. Suspend controller actions while the host menu owns focus.

Test switching, settings and focus at 640×480, 720×412 and 1400×950. Include a plugin without artwork or a theme. Run `cargo test --locked -p buddy --bins` from the SDK root.

## Playtest checklist

Run these checks in the hosted game. Use a disposable profile for pairing, import and deletion tests. Repeat the relevant checks in the standalone viewer and overlay when provided.

| Check | Expected behavior |
| --- | --- |
| Keyboard and mouse | Click through the primary flow, then navigate it with keys. Show one active highlight. Hover clears stale controller focus. Escape returns one level. |
| PlayStation, Xbox and Switch | Try each supported layout with the stick and D-pad. A tap advances one enabled target. Held input repeats predictably. Prompts match the action and current device. Test the [fallback prompts](#optional-social-prompts) with missing artwork. |
| Switch input mid-task | Start a draft, switch inputs, open Social and return. Keep drafts and selection. Opening or dismissing a host panel must never trigger the game action underneath. |
| Small screens and long lists | Test the sizes above and 1280×800 on a handheld. Try long translated labels, empty and full lists, and high display scaling. Keep the focused row visible, wrap text without clipping, and keep Back and primary actions reachable. |
| Settings and pairing | Distinguish focus from the saved value. Show pending edits and restart requirements. Check loading, retry and cancellation without moving unrelated controls. |
| Replays and builds | Try an older recording, missing art, another game's card and a missing viewer. Check that Back restores the conversation. Cancel leaves the active build unchanged. |
| Offline and destructive actions | Disconnect a paired device. Distinguish last-known data from live status and pending sync. Before deletion, show which copies are affected. Verify cancellation preserves them. |

Plugins can implement their own navigation inside game pages. Keep the [host shortcuts](#host-social-drawer) available while Buddy owns focus. Provide a visible alternative for actions otherwise discoverable only by hover or a shortcut.

## Match review policy (desktop and reports)

Buddy and Report Server own the outer shell, game selection, common transport and storage. Each game registers its own review renderer (desktop plugin and `rust/reports-web/src/plugins.rs` viewer); the plugin owns layout, interaction, visual style, and scroll policy. Reuse shared widgets for familiar controls where useful, but a game may choose its own layout, colors, or scrolling.

Dota's `rust/dota-review` is the reference implementation: both desktop history and WASM reports use its shared renderer. Dota detailed analytics use a bounded, non-scrolling viewport; long event lists scroll only inside their own widgets. `offline_stats::bounded_page` and the compact-mode layout tests apply only to Dota. They must not be imposed by the Buddy or Report Server host on Ravenswatch or future plugins. Shared report fields are optional/versioned so older GSI-only archives remain readable.

## Dota overview telemetry

The live and history views share their player/scoreboard layout and floating AI assistant; history charts and event icons seek the matching stored clock. Charts use bounded sampled observations and signed Radiant-minus-Dire lead. If complete ten-player net worth is unavailable, the dashboard shows observed XPM instead of an empty team-gold chart. GPM/XPM omit the first 30 game seconds because the near-zero clock produces extreme startup rates; stored packets are unchanged. The hover ruler previews a clock and only a click seeks. A missing measurement is not a zero. The known per-player KDA is preferred; kill-log-only counts are lower bounds and assists remain unknown. Both the pick strip and scoreboard use the same icon-based stat tooltip. Use the shared aspect-preserving icon painter for rectangular artwork.

Movement, dwell heat and durable item first appearances derive incrementally from stored GSI packets. Gaps, deaths and unknown locations do not become fabricated routes, purchases or elapsed times; the death tooltip identifies the last observed alive snapshot, cooldown observations and uncertainty bounds. Item timing means first observed possession, not necessarily a purchase. Heat is relative dwell through completed time buckets; zone totals cover the recording, and the ranked lane legend divides only by time with a known position (including other locations).

The terrain reference in `review_map.rs` is selected by confirmed recorded build/revision, not by the date of the current installed game. The 7.42 reference image is fetched asynchronously from a pinned, SHA-256-verified public source and cached on the user's machine, not included in the installers. Its coordinate calibration and provenance are documented next to the provider. Unknown/future builds get the schematic fallback, never silently today's terrain. A new terrain family requires a separate pinned image/hash/calibration and verified build mapping.

Local-bot GSI may receive a positive match ID only at POST_GAME. Continue the same local match only when identity, clock, frozen score and continuity evidence agree. The history list hides verified post-game-only duplicate tails without deleting stored rows.


### Shared AI provider contract

General owns the provider and model settings (OpenAI-compatible HTTP, Claude CLI,
Codex CLI). A plugin can depend directly on the game-independent
`rust/ai-provider` crate, or access `dk2b::plugin::ai` from Buddy's host API.
Hosted games receive a cloneable `ai::AiAccess` via `Game::sync_ai`; they can call
`access.structured_turn(isolated_workspace, messages, compact).await`. The handle
tracks General settings changes, serializes host requests and does not expose
credentials. The out-of-process Dota recorder uses the same underlying
`ai::structured_turn(config, isolated_workspace, messages, compact).await` with
its existing queue and synchronized General configuration. The caller
supplies only its own context and must validate the JSON before displaying or
acting on it. No game-specific tools are provided by the structured API. Each
plugin owns its game knowledge, recommendation policy, dialogue and cached
results; Dota's chat queue still serializes its own requests. The shared provider
crate contains no Dota types and no match database dependency.

### General and private devices

General is a host-owned, viewport-fitted three-card layout without vertical
scrollbars. Only the active game's settings tab is shown. Shared history browser
controls belong to the game that implements that library. Developer mode and report receiver preferences are migrated from the existing Dota config only when their common values are absent. Local recording and the storage limit are independent, persisted Dota plugin preferences. Switching developer mode never changes retention, resumes recording, or requests deletion. Do not select or start another game to display General.

Personal-device names default to the OS hostname and can be overridden locally.
Only authenticated, paired device peers exchange these labels via an optional
RPC; the endpoint IDs, trust set, cache paths and history protocol are unchanged.
Names are cached for offline display, and hosted games receive them through
`Game::sync_device_names`. Friend-profile codes and device-pairing codes are
different scopes; neither publishes automatically, and the shared read-only
invite control offers an explicit copy action.

### Shared report access

Report server is a General preference. The host offers a cloneable
`dk2b::plugin::reports::ReportAccess` via `Game::sync_report_access`. A capable
plugin can snapshot its configured target and call
`ReportTarget::upload_with_progress` with its authenticated Iroh endpoint and
compatible encoded report. Dota uses the exact same target API, retaining its
existing outbox, export and receipt validation. Explicit report submissions require a configured destination, not developer mode; automatic developer-note submissions remain gated by developer mode.
The server and web register each game independently. A completed Ravenswatch run
uses its original compressed recording and the same game-specific analysis and
egui saved-run view as the desktop plugin. Uploading does not depend on a Dota
snapshot or database, and no live Raven report is supported. Server and desktop
builds use the same pinned integration-fork revision; commit and publish that
revision before advancing `buddy/ravenswatch-revision.txt` for a release.
A future plugin must negotiate a supported report schema before sending its own payload.

## On-screen keyboard

For a floating, controller-first keyboard, use `buddy_plugin_api::keyboard`
(or `buddy_widgets::keyboard`) with your existing normalized input modality.
The host uses this same adapter for Social chat, profile and device names, network
name settings and catalog URLs. The numeric pairing keypad remains separate.
No device-polling or new host protocol is required. Plugin-owned text fields opt
in at build time; older packages and the plugin runtime ABI are unchanged.

Call `capture_raw(ctx, raw, Input { mode, hints })` once from the existing input
router before egui processes the frame. Use a stable `Id` on each text field:
call `before_field(ctx, id, &mut value, explicit_entry)`, render the usual
`TextEdit` with that ID, then call `after_field(ui, &response, &value, config,
gate)`. `explicit_entry` means a controller-confirmed editing action, not focus
alone. The overlay anchors to the field and clamps within the viewport without
changing the form layout. Mouse and physical keyboard input keep native editing;
touch and controller can open the overlay. The normalized input adapter handles
keyboard navigation, cancellation and draft restoration; do not duplicate it.

Choose `Config::name(limit)` for staged nonblank edits whose Back cancels the
new value, or `Config::text(limit)` for drafts whose Back retains edits.
`with_submit("Review")` customizes the final action; Done commits only to the
field, not a save or send. Keep those actions explicit. Physical typing resumes
native editing without losing the draft. The field receives focus when closed.
Keep Tab and device/navigation shortcuts in the existing platform controls.

For integrations that already manage their own inline editing layout, the
lower-level `Keyboard::show` API remains supported. Start each visit with a fresh
`Keyboard::default()` and keep its state across frames. Pass `Some(Pad { .. })`
for normalized controller input including idle frames, `None` for mouse, touch
or physical typing. The caller manages Back, validation and field focus in this
lower-level API. The grid supports caret arrows, Shift punctuation, Space, Erase,
Clear and the middle dot. Both APIs share the same renderer and editing core.

## Settings design system

Use `buddy_widgets::settings` for hosted settings: `card`/`card_frame`, `heading`, `property`, `icon_action` and `notice`. Cards have a common neutral warm surface, restrained accent, and consistent spacing. Form labels have a shared reserved column and controls use 24-point rows; trailing icon actions have fixed targets, accessible labels and tooltips. Keep inputs in the same position in loading, disabled and enabled states. Put routine explanations on the relevant control's tooltip; use `notice` for actionable status, warnings and errors. Avoid nested decorative frames, duplicate headings, and empty helper rows. The host owns the General layout, private device pairing and friend invitations; plugins own their game-specific inputs and may still design their unique game views.

### Optional game picker theme

Buddy reads `buddy-theme.css` beside the active manifest when a game opens.
The native picker supports one `:root` rule with these seven opaque RGB colors.
Supply all seven using six hexadecimal digits. Selectors, imports, layout
rules and external resources are unsupported. Omit the file to use the host
theme. Missing or invalid colors revert the whole palette to host defaults.

```css
:root {
  --buddy-background: #131319;
  --buddy-panel: #262225;
  --buddy-border: #594637;
  --buddy-text: #FFE9C7;
  --buddy-muted: #C0AE9D;
  --buddy-accent: #F7BB61;
  --buddy-hover: #513827;
}
```

The same rule can opt into compact game and manager footers. Add these declarations inside the existing braces.

```css
--buddy-footer-background: #1D1D23;
--buddy-footer-font-size: 13px;
```

The background enables styling. The size defaults to 13px and accepts 11–16px.
The footer uses the proportional body font, palette colors and a compact game
button. The game popup uses the body font. Without a valid footer block
Buddy preserves the previous appearance, including the manager progress bar.

Include an optional licensed `buddy-heading.ttf` for headings and buttons.
Limits are 8 KiB for CSS and 1 MiB for the font. Use regular files.
Controls, installation decisions and input routing remain in Buddy.

Open Social with Options, Menu or +. Press either bumper to switch between
Social and Plugins without losing your place in the drawer. Select Plugin Manager
to manage installations. Use the triggers or Page Up and Page Down to toggle
manager settings. Use the D-pad or left stick to move, the south button to
select and east to go back. R3 or F1 shows controls for the current host page.
Plugins own their own help when the footer is closed. The right stick scrolls. Custom catalog URLs
require text input. Linux uses SDL2 when available, Windows uses XInput
and macOS uses Game Controller.

### Host social drawer

Buddy owns Social in the footer of both the manager and hosted games. Press
Options, Menu, + or F7 to toggle it. Use the triggers or Page Up and Page Down to switch
between Friends and Devices. Only controllers show trigger hints beside the tabs.
On either list, Square (Xbox X, Switch Y or F8) opens Social settings.
In chat, use the triggers or click Details to manage the friendship.
The drawer remembers the selected row on each
tab. Use the gear for presence, name and networking. The avatar displays
your profile. Invisible uses its own local color while friends see you offline.
Back leaves the current page or discards a pending send confirmation. Choose
Edit to resume that draft. Mouse input hides the shortcut strip.

In Add friend and Add device, Up and Down change the underlined character.
Right adds the next character and Left deletes the current one. Use Tab or
either trigger to switch between the field and Copy or Retry.
Left on an empty field also moves to that action. Down returns to the field.
Circle, B on Xbox or Escape returns to the list without submitting the code.

Both footers reserve 36 points when closed. Opening Social keeps 36 points with keyboard or mouse and uses 52 with a controller.
Desktop lists use closer spacing with a keyboard or mouse. Controllers and
Gamescope keep the larger targets. Long lists scroll within the window.

Devices lists this computer first. Open its card to rename it. Remote
Rename sets a local nickname and Forget requires confirmation. An authenticated
private sync updates the sender's activity and optional device kind, even when
the plugin viewer is closed. Games can also report authenticated observations
through `DeviceStore::observe_device`. Paired means no observation yet.
After 24 seconds without contact the row shows Offline and keeps the last
known icon. An online indicator does not establish that data has synced.

Buddy Server advertises `freebsd_server` on FreeBSD and `server` elsewhere.
Social uses a rack for servers and overlays the same FreeBSD badge used on
`freebsd_desktop`. Older clients show the generic device icon for unknown
kinds. Device kinds are display hints and grant no permissions.

#### Optional Social prompts

The host passes a per-viewer temporary directory in `BUDDY_PROMPTS_V1`.
To provide local control artwork, atomically write one uncompressed 640 by 64
RGBA8 strip per input family. Use straight alpha, row-major order and ten
64 by 64 cells. Files are `0.rgba` (keyboard), `1.rgba` (PS4), `2.rgba`
(PS5), `3.rgba` (Xbox) and `4.rgba` (Switch). Cells are south, east,
west, north, up, down, left, right, left shoulder and right shoulder.
An optional companion strip named `1.extra.rgba` through `4.extra.rgba`
holds four 64 by 64 cells in order, left trigger, right trigger, menu and
right stick click. Publish each strip independently. Earlier hosts ignore these files.
Keyboard cells 1 through 3 are blank keycaps for the host to label Esc,
F8 and F9. The host checks for late arrivals and uses its built-in prompts
if artwork is missing or malformed. Only supply artwork permitted for local use.

#### Friends and theming

Buddy 0.4 shares a 32×32 portrait from the controlling device’s Steam cache with confirmed friends independently of Steam name sync. A local override wins. Use a fallback when a portrait is absent. Route notifications by confirmed friend ID, never by display name or portrait.

For Rust callers, `buddy_net::social::Friend` now includes `avatar_digest`. Use `..Default::default()` for unused fields in test fixtures. The native plugin API remains at 1.

Friends require bilateral acceptance. A friend connection grants no private
device access. Plugins use the SDK roster and register their own game peer
identity. Keep game-specific consent controls in the plugin and require
explicit consent to share telemetry or recordings. Leave generic contacts
and device pairing to the host.

To style the drawer, add any of these optional properties to the plugin
palette. The avatar radius accepts whole pixels from 0 to 19. Buddy draws
the controls and focus indicators and expands the footer while Social is open.

```css
--buddy-social-background: #201F25;
--buddy-social-header: #262329;
--buddy-social-edge: #89653E;
--buddy-social-highlight: #BE904F;
--buddy-social-tab: #513C2E;
--buddy-social-focus: #523629;
--buddy-social-footer: #17161C;
--buddy-social-avatar-radius: 10px;
```

### Global friend history

Each confirmed friend has one conversation across Plugin Manager and all games.
Show text, replies and shared cards in delivery order even with no games installed.
Use the message ID for each preview cursor. Different games can send the same
recording reference. Personal devices sync recent delivered history within the
existing size limits.

Cards carry their own title, game ID, stats, cells and optional plot samples.
Buddy labels the `buddybuild-v1` share format **Build** and existing recording
formats **Replay**. A build shown inside a replay remains part of that replay.
Plugins supply the preview data. The host does not generate a strategy, import
a build or read a recording to show a card. Missing viewers show **Preview only**.
Players can still inspect the preview and reply. Both controller and pointer
require an incoming card and a compatible viewer to open a full file.

### Sharing one recording through Buddy (0.4)

An opted-in plugin ships a regular `buddy-share.json` containing the SDK
`Capability { version: 1, format }`. The host provides `BUDDY_SHARE_DIR`,
and the plugin calls `buddy_plugin_api::share::new_export` then `offer` with
a selected, bounded portable recording. The sender chooses a friend in Buddy
and confirms Send. The plugin supplies title, stats, up to seven compact cells
(with optional bounded PNG icons and tooltip), optional color accent and up
to two series of 64 measured points (elapsed milliseconds, integer values).
No executable content, URLs, full recording or private device details belong
in chat metadata.

Buddy renders metadata even when the recipient does not have the plugin.
View is disabled until an installed plugin supports the card format. Explicit
View verifies an existing cache entry or downloads the authorized file in
bounded chunks and verifies BLAKE3; a normal message never downloads the file.
The host invokes the installed native plugin with `--buddy-open-share PATH`
and optional `--buddy-share-at MS`, with `BUDDY_SHARE_INBOX` set to the
validated cache directory. The plugin must validate the archive and show only a
read-only single-recording viewer, not the normal library or destructive actions.

### Profile authority and presence (0.4)

Friends see one signed stable profile identifier and display name, independent
of a machine's private membership. Paired devices have distinct keys; the
controlling device authenticates authorized members and signs profile changes.
A planned authority handoff preserves profile identity and roster while
revoking old device access. Authenticated recent reachability determines
online presence, and private members receive short-lived presence metadata.
A reachable controlling device is required for secondary actions and planned
handoff; concurrent offline recovery is not implemented. Secondary text and
name updates are forwarded privately. Uncached recording downloads and new
recording stages still require the controlling device. Chat-history metadata
sync does not grant or mirror recording bytes.


### Host-owned notifications (optional capability v1)

A plugin that implements the extended frame protocol ships
`buddy-notifications.json` with `{"version":1}` adjacent to its executable.
Older packages and their Render/Window/NetworkWindow wire format remain
compatible; do not add the capability sidecar to an older binary.

Use `buddy_plugin_api::notifications::send(ctx, Notice::new(Kind::Info, text))`
for an event. A true return means Buddy owns presentation; false means the
plugin should retain its standalone/native rendering. The SDK supports Info,
Success, Warning, and Error, bounds messages to 512 UTF-8 bytes, and carries a
maximum eight deduplicated notices per render reply. The host collects only
the negotiated response and renders a compact themed overlay over the focused
Buddy UI. When no Buddy window is focused the host asynchronously delegates
to the OS notification center using notify-rust. Native text is intentionally
generic, excluding all player/chat/diagnostic content. No notification
produces network read receipts. OS notification display depends on platform
permissions and the installed app identity; Windows uses Buddy’s registered
Start-menu executable-path AppID, macOS uses the Buddy bundle identifier.


### Compact chat and replies

With a controller, move down from the latest message or use the north face
button to select one of three suggested replies. The west button quotes the
selected message. Suggestions use the last message or quote, the direction
and age of a share, and the active game after six hours of silence. They
stay fixed while selected. Review the draft before sending. With a keyboard
or mouse, the same row becomes a text field. Enter submits a focused draft.
Changing input methods keeps the draft. Inside the on-screen keyboard the
west button erases and north toggles Shift. Select Review to check the message
before Send. Back returns to the conversation with the draft intact.

The card body uses bounded typed metadata and a fixed-height host layout, not executable plugin markup.
One Hero cell and up to six inventory/talent cells are supported (per-icon and total PNG limits apply).
Charts carry recorded values only; names and values are painted inside distinct bounded plots.
A reply carries only the target chat message ID and new message text. The receiver resolves the excerpt from the same authorized conversation; it never receives quoted private text or a new file grant.
Native API 1 remains negotiated with older packages; full social-profile/chat support requires updated Buddy peers.

### Hosted macOS controller input

The plugin API services GameController callbacks on the main thread in the hosted request loop. Keep the loop on the main thread and respect the input frame's focus flag when sampling a controller. Buddy delegates focus back to the plugin when Social closes. Standalone AppKit applications already have their own run loop.

### Social density

Use `--buddy-social-density: compact` or `regular` in the plugin theme to select desktop Social sizing. The default is compact without a palette and regular with one. Controller and Gamescope layouts retain large targets. With keyboard and mouse the footer stays at its resting height and shows the plugin, Buddy and API versions. Controller navigation replaces the versions with action hints.

### Returning from chat replays

Set `chat_replay_v1: true` in `buddy-window.json` only if the plugin supports a separate read-only renderer with `--buddy-plugin-ui --buddy-open-share PATH [--buddy-share-at MS]`. It must accept the same window protocol as its normal view. Buddy keeps the conversation and active plugin alive and provides Back to chat, Escape and controller Back. The host still uses standalone viewers for plugins without this flag.

## Platform overlay settings (local Windows prototype)

The Plugin Manager presents device-local overlay enable, shortcuts and renderer selection above Your games. The host writes overlay-hotkeys-v1.json under its own data directory. Defaults are Alt+D and Alt+I; no existing plugin-specific key preferences are migrated. Physical capture accepts Ctrl/Alt/Shift combinations with letters and digits, or function keys F1–F24. Duplicate chords and operating-system registration conflicts are reported rather than silently changing the input scheme.

An opt-in Windows plugin package includes buddy-overlay-v1.json containing version 1, an array of supported renderer names ("native" and/or "vulkan"), and the default renderer. Auto resolves to that default. The current independently rendered DX12 Ravenswatch bridge declares Native; embedded Windows Dota declares Vulkan only. Choosing a backend does not modify Steam launch parameters automatically or restart a running game. A game adapter may still require an explicit one-time backend setup. Existing packages without this sidecar and non-Windows packages retain their original overlay behavior.

The host passes BUDDY_OVERLAY_SETTINGS_V1 with the absolute preference path. Windows also receives BUDDY_OVERLAY_ACTIONS_V1 (an absolute ephemeral JSON file path) and BUDDY_OVERLAY_SESSION_V1 (unique session string). The action record is {version:1,session,seq,expires_unix_ms,enabled,overlay_toggles,mouse_toggles}. Counts are monotonic: apply odd deltas only once, ignore wrong session, decreasing sequence/counts, expired leases, and invalid records. The native adapters clear mouse interaction on expiry. The host registers shortcuts only while the matching game process is the foreground and rechecks focus at delivery. Heartbeats extend a two-second lease while foreground; closing the plugin drops the registration thread and removes its session directory. Do not register these same shortcuts independently when the host channel is present.

This prototype does not implement a Linux/macOS global hotkey router or migrate existing standalone preferences.
### Hosted renderer lifecycle and common appearance

The v1 action envelope additionally supplies absolute `visible`, `interactive`, `foreground` and resolved `renderer` fields. The host owns the desired state; showing an overlay does not depend on receiving telemetry. Mouse mode opens the HUD, hiding closes mouse mode, focus loss releases mouse without clearing desired visibility. Consumers continue to validate the sequence/session/lease and use the absolute values in preference to counters. Do not initialize a new renderer from previous session counts. Legacy consumers can continue reading counters. A new host session starts visible if enabled, click-through and waiting for the game.

A capable renderer renders a small honest waiting/connection HUD whenever the rendering surface is available but the first game telemetry snapshot is not. It does not invent telemetry or claim that a missing backend is drawing. The native and Vulkan backend implementations remain separate; both use this common lifecycle contract.

The host passes `BUDDY_OVERLAY_STATUS_V1`, a status.json path beside actions.json. The renderer writes a bounded atomic report at most once per second in a steady state: `{version:1,session,seq,updated_unix_ms,state,renderer,detail}`. State is waiting/ready/stale/error; seq is the last received action sequence. The host ignores wrong session, renderer, future sequence, oversized and older-than-three-second reports. The renderer must continue reporting while hidden/unfocused. Absence of a status report is not evidence that a HUD is drawing.

The capability sidecar may list `appearance:["opacity","scale","position","compact"]` for supported common controls. The host writes device-local `appearance` keyed by plugin id in the existing settings record. Each entry has opacity (0.35–1, default 1), scale_percent (60–250, default 100), optional position (physical pixels relative to the game client, null for adapter default), and compact (default false). Older unused settings are not migrated. Unsupported controls are absent from the platform UI. In hosted mode adapters consume the fields and do not persist them into standalone preferences. The host appearance panel replaces generic plugin placement/opacity/scale/compact controls. Advanced game-specific custom widget layout editing is not migrated to the host in this prototype; do not expose a parallel hosted layout editor. Direct drag/scroll style changes are not yet synchronized to the host, so hosted generic drag/resize is disabled rather than allowing competing configuration. Game-specific telemetry, widget content and explicit game setup remain adapter-specific.
