#!/usr/bin/env bash
# Fast checks: lint, types, unit tests. Agents run this before saying done, and the
# agent-kit Stop hook runs it automatically. Keep it under ~60s; edit freely for this project.
set -uo pipefail
cd "$(dirname "$0")/.."
export CI=1
fail=0
ran=0
run() { ran=1; echo "→ $*"; "$@" || fail=1; }

if [ -f package.json ]; then
  pm=npm
  [ -f pnpm-lock.yaml ] && pm=pnpm
  [ -f yarn.lock ] && pm=yarn
  { [ -f bun.lock ] || [ -f bun.lockb ]; } && pm=bun
  scripts=$(node -p "Object.keys(require('./package.json').scripts||{}).join(' ')" 2>/dev/null)
  for s in lint typecheck test; do
    case " $scripts " in *" $s "*) run "$pm" run "$s" ;; esac
  done
fi

if [ -f pyproject.toml ] || [ -f requirements.txt ]; then
  py=""
  [ -f uv.lock ] && py="uv run"
  if grep -qs 'ruff' pyproject.toml && { [ -n "$py" ] || command -v ruff >/dev/null; }; then run $py ruff check .; fi
  if [ -d tests ] || [ -d test ]; then run $py pytest -q -x; fi
fi

[ -f go.mod ] && { run go vet ./...; run go test ./...; }
[ -f Cargo.toml ] && { run cargo fmt --check; run cargo clippy -q --all-targets -- -D warnings; run cargo test -q; }
for d in extension webui; do
  [ -f "$d/package.json" ] || continue
  [ -d "$d/node_modules" ] || [ ! -f "$d/package-lock.json" ] || npm --prefix "$d" ci --silent >/dev/null
  run npm --prefix "$d" test --silent
done
[ -f tools/gen_manifests.js ] && run node tools/gen_manifests.js --check
[ -f Package.swift ] && run swift test
[ -f pubspec.yaml ] && { run dart analyze; [ -d test ] && run flutter test; }

[ "$ran" = 1 ] || echo "verify.sh: no checks detected - edit scripts/verify.sh for this project" >&2
exit $fail
