#!/usr/bin/env bash
# E2E tests: serves fixtures/sites on a random local port, finds a Chrome, then runs the
# live (#[ignore]) tests. Needs python3, plus node/npx when CHROME_PATH is not set.
set -euo pipefail
cd "$(dirname "$0")/.."

# Chrome: CHROME_PATH if set, else Chrome for Testing cached in .cache/ (ignored by git).
if [ -z "${CHROME_PATH:-}" ]; then
  mkdir -p .cache && echo '*' > .cache/.gitignore
  echo "→ installing Chrome for Testing into .cache/chrome"
  CHROME_PATH=$(npx --yes @puppeteer/browsers install chrome@stable --path "$PWD/.cache/chrome" | tail -n1 | cut -d' ' -f2-)
fi
[ -x "$CHROME_PATH" ] || { echo "e2e.sh: no Chrome at '$CHROME_PATH'" >&2; exit 1; }
export CHROME_PATH
echo "→ chrome: $CHROME_PATH"

# Fixture server on a free port, stopped on any exit.
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$port" --bind 127.0.0.1 --directory fixtures/sites >/dev/null 2>&1 &
server=$!
trap 'kill "$server" 2>/dev/null || true' EXIT
export FIXTURE_BASE_URL="http://127.0.0.1:$port"
for _ in $(seq 50); do curl -fs "$FIXTURE_BASE_URL/" >/dev/null && break; sleep 0.1; done
echo "→ fixtures: $FIXTURE_BASE_URL"

# Smoke: every site is served and renders in headless Chrome.
for site in ats ats-v2 editor captcha covered; do
  dom=$("$CHROME_PATH" --headless=new --no-sandbox --disable-gpu --dump-dom "$FIXTURE_BASE_URL/$site/" 2>/dev/null)
  grep -qE '<(h1|main)' <<<"$dom" || { echo "e2e.sh: $site/ did not render" >&2; exit 1; }
done
echo "→ fixture smoke ok"

# Live tests (crates mark them #[ignore]; they read CHROME_PATH and FIXTURE_BASE_URL).
cargo test --locked --workspace -- --ignored

# ---- bagent CLI scenarios (added by later tasks) ---------------------------------------
# One block per scenario: run the CLI against "$FIXTURE_BASE_URL/<site>/" and assert the
# outcome (confirmation page, published URL, captcha handover, banner dismissed).
# ---- end bagent CLI scenarios ----------------------------------------------------------

echo "e2e: ok"
