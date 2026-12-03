#!/usr/bin/env bash
# Captures the real-run images: docs/img/dashboard.png and docs/img/demo.gif from a scripted editor run (the
# `script` provider, no API key) in a headless Chrome for Testing, with `druzhe ui` on PORT.
# Publish now is held for approval; a stub dialog waits, then denies. Fixtures only.
# Usage: docs/img/src/capture.sh  (needs druzhe and magick on PATH; CHROME_PATH, else the cached CfT)
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
PORT=${PORT:-3130}
CHROME_PATH=${CHROME_PATH:-$(ls -d "$(git worktree list | head -1 | cut -d' ' -f1)"/.cache/chrome/chrome/*/chrome-mac-*/"Google Chrome for Testing.app"/Contents/MacOS/"Google Chrome for Testing" | head -1)}
w=$(mktemp -d /tmp/dzimg.XXXXXX)
mkdir -p "$w/c" "$w/d" "$w/r" "$w/bin"
fport=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$fport" --bind 127.0.0.1 --directory fixtures/sites >/dev/null 2>&1 &
pids=($!)
cleanup() {
  BAGENT_CONFIG_DIR="$w/c" BAGENT_DATA_DIR="$w/d" BAGENT_RUNTIME_DIR="$w/r" druzhe stop >/dev/null 2>&1 || true
  kill "${pids[@]}" 2>/dev/null || true
  wait 2>/dev/null || true
  [ -n "${KEEP:-}" ] && echo "kept $w" || rm -rf "$w" 2>/dev/null || { sleep 1; rm -rf "$w"; }
}
trap cleanup EXIT
base="http://127.0.0.1:$fport"
"$CHROME_PATH" --headless=new --no-sandbox --disable-gpu --no-first-run --hide-scrollbars \
  --window-size=1200,760 --remote-debugging-port=0 --user-data-dir="$w/profile" about:blank >/dev/null 2>&1 &
pids+=($!)
for _ in $(seq 100); do [ -s "$w/profile/DevToolsActivePort" ] && break; sleep 0.1; done
# The approval dialog: hold the question open long enough to screenshot it, then deny.
printf '#!/bin/sh\nsleep %s\necho "button returned:Deny, gave up:false"\n' "${HOLD_S:-30}" >"$w/bin/osascript"
chmod +x "$w/bin/osascript"
export PATH="$w/bin:$PATH" BAGENT_CONFIG_DIR="$w/c" BAGENT_DATA_DIR="$w/d" BAGENT_RUNTIME_DIR="$w/r"
cat >"$w/c/config.toml" <<C
[chrome]
mode = "direct"
user_data_dir = "$w/profile"
[providers.fake]
kind = "script"
script = "$w/script.json"
[tiers]
top = "fake/claude-sonnet-5-5"
cheap = "fake/claude-haiku-5-5"
C
cp docs/img/src/editor-script.json "$w/script.json"
druzhe ui --port "$PORT" >"$w/ui.log" 2>&1 &
pids+=($!)
for _ in $(seq 100); do grep -q "http://" "$w/ui.log" && break; sleep 0.2; done
url=$(grep -o 'http://[^ ]*' "$w/ui.log" | head -1)
echo "dashboard: $url"
druzhe --json run "write a short story at $base/editor/, add the topics rust, browsers and agents, then publish it" \
  --flow editor-demo --record >"$w/run.jsonl" 2>&1 &
run=$!
sleep "${SHOT_AT_S:-8}"
# The dashboard (dark) while Publish now waits for you: the live run, then the approval.
shot() { # <out> <query> <w> <h>
  "$CHROME_PATH" --headless=new --no-sandbox --disable-gpu --hide-scrollbars --force-dark-mode \
    --force-device-scale-factor=2 --window-size="$3,$4" --virtual-time-budget=4000 \
    --screenshot="$1" "${url%%#*}$2#${url#*#}" >/dev/null 2>&1 || true
}
shot "$w/dashboard.png" "" 1280 800
[ -n "${NO_CONFIRM_SHOT:-}" ] || shot "$w/confirm.png" "?page=confirm" 1100 760
wait "$run" || true
tail -3 "$w/run.jsonl"
# dashboard.png: the live run held on Publish now, at 1x GitHub width x2.
magick "$w/dashboard.png" -resize 1760x "${OUT:-docs/img}/dashboard.png"
# demo.gif: the recorder's frames up to a few seconds into the hold, then the dashboard's
# approval card for that click (the recorder sees only the page).
gif=$(ls "$w"/d/recordings/*.gif | head -1)
mkdir -p "$w/fr"
magick "$gif" -coalesce "$w/fr/f-%03d.png"
n=$(ls "$w/fr" | wc -l)
hold=$(( ${GIF_FRAMES:-45} < n ? ${GIF_FRAMES:-45} : n ))
magick "$w/confirm.png" -crop 1760x720+430+140 +repage -resize 960x -background '#0C0D10' \
  -gravity center -extent 960x448 "$w/card.png"
magick -delay 16 -loop 0 $(ls "$w"/fr/f-*.png | head -n "$hold") -delay 400 "$w/card.png" \
  -layers optimize "${OUT:-docs/img}/demo.gif"
ls -la "${OUT:-docs/img}/dashboard.png" "${OUT:-docs/img}/demo.gif"
