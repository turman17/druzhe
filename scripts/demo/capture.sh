#!/usr/bin/env bash
# Films a real host run for the demo video: headless `claude -p --model sonnet` with only druzhe
# books a cabin on fixtures/sites/cabins in Chrome for Testing (1920×1080), and the result is
# the footage folder video/src/footage.ts describes, under .cache/demo/<run>/. Spends Claude
# subscription tokens. Fixtures only; every daemon, Chrome and server it starts is stopped.
#
#   scripts/demo/capture.sh            # then: DEMO_FOOTAGE=.cache/demo/<run> npm --prefix video run render
#
# Needs: claude, druzhe (cargo install --path crates/cli --locked), node >= 22, python3,
# extension/dist (npm --prefix extension run build), Chrome (CHROME_PATH, else Chrome for Testing
# from scripts/e2e.sh in .cache/).
set -euo pipefail
cd "$(dirname "$0")/../.."
for c in claude druzhe node python3; do
  command -v "$c" >/dev/null || { echo "capture.sh: $c is not on PATH" >&2; exit 1; }
done
[ -f extension/dist/sidepanel.js ] || { echo "capture.sh: build extension/dist first" >&2; exit 1; }
exec node scripts/demo/capture.mjs "$@"
