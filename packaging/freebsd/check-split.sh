#!/bin/sh
# Exercise the packaged CLI and adapter without a running service or real devices.
set -eu
umask 077
server=${1:?server binary}
adapter=${2:?Ravenswatch adapter}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export BUDDY_ARCHIVE="$work/archive" BUDDY_PLUGIN_DIR="$work/adapters"
mkdir "$BUDDY_ARCHIVE" "$BUDDY_PLUGIN_DIR"
"$server" status | grep -q '^No game plugin installed$'
"$server" password > "$work/password"
test -s "$work/password"
install -m 555 "$adapter" "$BUDDY_PLUGIN_DIR/buddy-server-ravenswatch"
"$server" status | grep -q '^Worker: offline$'
"$server" password | cmp "$work/password" -
printf '["list",""]\n' | "$adapter" serve-v1 | grep -q '"runs":\[\]'
bad="$work/run-20260101-010203-123456.jsonl.zst"
printf 'invalid recording' > "$bad"
if "$server" import "$bad" > "$work/log" 2>&1; then
    echo "Accepted a corrupt recording" >&2
    exit 1
fi
grep -q 'Invalid recording' "$work/log"
test ! -f "$BUDDY_ARCHIVE/library/recordings/${bad##*/}"
if [ "$#" -eq 3 ]; then
    "$server" import "$3"
    cmp "$3" "$BUDDY_ARCHIVE/library/recordings/${3##*/}"
fi
