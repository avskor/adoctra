#!/bin/bash
# Smoke-test the extracted editor in a disposable X11 session.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
dpkg-deb --extract "$1" "$tmp"
test -x "$tmp/usr/bin/adoctra-desktop"
test -s "$tmp/usr/share/applications/adoctra-desktop.desktop"
doc="$tmp/usr/share/doc/adoctra-desktop"
for file in MPL-2.0.txt OFL-STIXTwoMath.txt webpki-roots-CDLA-Permissive-2.0.txt; do
    test -s "$doc/$file"
done
grep -q 'crates/stylo/' "$doc/THIRD-PARTY.txt"
export HOME="$tmp" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_RUNTIME_DIR="$tmp" XDG_DATA_HOME="$tmp/data"
unset WAYLAND_DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS
echo '= Package smoke test' > "$tmp/package-smoke.adoc"
xvfb-run -a bash -eu -c '
    "$HOME/usr/bin/adoctra-desktop" "$HOME/package-smoke.adoc" &
    pid=$!
    trap "kill $pid 2>/dev/null || true" EXIT
    for attempt in {1..60}; do
        kill -0 "$pid"
        if xwininfo -root -tree | grep -F package-smoke.adoc; then
            exit 0
        fi
        sleep 0.5
    done
    exit 1
'
