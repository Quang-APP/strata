#!/usr/bin/env bash
# Actual desktop clicks on the demo build; no fabricated hardware results.
set -euo pipefail
binary=$(realpath "$1")
evidence=$(realpath -m "$2")
mkdir -p "$evidence"
fixture=$(mktemp -d)
app=
cleanup() { if [[ -n "$app" ]]; then kill "$app" 2>/dev/null || true; wait "$app" 2>/dev/null || true; fi; rm -rf -- "$fixture"; }
trap cleanup EXIT
export HOME="$fixture/home" XDG_STATE_HOME="$fixture/state" XDG_CONFIG_HOME="$fixture/config"
export XDG_CACHE_HOME="$fixture/cache" XDG_DATA_HOME="$fixture/data" XDG_RUNTIME_DIR="$fixture/runtime"
export STRATA_TRACE=1
unset STRATA_STATE WAYLAND_DISPLAY GPUI_HEADLESS
mkdir -p "$HOME" "$XDG_STATE_HOME/strata" "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME"
chmod 700 "$XDG_RUNTIME_DIR"
state="$XDG_STATE_HOME/strata/settings"
launch() {
  local label="$1" theme="$2" width="$3" height="$4" panel="$5"
  printf 'sky=%s\nprocesses=on\npanel=%s\n' "$theme" "$panel" > "$state"
  "$binary" >"$evidence/$label.log" 2>&1 & app=$!
  log="$evidence/$label.log"
  wid=
  for _ in {1..100}; do
    kill -0 "$app" 2>/dev/null || { cat "$log"; exit 1; }
    wid=$(xdotool search --onlyvisible --name '^Strata$' 2>/dev/null|head -1||true)
    [[ -n "$wid" ]] && break
    sleep .2
  done
  test -n "$wid"
  xdotool windowmove "$wid" 0 0 windowsize "$wid" "$width" "$height" windowfocus --sync "$wid"
  sleep 1
  xdotool key 3
  sleep 2
}
capture() { timeout 15s import -window "$wid" "$evidence/$1.png"; }
click() { xdotool mousemove --window "$wid" "$1" "$2" click 1; }
wait_log() {
  for _ in {1..60}; do grep -Eq "$1" "$log" && return; kill -0 "$app" || break; sleep .25; done
  cat "$log"; echo "Expected trace: $1" >&2; exit 1
}
close_app() {
  xdotool windowfocus --sync "$wid" key ctrl+q
  for _ in {1..40}; do
    if ! kill -0 "$app" 2>/dev/null; then wait "$app"; app=; return; fi
    sleep .25
  done
  echo 'Strata did not close on Ctrl+Q' >&2; exit 1
}
export STRATA_DEMO=1
launch day day 1360 850 380
capture cpu-day
click 1170 168; sleep .5; capture memory-day
click 1278 168
wait_log 'GPU process reading published \(Fixture, 6 rows\)'
capture gpu-day
click 1060 168
wait_log 'GPU process polling paused'
count=$(grep -c 'GPU process reading published' "$log")
sleep 3
test "$(grep -c 'GPU process reading published' "$log")" -eq "$count"
click 1278 168
for _ in {1..60}; do
  [[ $(grep -c 'GPU process reading published' "$log") -gt "$count" ]] && break
  sleep .25
done
test "$(grep -c 'GPU process reading published' "$log")" -gt "$count"
# Closing Vitals also pauses sampling.
click 180 28
sleep 1
test "$(grep -c 'GPU process polling paused' "$log")" -ge 2
close_app
launch compact-night night 900 640 330
click 830 168
wait_log 'GPU process reading published \(Fixture, 6 rows\)'
capture gpu-compact-night
close_app
launch compact-day day 900 640 330
click 830 168
wait_log 'GPU process reading published \(Fixture, 6 rows\)'
capture gpu-compact-day
close_app
unset STRATA_DEMO
launch real day 1360 850 380
click 1278 168
wait_log 'GPU process reading published'
capture gpu-real
close_app
echo 'Native GPU tab, fixture rows, compact/day/night, no polling while hidden, and real backend state passed.' | tee "$evidence/assertions.log"
