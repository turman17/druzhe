#!/usr/bin/env bash
# Renders the README's static cards from docs/img/src/*.html in headless Chrome for Testing at 2x:
# druzhe.webp, bench.png, how-it-works.png, and sidepanel.png (the built side panel with a fake
# run). dashboard.png and demo.gif come from a real fixture run: docs/img/src/capture.sh.
# Needs magick and cwebp; CHROME_PATH, else the Chrome for Testing that scripts/e2e.sh caches.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
main=$(git worktree list | head -1 | cut -d' ' -f1)
if [ -z "${CHROME_PATH:-}" ]; then
  CHROME_PATH=$(ls -d "$main"/.cache/chrome/chrome/*/chrome-*/"Google Chrome for Testing.app"/Contents/MacOS/"Google Chrome for Testing" \
    "$main"/.cache/chrome/chrome/*/chrome-linux64/chrome 2>/dev/null | head -1 || true)
fi
if [ -z "$CHROME_PATH" ]; then
  mkdir -p .cache && echo '*' >.cache/.gitignore
  CHROME_PATH=$(npx --yes @puppeteer/browsers install chrome@stable --path "$PWD/.cache/chrome" | tail -n1 | cut -d' ' -f2-)
fi
src=docs/img/src
out=docs/img
w=$(mktemp -d)
trap 'kill "${server:-}" 2>/dev/null || true; rm -rf "$w"' EXIT

shot() { # <url> <out.png> <css width> <css height>
  "$CHROME_PATH" --headless=new --no-sandbox --disable-gpu --hide-scrollbars --no-first-run \
    --user-data-dir="$w/profile" --force-device-scale-factor=2 --window-size="$3,$4" \
    ${DARK:+--force-dark-mode} --virtual-time-budget=3000 --screenshot="$2" "$1" >/dev/null 2>&1
}

# Bench numbers come from the matrix JSON, so the card can't drift from docs/bench.
python3 - docs/bench/2026-12-03-v2-matrix.json "$src/bench.html" "$w/bench.html" <<'PY'
import json, sys
rows = json.load(open(sys.argv[1]))
def total(host, k): return sum(r[k] for r in rows if r["host"] == host)
ours, cic = "claude-sonnet", "cic"
hosts = [("claude-opus", "Claude Opus"), ("claude-sonnet", "Claude Sonnet"), ("claude-haiku", "Claude Haiku"),
         ("codex", "Codex"), ("gemini", "Gemini CLI"), ("cic", "Claude in Chrome")]
bars = []
for h, name in hosts:
    rs = [r for r in rows if r["host"] == h]
    ok = sum(r["passed"] for r in rs)
    cls = "bar them" if h == cic else "bar"
    bars.append(f'<div class="{cls}"><span class="host">{name}</span><span class="track">'
                + "".join(f'<i class="{"on" if r["passed"] else "off"}"></i>' for r in rs)
                + f'</span><span class="n"><b>{ok}</b>/{len(rs)}</span></div>')
v = {
    "FASTER": f'{total(cic, "wall_s") / total(ours, "wall_s"):.1f}',
    "CHEAPER": f'{round((1 - total(ours, "cost_usd") / total(cic, "cost_usd")) * 20) * 5}',  # nearest 5
    "CALLS_OURS": str(total(ours, "tool_calls")), "CALLS_CIC": str(total(cic, "tool_calls")),
    "POSTS_OURS": str(total(ours, "posts")), "POSTS_CIC": str(total(cic, "posts")),
    "WALL_OURS": f'{total(ours, "wall_s"):.0f}', "WALL_CIC": f'{total(cic, "wall_s"):.0f}',
    "COST_OURS": f'{total(ours, "cost_usd"):.2f}', "COST_CIC": f'{total(cic, "cost_usd"):.2f}',
    "RUNS": str(len([r for r in rows if r["host"] == ours])), "BARS": "\n".join(bars),
}
html = open(sys.argv[2]).read()
for k, s in v.items():
    html = html.replace("{{" + k + "}}", s)
open(sys.argv[3], "w").write(html)
PY
# Everything is served over http: fonts and module scripts don't load from file://.
mkdir -p "$w/site"
cp -R "$src/." "$w/site/"
cp "$w/bench.html" "$w/site/bench.html"
cp design/tokens.css "$w/site/"
# The side panel as built, with a fake service worker, in a frame at the side panel's width.
[ -f extension/dist/sidepanel.html ] || { npm --prefix extension ci && npm --prefix extension run build; }
mkdir -p "$w/site/panel"
cp -R extension/dist/. "$w/site/panel/"
cp "$src/sidepanel-fake.js" "$w/site/panel/fake.js"
cp "$src/sidepanel-frame.html" "$w/site/panel/frame.html"
sed -i.bak 's|<script src="sidepanel.js"|<script src="fake.js"></script><script src="sidepanel.js"|' "$w/site/panel/sidepanel.html"
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$port" --bind 127.0.0.1 --directory "$w/site" >/dev/null 2>&1 &
server=$!
base="http://127.0.0.1:$port"
for _ in $(seq 50); do curl -fs "$base/card.css" >/dev/null && break; sleep 0.1; done

shot "$base/hero.html" "$w/hero.png" 1280 640
cwebp -quiet -q 90 "$w/hero.png" -o "$out/druzhe.webp"
shot "$base/bench.html" "$w/bench.png" 1100 900
shot "$base/how-it-works.html" "$w/how.png" 1100 600
DARK=1 shot "$base/panel/frame.html" "$w/panel.png" 600 990

# Cards are taller than their content: trim to it, then put back the page margin (2x).
pad() { # <in> <margin px> <out>
  magick "$1" -trim +repage -bordercolor '#0B1514' -border "$2" -strip -define png:compression-level=9 "$3"
}
pad "$w/bench.png" 96 "$out/bench.png"
magick "$w/how.png" -strip -define png:compression-level=9 "$out/how-it-works.png"
pad "$w/panel.png" 48 "$out/sidepanel.png"
ls -la "$out"/druzhe.webp "$out"/bench.png "$out"/how-it-works.png "$out"/sidepanel.png
