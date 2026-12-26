# Plugin releases and GitHub Pages

Buddy, mod-dota and mod-ravenswatch are independent repositories in `buddy-kit`.
The host and plugin versions are independent SemVer numbers. Their binary boundary is
**plugin API 1**, not a Rust ABI or an equal Cargo version. Release artifacts are built
and verified against a pinned Buddy SDK commit/tag.

## One reusable CI, per-game build logic

Each game has a thin caller workflow. Do not copy the full workflow into every repo:
`.github/workflows/plugin-release.yml` in Buddy is the single source of truth. The
caller pins both the reusable workflow and Buddy source checkout to the same immutable
SDK release, initially `v0.1.0`. A standalone plugin's own tests or additional assets
can use separate jobs or workflows in its repository; the common contract stays small.

```yaml
name: Plugin CI and release
on:
  push:
    branches: [main]
    tags: ['v*']
  pull_request:
  workflow_dispatch:
permissions:
  contents: write
  id-token: write
jobs:
  plugin:
    uses: buddy-kit/buddy/.github/workflows/plugin-release.yml@v-ci-1
    with:
      buddy_ref: v0.1.0
      plugin_id: dota2
      plugin_dir: mod-dota
      publish: ${{ startsWith(github.ref, 'refs/tags/v') }}
    secrets:
      catalog_token: ${{ secrets.BUDDY_CATALOG_TOKEN }}
```

Use `ravenswatch` and `mod-ravenswatch` for the other game. The reusable build jobs
have read-only contents permissions. The publish job only runs on a tag, after all
four native jobs succeed and the tag exactly matches `v<VERSION>`. It refuses to
replace an existing published release. A failed publishing job may retry its draft.
An independent, non-blocking OpenArtifact backup job mirrors the exact same four ZIPs and release manifest under bounded repository/tag-specific raw paths. The caller grants `id-token: write`; only the backup job requests OIDC, and only on a release tag. The GitHub release remains the sole client install source. A registry outage or missing HomeLab OIDC policy is visible as a warning/job summary without blocking the release. Rerun the backup job separately once fixed. The organization/repository numeric policy IDs must be configured once the real GitHub repositories exist; see the OpenArtifact setup notes. No cross-repository secret is required for public repos. For a private Buddy repo,
provide the optional `buddy_read_token` scoped to reading that repository (and adjust
organization Actions access settings). Public release assets are necessary for the
anonymous client catalog; do not put credentials in the metadata or package.

The caller repo is checked out beside `Buddy` so relative SDK paths work. A game's
`scripts/build-plugin.py` accepts `--target <Rust target triple>` and `--stage <absolute
staging directory>`. It builds the locked source and writes the native executable and
its required runtime assets, notices and game-specific libraries in that directory.
The common wrapper starts the staged executable only with `--buddy-plugin-info`;
this must print a JSON object `{ "id": "dota2", "version": "0.1.0", "api": 1 }`
then exit successfully without launching the game, recorder or interactive UI.
The identity, version and binary API must match the declared metadata.

The native targets and current standard runner labels are:

| Target | Runner |
|---|---|
| `x86_64-pc-windows-msvc` | `windows-2022` |
| `x86_64-unknown-linux-gnu` | `ubuntu-24.04` |
| `aarch64-apple-darwin` | `macos-15` |
| `x86_64-apple-darwin` | `macos-15-intel` |

