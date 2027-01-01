#!/bin/sh
# Run on FreeBSD 15 with a matching native build and the shared wasm bundle.
set -eu
umask 022
binary=${1:?binary}
web=${2:?web assets}
key=${3:?private signing key}
dest=${4:?empty output directory}
[ "$(uname -r | cut -d. -f1)" = 15 ]
arch=$(uname -m)
case "$arch" in amd64|arm64) ;; *) exit 1 ;; esac
version=$("$binary" --version | awk '{print $3}')
echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+-rc[0-9]+$'
pkgver=$(echo "$version" | sed 's/-rc/.r/')
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
base=$work/stage/usr/local
mkdir -p "$base/bin" "$base/etc/rc.d" "$base/share/buddy/web" "$work/meta" "$dest"
mkdir "$dest/All"
install -m 755 "$binary" "$base/bin/buddy-server"
install -m 555 "$(dirname "$0")/buddy" "$base/etc/rc.d/buddy"
for asset in index.html reports.js reports_bg.wasm; do
    install -m 444 "$web/$asset" "$base/share/buddy/web/"
done
cat > "$work/meta/+MANIFEST" <<MANIFEST
name: "buddy-server"
origin: "games/buddy-server"
version: "$pkgver"
comment: "Buddy private recording archive and egui web viewer (preview)"
desc: "Pair personal devices and browse Ravenswatch recordings without a desktop session."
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
share/buddy/web/index.html
share/buddy/web/reports.js
share/buddy/web/reports_bg.wasm
LIST
pkg create -m "$work/meta" -p "$work/plist" -r "$work/stage" -o "$dest/All"
pkg repo -t rsa -k "$key" "$dest"
tar czf "buddy-freebsd-15-$arch.tar.gz" -C "$dest" All meta.conf packagesite.pkg data.pkg
