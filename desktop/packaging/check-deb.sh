#!/bin/bash
# Smoke-test the extracted editor in a disposable X11 session.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
dpkg-deb --extract "$1" "$tmp"
test -x "$tmp/usr/bin/adoctra-desktop"
test -s "$tmp/usr/share/applications/adoctra-desktop.desktop"
test -s "$tmp/usr/share/icons/hicolor/scalable/apps/adoctra-desktop.svg"
test -s "$tmp/usr/share/mime/packages/adoctra-desktop.xml"
doc="$tmp/usr/share/doc/adoctra-desktop"
for file in MPL-2.0.txt OFL-STIXTwoMath.txt webpki-roots-CDLA-Permissive-2.0.txt; do
    test -s "$doc/$file"
done
grep -q 'crates/stylo/' "$doc/THIRD-PARTY.txt"
export HOME="$tmp" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_RUNTIME_DIR="$tmp" XDG_DATA_HOME="$tmp/data"
unset WAYLAND_DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS
export XDG_DATA_DIRS="$tmp/usr/share:/usr/share" PATH="$tmp/usr/bin:$PATH"
update-mime-database "$tmp/usr/share/mime"
echo '= Package smoke test' > "$tmp/Пример документа.adoc"
gio info -a standard::content-type "$tmp/Пример документа.adoc" | grep -F text/asciidoc
xvfb-run -a bash -eu -c '
    gio launch "$HOME/usr/share/applications/adoctra-desktop.desktop" "$HOME/Пример документа.adoc"
    for attempt in {1..60}; do
        if xwininfo -root -tree | grep -F "Пример документа.adoc"; then
            exit 0
        fi
        sleep 0.5
    done
    exit 1
'
