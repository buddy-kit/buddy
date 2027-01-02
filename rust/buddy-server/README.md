# Buddy Server preview

See [installation and access](https://buddy-kit.github.io/freebsd/). The
server runs as a dedicated account. The password, device identity, cached
artwork and archives are private data. Never copy them into the web directory.
The service only serves three static application files and authenticated,
read-only APIs. Paired recordings never enter the exported outbox. Pairing is
a personal device grant, independent of Social friends.

The server advertises its short hostname to paired devices. A local alias
in Social takes precedence on that client.

## Split packages

The core package `buddy-server` owns the rc service, CLI, account, device
identity, networking, authentication and private storage. The optional
`buddy-server-ravenswatch` package depends on the core and supplies the
recording validator, index, artwork allowlist and full egui Run History
viewer. Install both from a matching signed split catalog. The older combined
preview catalog does not contain a separate plugin.

```sh
pkg install -r buddy buddy-server buddy-server-ravenswatch
sysrc buddy_enable=YES
service buddy start
```

For upgrades, back up the archive, stop the service and upgrade the core
before installing the adapter. Keep the existing account and data directory.
Restart the service after plugin changes. With no adapter, the service only
exposes an authenticated installation message. This preview supports one
adapter per instance. The adapter runs as the service account and only
receives local requests. Install trusted executables in
`/usr/local/libexec/buddy` and keep this directory root-owned.

Set `buddy_archive` (default `/var/db/buddy`) to a private directory owned by
`buddy` with mode 0700. Optionally set `buddy_dataset` to enforce the ZFS mount
at startup. The HTTP listener defaults to `127.0.0.1:8090`. Use `buddy_bind`
and `buddy_port` to configure the listener. Only expose it on a trusted
network behind a TLS proxy. Web access uses the username `buddy`.

```sh
# Use the same archive path as the service.
archive=/var/db/buddy
sudo -u buddy env BUDDY_ARCHIVE="$archive" buddy-server password
sudo -u buddy env BUDDY_ARCHIVE="$archive" buddy-server pair
sudo -u buddy env BUDDY_ARCHIVE="$archive" buddy-server status
```

Enter the single-use code in Social → Devices → Add device. Confirm the
expected device at the CLI. The viewer shows completed recordings synced
from online personal devices. Saves and builds are outside the archive API.

## Building the preview

Use a sibling mod-ravenswatch checkout at 8b2b1ace087600f4173b1d7362c38970fc96cb62
for the adapter and web viewer. The core builds independently. From Buddy,
with wasm32-unknown-unknown and wasm-bindgen-cli 0.2.129 installed:

```sh
python3 rust/buddy-server/web/build.py target/private-web
cargo build --manifest-path rust/buddy-server/Cargo.toml --release --locked
cargo build --manifest-path rust/buddy-server/ravenswatch/Cargo.toml --release --locked
```

Build both binaries for each FreeBSD 15 architecture. Use the same web
bundle for both. Supply each architecture’s private RSA key outside the checkout.
Run the package step in a clean staging directory, passing absolute inputs:

```sh
sh "$source/packaging/freebsd/check-split.sh" "$binary" "$adapter"
sh "$source/packaging/freebsd/package.sh" "$binary" "$adapter" "$web" "$key" repo
```

Verify both packages and the signed catalog with an isolated pkg database.
Keep the signing key, database and recordings out of the bundle. Attach
both signed archives (buddy-freebsd-15-amd64.tar.gz and
buddy-freebsd-15-arm64.tar.gz) to the matching Buddy release. The core
version must match its tag. Use stable plugin versions on stable releases.
Bump the plugin version when its contents or dependencies change.

The organization Pages workflow imports the newest complete signed pair.
Only its catalog drives pkg. Pages retains up to three stable downloads and
one newer candidate per package and architecture. Older releases stay on
GitHub. Signing stays on the native builders.
