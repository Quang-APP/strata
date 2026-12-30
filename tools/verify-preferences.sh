#!/usr/bin/env bash
# Run the packaged desktop app in an isolated Xvfb session; never touch the
# runner's real user data or install/remove any system package in this script.
set -euo pipefail
package=$(realpath "$1")
version="$2"
evidence=$(realpath -m "$3")
mkdir -p "$evidence"
fixture=$(mktemp -d)
app=
cleanup() {
  if [[ -n "$app" ]]; then
    kill "$app" 2>/dev/null || true
    wait "$app" 2>/dev/null || true
  fi
  rm -rf -- "$fixture"
}
trap cleanup EXIT
export HOME="$fixture/home"
export XDG_CONFIG_HOME="$HOME/.config" XDG_CACHE_HOME="$HOME/.cache"
export XDG_DATA_HOME="$HOME/.local/share" XDG_RUNTIME_DIR="$fixture/runtime"
export XDG_STATE_HOME='' STRATA_TRACE=1
unset STRATA_STATE WAYLAND_DISPLAY GPUI_HEADLESS
mkdir -p "$HOME" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" "$XDG_DATA_HOME" \
  "$HOME/.local/state/strata" "$XDG_RUNTIME_DIR" "$fixture/cwd-a" "$fixture/cwd-b"
chmod 700 "$XDG_RUNTIME_DIR"
state="$HOME/.local/state/strata/settings"
# Explicit Day makes the selection deterministic, independent of desktop theme.
printf 'sky=day\nprocesses=off\npanel=512\n' > "$state"
"$package/install.sh" > "$evidence/install-initial.log"
binary="$HOME/.local/bin/strata"
"$binary" --version 2>&1 | grep -Fx "Strata $version"

launch() {
  local cwd="$1" label="$2"
  (cd "$cwd" && exec "$binary") >"$evidence/$label.log" 2>&1 &
  app=$!
  wid=
  for _ in {1..100}; do
    kill -0 "$app" 2>/dev/null || { cat "$evidence/$label.log"; exit 1; }
    wid=$(xdotool search --onlyvisible --name '^Strata$' 2>/dev/null | head -n1 || true)
    [[ -n "$wid" ]] && break
    sleep .2
  done
  test -n "$wid"
  xdotool windowfocus --sync "$wid"
  sleep 1
}
close_app() {
  xdotool windowfocus --sync "$wid"
  xdotool key ctrl+q
  for _ in {1..50}; do
    if ! kill -0 "$app" 2>/dev/null; then
      wait "$app"
      app=
      return
    fi
    sleep .2
  done
  echo 'Strata did not close on Ctrl+Q' >&2
  exit 1
}
capture() {
  timeout 15s import -window "$wid" "$evidence/$1.png"
  # Sample a known sky pixel far from text/icons. Day is light; Night is dark.
  local gray
  gray=$(convert "$evidence/$1.png" -crop 1x1+500+100 +repage \
    -colorspace gray -format '%[fx:mean]' info:)
  echo "$1 sky grayscale=$gray" | tee -a "$evidence/assertions.log"
  if [[ "$2" == day ]]; then
    awk -v a="$gray" 'BEGIN { exit !(a > 0.35) }'
  else
    awk -v a="$gray" 'BEGIN { exit !(a < 0.30) }'
  fi
}

launch "$fixture/cwd-a" day
capture day day
xdotool key n
for _ in {1..50}; do
  grep -qx 'sky=night' "$state" && break
  sleep .2
done
grep -qx 'sky=night' "$state"
grep -qx 'processes=off' "$state"
grep -qx 'panel=512' "$state"
sleep 1.5
capture night night
close_app
test ! -e "$fixture/cwd-a/strata/settings"
sha256sum "$state" > "$evidence/settings.sha256"

# The real installer update must replace only the application, not preferences.
"$package/install.sh" > "$evidence/install-update.log"
sha256sum --check "$evidence/settings.sha256"
"$binary" --version 2>&1 | grep -Fx "Strata $version"

# Relative XDG values are invalid by spec. Reopening from a distinct working
# directory must load the same absolute state; no fake path must be created.
export XDG_STATE_HOME=relative-state
launch "$fixture/cwd-b" reopened
capture reopened night
close_app
sha256sum --check "$evidence/settings.sha256"
test ! -e "$fixture/cwd-b/relative-state"
printf 'Native restart and installer preference checks passed.\n' | tee -a "$evidence/assertions.log"
