#!/bin/sh
# Run before closing Buddy or detaching its macOS login agent.
set -eu

if [ "$#" -ne 2 ]; then
    echo "Usage: $0 installed.app candidate.app" >&2
    exit 2
fi

/usr/bin/codesign --verify --strict "$1"
# Ad hoc signatures may print an implicit requirement with a leading '# '.
requirement=$(/usr/bin/codesign -d -r- "$1" | sed -nE 's/^(# )?designated => (.+)$/\2/p')
if [ -z "$requirement" ]; then
    echo "Cannot read the installed Buddy signing requirement. Leave the app in place." >&2
    exit 1
fi

if ! /usr/bin/codesign --verify --strict "-R=$requirement" "$2"; then
    echo "Buddy signature mismatch. Keep the existing host and update plugins separately." >&2
    exit 1
fi
