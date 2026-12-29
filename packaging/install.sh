#!/bin/sh
# Installs Strata for the current user. No sudo, nothing outside ~/.local.
# usage: ./install.sh            install or update
#        ./install.sh --remove   uninstall
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"

if [ "${1:-}" = "--remove" ]; then
    # The schedule, the tray icon, the settings and the history.
    [ -x "$bin/strata" ] && "$bin/strata" --forget || true
    rm -f "$bin/strata" "$data/applications/strata.desktop" \
        "$data/icons/hicolor/scalable/apps/strata.svg"
    echo "Strata is removed."
    exit 0
fi

mkdir -p "$bin" "$data/applications" "$data/icons/hicolor/scalable/apps"
# Replace the inode, not its contents, so an update also works while Strata is open.
tmp=$(mktemp "$bin/.strata.XXXXXX")
trap 'rm -f "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
install -m 755 "$here/strata" "$tmp"
mv -fT -- "$tmp" "$bin/strata"
trap - EXIT HUP INT TERM
install -m 644 "$here/strata.svg" "$data/icons/hicolor/scalable/apps/strata.svg"
# The full path works even when ~/.local/bin isn't on PATH.
sed "s|^Exec=.*|Exec=\"$bin/strata\"|" "$here/strata.desktop" >"$data/applications/strata.desktop"
command -v update-desktop-database >/dev/null 2>&1 &&
    update-desktop-database "$data/applications" 2>/dev/null || true
missing=$(ldd "$bin/strata" 2>/dev/null | awk '/not found/{print $1}')
if [ -n "$missing" ]; then
    echo "These libraries are missing: $missing"
    echo "On Ubuntu or Zorin: sudo apt install libxkbcommon-x11-0 libvulkan1"
fi
echo "Strata is installed. Open it from the app menu, or run: $bin/strata"
