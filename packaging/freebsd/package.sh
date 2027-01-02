#!/bin/sh
# Run on FreeBSD 15 with a matching native build and the shared wasm bundle.
set -eu
umask 022
binary=${1:?binary}
adapter=${2:?Ravenswatch adapter}
web=${3:?web assets}
key=${4:?private signing key}
dest=${5:?empty output directory}
[ "$(uname -r | cut -d. -f1)" = 15 ]
arch=$(uname -m)
case "$arch" in amd64|arm64) ;; *) exit 1 ;; esac
version=$("$binary" --version | awk '{print $3}')
plugin_version=$("$adapter" --version | awk '{print $3}')
for v in "$version" "$plugin_version"; do
    echo "$v" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-rc[0-9]+)?$'
done
plugin_pkgver=$(echo "$plugin_version" | sed 's/-rc/.r/')
pkgver=$(echo "$version" | sed 's/-rc/.r/')
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
base=$work/stage/usr/local
mkdir -p "$base/bin" "$base/etc/rc.d" "$work/meta" "$dest"
mkdir "$dest/All"
install -m 755 "$binary" "$base/bin/buddy-server"
install -m 555 "$(dirname "$0")/buddy" "$base/etc/rc.d/buddy"
cat > "$work/meta/+MANIFEST" <<MANIFEST
name: "buddy-server"
origin: "games/buddy-server"
version: "$pkgver"
comment: "Buddy private recording archive (preview)"
desc: "Pair personal devices and archive game recordings with an installed plugin without a desktop session."
maintainer: "buddy-kit@users.noreply.github.com"
www: "https://buddy-kit.github.io/freebsd/"
prefix: "/usr/local"
MANIFEST
cat > "$work/meta/+POST_INSTALL" <<'POST'
#!/bin/sh
set -e
pw groupshow buddy >/dev/null 2>&1 || pw groupadd buddy
pw usershow buddy >/dev/null 2>&1 || pw useradd buddy -g buddy -d /var/db/buddy -s /usr/sbin/nologin -c "Buddy Server"
POST
cat > "$work/plist" <<'LIST'
@owner root
@group wheel
bin/buddy-server
etc/rc.d/buddy
LIST
pkg create -m "$work/meta" -p "$work/plist" -r "$work/stage" -o "$dest/All"

mkdir -p "$work/plugin" "$base/libexec/buddy" "$base/share/buddy/web"
install -m 555 "$adapter" "$base/libexec/buddy/buddy-server-ravenswatch"
for asset in index.html reports.js reports_bg.wasm; do
    install -m 444 "$web/$asset" "$base/share/buddy/web/"
done
cat > "$work/plugin/+MANIFEST" <<MANIFEST
name: "buddy-server-ravenswatch"
origin: "games/buddy-server-ravenswatch"
version: "$plugin_pkgver"
comment: "Ravenswatch recordings and egui viewer for Buddy Server"
desc: "Validate, index and browse paired Ravenswatch recordings."
maintainer: "buddy-kit@users.noreply.github.com"
www: "https://buddy-kit.github.io/freebsd/"
prefix: "/usr/local"
deps: { "buddy-server": { origin: "games/buddy-server", version: "$pkgver" } }
MANIFEST
cat > "$work/plist" <<'LIST'
@owner root
@group wheel
libexec/buddy/buddy-server-ravenswatch
share/buddy/web/index.html
share/buddy/web/reports.js
share/buddy/web/reports_bg.wasm
LIST
pkg create -m "$work/plugin" -p "$work/plist" -r "$work/stage" -o "$dest/All"
pkg repo -t rsa -k "$key" "$dest"
tar czf "buddy-freebsd-15-$arch.tar.gz" -C "$dest" All meta.conf packagesite.pkg data.pkg