See the [GitHub-hosted runners reference](https://docs.github.com/en/actions/reference/runners/github-hosted-runners).
A native runner verifies its `rustc` host triple. This is a package/handshake smoke
check, not a proof of game-overlay functionality on every OS or compositor; plugins
own functional tests and may impose additional toolchain or SDK requirements.

## Release and archive formats

`plugin.json` in each game repository supplies `id`, `name`, `version`, `api`,
`description`, `author`, `homepage` and `entrypoints` (a target-to-relative-executable
map). Additional game metadata may be present. The wrapper verifies metadata and
emits `buddy-plugin-<id>-<version>-<target>.zip` with an archive-root `manifest.json`:

```json
{
  "id": "dota2", "name": "Dota 2", "version": "0.1.0", "api": 1,
  "description": "Game insights and match review", "author": "Buddy contributors",
  "homepage": "https://github.com/buddy-kit/mod-dota",
  "target": "x86_64-pc-windows-msvc", "entrypoint": "buddy-dota.exe"
}
```

Paths use `/`, never absolute paths, `..` or symlinks. The archive retains executable
permission bits. The release includes the four ZIPs and `plugin-release.json`, with the
same common fields and a `packages` array; each package has `target`, `url`, `sha256`
and `entrypoint`. The release manifest is generated automatically after collecting and
verifying every archive. The draft stays hidden until its files are uploaded.

## Pages and plugin catalog

The organization website repo (`buddy-kit/buddy-kit.github.io`) builds the canonical public Pages artifact from Buddy sources (Settings > Pages > Source: **GitHub
Actions**). There is no separate backend or catalog repository. `catalog-plugins.json`
is the explicit trusted allowlist of game repository names in this organization.
Every 30 minutes, on relevant main pushes, or manually using **Publish Buddy website and
plugin catalog**, CI reads the public releases from those repos. It skips drafts and
legacy releases without `plugin-release.json`; it validates metadata, the exact asset
URLs, and the published package SHA-256 digests when the API supplies them. A malformed
manifest or failed API check fails the deployment rather than replacing the last good
catalog with invalid data. The Pages site is:

- Landing: `https://buddy-kit.github.io/`
- Plugin catalog: `https://buddy-kit.github.io/catalog.html`
- Machine-readable index: `https://buddy-kit.github.io/index.json`

The host consumes `{ "schema": 1, "plugins": [ ... ] }`. The list contains all verified
non-draft releases (not only newest) so a client can select the best compatible version.
Each entry includes `prerelease`, `repository`, and `release_url` along with the release
manifest. Stable versions are the default; RCs require explicit opt-in to install. A game with no stable release remains visible as a preview-only listing. The tag and GitHub
prerelease flag must agree with the SemVer version. The host chooses by API, target and
SemVer, then verifies SHA-256 before extracting or executing any package. The SHA-256
integrity check is not independent code signing; this is a trusted publisher ecosystem.
Revoked or unlisted versions are not offered to new clients. A running plugin should
not be overwritten: stage the new version separately and keep the previous one until
activation succeeds. Existing installed releases may become unavailable remotely.

The website is static HTML/CSS/JS with local preview data (`site/index.json` is intentionally
empty until publication). Pages replaces it with the generated catalog in the build output.
For immediate catalog refresh after publication, configure optional `BUDDY_CATALOG_TOKEN` in each plugin repository (or an organization secret restricted to the plugin repositories). Use a fine-grained PAT or a short-lived GitHub App installation token scoped to **buddy-kit/buddy-kit.github.io only**, Actions: write. The reusable workflow calls `gh workflow run pages.yml --repo buddy-kit/buddy-kit.github.io --ref main` after a successful GitHub release. The token is optional and a dispatch failure cannot block publication. Without it, the 30-minute schedule and manual dispatch still refresh the index. GitHub Pages deployment takes a short additional time; the Buddy Refresh button reads the latest published index.

## First publication order

1. Commit and test the actual Buddy sources. Create `v0.1.0` on that commit, never on
   the intentionally empty initial commit. Push Buddy main and that immutable SDK tag
   yourself; enable Actions and Pages in the real repo settings.
2. Commit each plugin's actual sources in its separate repo and push main; the common CI
   verifies the source against Buddy `v0.1.0`. Do not push an uncommitted/missing SDK tag.
3. After successful builds, create each plugin's own `v<VERSION>` tag matching
   `plugin.json` (and the executable's reported version), then push the exact tag. CI
   assembles and publishes the four archives and `plugin-release.json` from that tag.
4. Dispatch Pages once after the releases or wait for its periodic refresh. No
   publication takes place before the user pushes these repositories and configures Pages.

## Local verification

```sh
python -m unittest discover -s scripts -p test_plugin_release.py
python -m http.server 8000 --directory site
```

Open `http://localhost:8000/` for the landing and `/catalog.html` for the catalog. For
local native packaging, run from a plugin checkout (with sibling Buddy source):

```sh
python ../Buddy/scripts/plugin_release.py build --plugin-id dota2 \
  --target x86_64-unknown-linux-gnu --output ../dist
```

Use the local host triple (`rustc -vV`) and appropriate plugin ID. The native executable
must actually run its metadata probe. Tests use synthetic manifests and local archives;
real GitHub Actions runners and Pages deployment can only be verified after authorized
pushes. No release or Pages deployment is performed during local preparation.


### Interactive website demo

The landing initially displays a labeled illustrative dashboard. When the Pages job
also has a valid `demo/ready.json` marker, it offers a lazy-loaded real egui/WASM viewer
inside the landing, plus a link to open the full demo. The viewer only uses synthetic
example data; it must not start game capture, connect to the user's Buddy, or submit reports.
The optional Pages build uses checkout siblings `Buddy`, `mod-dota` and `mod-ravenswatch`,
initially pinned to Dota `v0.1.2-rc2` and Ravenswatch `v0.4.1`. Set repository Actions
variables `BUDDY_DEMO_DOTA_REF` and `BUDDY_DEMO_RAVENSWATCH_REF` to compatible immutable
release tags or full commit SHAs when the demo targets new game UI. The wasm-bindgen CLI
is pinned to the exact version in `site-demo/Cargo.lock`. A compiled demo is cached by all
three repository commit IDs, so regular catalog-only refreshes do not rebuild it.
Missing game repositories, missing tags or a failed WASM build are visible warnings, not
site publication blockers. A public release repository returning 404 contributes no
installable releases; other API or metadata validation errors fail the catalog build.

Desktop integration was checked locally in Chromium headless (1440×900, both game
selectors initialized the actual WASM UI). Landing, catalog filters and small-screen
layout were checked at 390×844; the real WASM renderer stalled in a mobile-emulated
SwiftShader iframe, so native mobile rendering remains unverified. The full-screen
viewer link is always available when the demo has been built. Actual phone hardware
should be tested separately.

### CI performance and tooling versions

Native releases use one release-profile build/test per target, with Rust dependency caches by runner and target. GitHub cache scope isolates tags: use the existing manual release workflow on `main` to prewarm caches if needed; no automatic commit builds. Tagged runs can reuse a default-branch cache or retry their own cache. The plugin workflow version (`v-ci-N`) is independent of the SDK pin (`buddy_ref`); only numeric `vX.Y.Z` tags build Buddy packages. Pages reuses complete WASM output when the relevant Rust/demo sources are unchanged.

The legacy project Pages `/buddy/index.json` remains published for immutable v0.1.0 binaries. The current manager migrates the saved official aliases to the canonical root. A local/custom HTTPS catalog is not overwritten. Future plugin callers should pin the reusable workflow at `v-ci-2` (after that tag is published from the corrected Buddy commit), while the SDK stays pinned to `v0.1.0`. The optional `BUDDY_CATALOG_TOKEN` must grant the root Pages repository **Actions: write**. Scheduled root rebuilds already work without this token; the token only accelerates publication.
