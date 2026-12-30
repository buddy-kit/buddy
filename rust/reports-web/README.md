# Shared report viewer

The report server compiles the same portable `dota-review` Rust/egui crate used by the desktop plugin. `view.rs` translates the received report/frame/index into the shared `dashboard::Overview`, `dashboard::analysis`, `timeline::rail` and `combat_strip` inputs. Core layout, hover, tabs, chart behavior, location/vision cursor and recommendation widgets belong to that crate, not to a second browser implementation. Only network IO, packet loading, browser texture/catalog adapters, and report-specific navigation/actions live here. The displayed cursor is the last accepted frame, so recommendations and maps never advance ahead of the frame during loading.

Party outlines use the explicit archived ten-slot `timeline.party_names` array; legacy reports without it have no guessed party. Current recommendations use recorded revisions at or before the displayed clock, falling back to the same shared history parser for legacy indices. The raw inspector is an explicit top icon action, and its formatted copy redacts known credential/account-ID fields; it is not a replacement for server-side report privacy. The visible server version comes from the running server's `/api/status`, with optional immutable build/plugin SHAs in its tooltip.

Other games enter through the compile-time `plugins::Viewer` registry. Implement an environment-independent game viewer/render module in the plugin, add an index adapter and viewer functions in the registry, and pin the same plugin revision for browser and report-index build. Ravenswatch already supplies its complete `ReportViewer` via this mechanism. No dynamic executable, HTML, or remote scripts are accepted from a report.

## Synthetic browser fixture

Build with the exact plugin commits used by the report-server workflow and the checked-in lockfile. Example (from the Buddy checkout):

```sh
python rust/reports-web/build.py --games dota2,ravenswatch
python rust/reports-web/fixture_smoke.py --web target/reports-web --screenshots target/report-fixture-screenshots
```

The fixture starts a temporary loopback HTTP server, provides a fully synthetic match and recorded recommendations, and runs the existing real Chrome/Chromium browser smoke at desktop and mobile widths, including timeline packet requests. No real report, account, database, or credentials are involved.
