# Buddy Server preview

See [installation and access](https://buddy-kit.github.io/freebsd/). The
server runs as a dedicated account. The password, device identity, cached
artwork and archives are private data. Never copy them into the web directory.
The service only serves three static application files and authenticated,
read-only APIs. Paired recordings never enter the exported outbox. Pairing is
a personal device grant, independent of Social friends.

Use a sibling mod-ravenswatch checkout at 36686527eb9a323bf2398d8f343384f61a699ac5.
The separate lockfiles keep the optional server out of desktop and plugin builds.
From Buddy, with wasm32-unknown-unknown and wasm-bindgen-cli 0.2.129 installed:

```sh
python3 rust/buddy-server/web/build.py target/private-web
cargo build --manifest-path rust/buddy-server/Cargo.toml --release --locked
```

Build the native binary on both FreeBSD 15 architectures. Use the same web
bundle for both. Supply each architecture’s private RSA key outside the checkout.
Run the package step in a clean staging directory, passing absolute inputs:

```sh
sh "$source/packaging/freebsd/package.sh" "$binary" "$web" "$key" repo
```

Verify the signed catalog and package with an isolated pkg database. Attach
both buddy-freebsd-15-ARCH.tar.gz files to the matching Buddy prerelease.
Organization Pages publishes only complete pairs. Only public keys belong in
the site tree. Never include a key, database or recording in a release bundle.
