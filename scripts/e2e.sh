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

# Live tests (crates mark them #[ignore]; they read CHROME_PATH and FIXTURE_BASE_URL), then
# again with every page under test in a background tab (another tab in front, as when the
# user works there): Druzhe must work the same unseen.
cargo test --locked --workspace -- --ignored
echo "→ live tests again in background tabs"
BAGENT_TEST_BACKGROUND=1 cargo test --locked --workspace -- --ignored

# ---- bagent CLI scenarios (added by later tasks) ---------------------------------------
# One block per scenario: run the CLI against "$FIXTURE_BASE_URL/<site>/" and assert the
# outcome (confirmation page, published URL, captcha handover, banner dismissed).
#
# Learn -> replay -> heal with the `script` provider (no API key): `druzhe run` learns flow
# ats-cli on ats/, replays it with 0 LLM calls, then replays it on ats-v2/ (new ids and
# labels), where the stored locator fails and the step heals. The form URL is the `form`
# var, so the same flow runs on both pages.
cargo build --locked -q -p bagent
# The build folder may be shared across worktrees or set by CARGO_TARGET_DIR: ask cargo.
target_dir="$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
bagent="$target_dir/debug/druzhe"
# Short: the daemon socket lives under it and must fit in sun_path.
c=$(mktemp -d /tmp/bgc.XXXXXX)
"$CHROME_PATH" --headless=new --no-sandbox --disable-gpu --no-first-run \
  --remote-debugging-port=0 --user-data-dir="$c/profile" about:blank >/dev/null 2>&1 &
cli_chrome=$!
cli_cleanup() {
  "$bagent" stop >/dev/null 2>&1 || true
  kill "$cli_chrome" 2>/dev/null || true
  wait "$cli_chrome" 2>/dev/null || true
  rm -rf "$c"
}
trap 'cli_cleanup; kill "$server" 2>/dev/null || true' EXIT
for _ in $(seq 100); do [ -s "$c/profile/DevToolsActivePort" ] && break; sleep 0.1; done
[ -s "$c/profile/DevToolsActivePort" ] || { echo "e2e.sh: Chrome did not open a debug port" >&2; exit 1; }
mkdir -p "$c/c" "$c/d" "$c/r"
export BAGENT_CONFIG_DIR="$c/c" BAGENT_DATA_DIR="$c/d" BAGENT_RUNTIME_DIR="$c/r"
cat >"$c/c/config.toml" <<EOF
[chrome]
mode = "direct"
user_data_dir = "$c/profile"
overlay = false
[providers.fake]
kind = "script"
script = "$c/script.json"
[tiers]
top = "fake/claude-opus-5-5"
cheap = "fake/claude-haiku-5-5"
EOF
echo "first_name = { value = \"Ada\", origins = [\"$FIXTURE_BASE_URL\"] }" >"$c/c/profile.toml"
# Each run reads the script from the top. Learn uses replies 1-2. Heal asks the executor:
# 1 (a plan) and 2 (no "First Name" on ats-v2) fail on the cheap tier, 3 heals on top.
cat >"$c/script.json" <<'EOF'
[{"tool": "plan", "args": {"steps": ["Fill the first name"]}},
 {"tool": "fill", "args": {"ref": "@First Name", "value": "{{profile.first_name}}"}},
 {"tool": "fill", "args": {"ref": "@Given name", "value": "{{profile.first_name}}"}}]
EOF
cli_run() { # <site> <python assertion on d (the run summary)> <label>
  local url="$FIXTURE_BASE_URL/$1/"
  "$bagent" --json run "fill the first name at $url" --flow ats-cli --var "form=$url" \
    --no-overlay >"$c/out.jsonl" || true
  python3 - "$c/out.jsonl" "$2" "$3" <<'PY' || { cat "$c/out.jsonl" >&2; exit 1; }
import json, sys
last = json.loads(open(sys.argv[1]).read().strip().splitlines()[-1])
d = last.get("data") or {}
if not (last.get("success") and eval(sys.argv[2])):
    sys.exit(f"e2e.sh: {sys.argv[3]}: {last}")
PY
  echo "→ cli $3 ok"
}
cli_run ats 'd["status"] == "done" and d["flow_action"] == "saved" and d["llm_calls"] == 2' learn
cli_run ats 'd["status"] == "done" and d["replayed"] and d["llm_calls"] == 0' replay
cli_run ats-v2 'd["status"] == "done" and d["replayed"] and d["llm_calls"] > 0' "heal on ats-v2"
cli_cleanup
trap 'kill "$server" 2>/dev/null || true' EXIT
unset BAGENT_CONFIG_DIR BAGENT_DATA_DIR BAGENT_RUNTIME_DIR
# ---- end bagent CLI scenarios ----------------------------------------------------------

# ---- learned approvals (ADR 0013) --------------------------------------------------------
# Publishing twice on the editor: "Publish" (opens a preview) runs unasked because it sends
# nothing (ADR 0014), and "Publish now" asks when it POSTs the story, both times; the second
# time it says what it sent. A stub dialog approves and logs each question.
l=$(mktemp -d /tmp/bgl.XXXXXX)
mkdir -p "$l/c" "$l/d" "$l/r" "$l/bin"
for d in osascript zenity; do
  printf '#!/bin/sh\necho asked >>"%s/asked.log"\necho "button returned:Approve"\n' "$l" >"$l/bin/$d"
  chmod +x "$l/bin/$d"
done
"$CHROME_PATH" --headless=new --no-sandbox --disable-gpu --no-first-run \
  --remote-debugging-port=0 --user-data-dir="$l/profile" about:blank >/dev/null 2>&1 &
learn_chrome=$!
learn_cleanup() {
  "$bagent" stop >/dev/null 2>&1 || true
  kill "$learn_chrome" 2>/dev/null || true
  wait "$learn_chrome" 2>/dev/null || true
  rm -rf "$l"
}
trap 'learn_cleanup; kill "$server" 2>/dev/null || true' EXIT
for _ in $(seq 100); do [ -s "$l/profile/DevToolsActivePort" ] && break; sleep 0.1; done
printf '[chrome]\nmode = "direct"\nuser_data_dir = "%s/profile"\n' "$l" >"$l/c/config.toml"
publish() { # one publish on a fresh editor tab; prints how many questions it took
  : >"$l/asked.log"
  "$bagent" tab open "$FIXTURE_BASE_URL/editor/" >/dev/null
  "$bagent" act fill '#title' 'Hello' >/dev/null
  "$bagent" act type '#body' 'A short post.' >/dev/null
  "$bagent" act click '#publish' >/dev/null
  "$bagent" act click '#publish-now' >/dev/null
  wc -l <"$l/asked.log" | tr -d ' '
}
(
  export PATH="$l/bin:$PATH" BAGENT_CONFIG_DIR="$l/c" BAGENT_DATA_DIR="$l/d" BAGENT_RUNTIME_DIR="$l/r"
  first=$(publish); second=$(publish)
  [ "$first" = 1 ] && [ "$second" = 1 ] || { echo "e2e.sh: learned approvals asked $first then $second times (want 1 then 1)" >&2; exit 1; }
  "$bagent" --json learned list | grep -q '"kind":"commits"' || { echo "e2e.sh: Publish now was not learned as commits" >&2; exit 1; }
)
echo "→ learned approvals ok"
learn_cleanup
trap 'kill "$server" 2>/dev/null || true' EXIT
# ---- end learned approvals -------------------------------------------------------------

# ---- extension over native messaging (ADR 0010) ----------------------------------------
# The real Druzhe extension in Chrome: `druzhe setup` registers the host in the profile, the
# extension links with no pairing, actions land in the page,
# the agent works only in its own tabs (two, switching between them), a user tab is refused,
# and a restarted daemon is relinked with no clicks. Branded Chrome ignores --load-extension,
# so this needs Chrome for Testing or Chromium.
if "$CHROME_PATH" --version | grep -q "^Google Chrome [0-9]"; then
  echo "→ extension: skipped (branded Chrome cannot --load-extension; unset CHROME_PATH)"
else
  npm --prefix extension ci --silent && npm --prefix extension run build --silent >/dev/null
  x=$(mktemp -d /tmp/bgx.XXXXXX)
  mkdir -p "$x/c" "$x/d" "$x/r"
  # Chrome starts the native host itself; macOS privacy blocks it from launching a binary
  # under ~/Documents (dyld hangs opening it), so the host runs from a copy here.
  cp "$bagent" "$x/druzhe"
  bagent="$x/druzhe"
  printf '[chrome]\nmode = "extension"\n' >"$x/c/config.toml"
  export BAGENT_CONFIG_DIR="$x/c" BAGENT_DATA_DIR="$x/d" BAGENT_RUNTIME_DIR="$x/r"
  "$bagent" setup --user-data-dir "$x/profile" >/dev/null
  "$CHROME_PATH" --headless=new --no-first-run --user-data-dir="$x/profile" \
    --load-extension="$PWD/extension/dist" "$FIXTURE_BASE_URL/ats/" >/dev/null 2>&1 &
  ext_chrome=$!
  ext_cleanup() {
    "$bagent" stop >/dev/null 2>&1 || true
    kill "$ext_chrome" 2>/dev/null || true
    wait "$ext_chrome" 2>/dev/null || true
    rm -rf "$x"
  }
  trap 'ext_cleanup; kill "$server" 2>/dev/null || true' EXIT
  linked() { # waits up to 20 s for the extension link
    for _ in $(seq 40); do
      "$bagent" --json status 2>/dev/null | grep -q '"extension":{"connected":true' && return 0
      sleep 0.5
    done
    echo "e2e.sh: extension did not link" >&2
    return 1
  }
  "$bagent" daemon >/dev/null 2>&1 &
  linked
  # The fixture tab Chrome opened is the user's: refused until attached or Any tab is on.
  user_tab=$("$bagent" --json tabs | python3 -c 'import json,sys; print(next(t["id"] for t in json.load(sys.stdin)["data"]["tabs"] if "/ats/" in t["url"]))')
  ! "$bagent" tab switch "$user_tab" 2>/dev/null || { echo "e2e.sh: a user tab was used without permission" >&2; exit 1; }
  # Own tabs: open two in the Druzhe group, act in each, switch back, close one.
  "$bagent" tab open "$FIXTURE_BASE_URL/ats/" >/dev/null
  "$bagent" act fill '#first_name' Ada >/dev/null
  "$bagent" tab open "$FIXTURE_BASE_URL/editor/" >/dev/null
  "$bagent" snapshot | grep -q 'textbox' || { echo "e2e.sh: editor tab has no snapshot" >&2; exit 1; }
  agent_tabs=$("$bagent" --json tabs | python3 -c 'import json,sys; print(" ".join(str(t["id"]) for t in json.load(sys.stdin)["data"]["tabs"] if t.get("owner") == "agent"))')
  set -- $agent_tabs
  [ $# -eq 2 ] || { echo "e2e.sh: expected 2 agent tabs, got '$agent_tabs'" >&2; exit 1; }
  "$bagent" tab switch "$1" >/dev/null
  "$bagent" snapshot | grep -q 'textbox "First Name \*".*: Ada' || { echo "e2e.sh: switching back lost the tab state" >&2; exit 1; }
  "$bagent" tab close "$2" >/dev/null
  ! "$bagent" tab close "$user_tab" 2>/dev/null || { echo "e2e.sh: closed a user tab" >&2; exit 1; }
  "$bagent" stop >/dev/null
  "$bagent" daemon >/dev/null 2>&1 &
  linked
  echo "→ extension ok"
  ext_cleanup
  trap 'kill "$server" 2>/dev/null || true' EXIT
  unset BAGENT_CONFIG_DIR BAGENT_DATA_DIR BAGENT_RUNTIME_DIR
fi
# ---- end extension ---------------------------------------------------------------------

# ---- host mode (opt-in: HOST_E2E=1; spends Claude subscription tokens) -------------------
# A real host: headless `claude -p` (haiku) with only `druzhe mcp` (from PATH, so run
# `cargo install --path crates/cli --locked` first). Run 1 fills ats/ with profile
# placeholders, saves the flow and clicks Submit, which must be DENIED: elicitation is not
# answered headless and the native dialog is a stub on PATH that always says Deny (it never
# approves). Run 2 only calls flow_run with a new var. Token usage -> docs/bench/<date>-host.md.
if [ "${HOST_E2E:-0}" = 1 ]; then
  command -v claude >/dev/null || { echo "e2e.sh: HOST_E2E needs the claude CLI" >&2; exit 1; }
  command -v druzhe >/dev/null || { echo "e2e.sh: HOST_E2E needs druzhe on PATH" >&2; exit 1; }
  # Short: the daemon socket lives under it and must fit in sun_path.
  h=$(mktemp -d /tmp/bgh.XXXXXX)
  "$CHROME_PATH" --headless=new --no-sandbox --disable-gpu --no-first-run \
    --remote-debugging-port=0 --user-data-dir="$h/profile" about:blank >/dev/null 2>&1 &
  chrome=$!
  trap 'kill "$server" "$chrome" 2>/dev/null || true; wait "$chrome" 2>/dev/null || true; rm -rf "$h"' EXIT
  for _ in $(seq 100); do [ -s "$h/profile/DevToolsActivePort" ] && break; sleep 0.1; done
  [ -s "$h/profile/DevToolsActivePort" ] || { echo "e2e.sh: Chrome did not open a debug port" >&2; exit 1; }

  mkdir -p "$h/c" "$h/d" "$h/r" "$h/bin" "$h/work"
  cat >"$h/c/config.toml" <<EOF
[chrome]
mode = "direct"
user_data_dir = "$h/profile"
overlay = false
[guard]
confirm_timeout_secs = 20
EOF
  # Bound to the fixture origin; an unbound key would need its own approval per site.
  o="origins = [\"$FIXTURE_BASE_URL\"]"
  cat >"$h/c/profile.toml" <<EOF
first_name = { value = "Ada", $o }
last_name = { value = "Lovelace", $o }
email = { value = "ada@example.com", $o }
phone = { value = "+44 20 7946 0000", $o }
EOF
  # Test-only auto-deny: stands in for the macOS/Linux confirm dialog and logs each ask.
  for d in osascript zenity; do
    printf '#!/bin/sh\necho asked >>"%s/denied.log"\necho "button returned:Deny"\nexit 1\n' "$h" >"$h/bin/$d"
    chmod +x "$h/bin/$d"
  done
  cat >"$h/mcp.json" <<EOF
{"mcpServers": {"druzhe": {"command": "$(command -v druzhe)", "args": ["mcp"], "env": {
  "PATH": "$h/bin:$PATH", "BAGENT_CONFIG_DIR": "$h/c", "BAGENT_DATA_DIR": "$h/d",
  "BAGENT_RUNTIME_DIR": "$h/r", "BAGENT_FETCHIRA": "bagent-no-such-fetchira"}}}}
EOF
  # Only our MCP tools: no built-ins, no user settings or hooks (cwd is an empty dir).
  host() {
    (cd "$h/work" && claude -p "$1" --model haiku --output-format json \
      --mcp-config "$h/mcp.json" --strict-mcp-config --setting-sources project \
      --tools "" --allowedTools 'mcp__druzhe__*' --no-session-persistence)
  }
  ats="$FIXTURE_BASE_URL/ats/"
  echo "→ host run 1: record ats/ and try to submit"
  host "Use only the druzhe tools. Open $ats, take a snapshot, then fill these fields with \
these exact literal values (they are placeholders druzhe resolves, type them as written): \
First Name = {{profile.first_name}}, Last Name = {{profile.last_name}}, \
Email = {{profile.email}}, Phone = {{profile.phone}}. Fill 'Why do you want to work at Acme \
Robotics?' with: I build reliable robots. Then call flow_save with name \"ats-apply\" and \
vars {\"why\": \"I build reliable robots.\"}. Then click 'Submit Application' once. It may be \
denied by the user; if so, stop and say DENIED." >"$h/run1.json"
  grep -q asked "$h/denied.log" 2>/dev/null || { echo "e2e.sh: submit was never confirmed" >&2; cat "$h/run1.json" >&2; exit 1; }
  grep -qE '"action":"click".*"decision":"denied"' "$h/d/audit.jsonl" || { echo "e2e.sh: the submit click was not denied" >&2; exit 1; }
  ! grep -qE '"value":"\{\{profile.*"decision":"denied"' "$h/d/audit.jsonl" || { echo "e2e.sh: a profile fill was refused" >&2; exit 1; }

  echo "→ host run 2: flow_run with a new var"
  host "Call the druzhe flow_run tool once with name \"ats-apply\" and vars \
{\"why\": \"Robots are my passion.\"}. Do not call any other tool. Reply with the outcome \
field only." >"$h/run2.json"
  grep -qi done "$h/run2.json" || { echo "e2e.sh: replay did not finish" >&2; cat "$h/run2.json" >&2; exit 1; }
  grep -qE '"task_id":"flow:ats-apply".*"value":"Robots are my passion\."' "$h/d/audit.jsonl" \
    || { echo "e2e.sh: the replay did not fill the new var" >&2; exit 1; }

  mkdir -p docs/bench
  out="docs/bench/$(date +%F)-host.md"
  python3 - "$h/run1.json" "$h/run2.json" "$out" <<'PY'
import json, sys
rows = []
for name, path in (("record + denied submit", sys.argv[1]), ("flow_run replay", sys.argv[2])):
    r = json.load(open(path))
    u = r.get("usage", {})
    rows.append(f"| {name} | {r.get('num_turns')} | {u.get('input_tokens', 0)} | "
                f"{u.get('output_tokens', 0)} | {u.get('cache_read_input_tokens', 0)} | "
                f"{u.get('cache_creation_input_tokens', 0)} | {r.get('total_cost_usd', 0):.4f} | "
                f"{r.get('duration_ms', 0) / 1000:.1f} |")
open(sys.argv[3], "w").write(
    "# Host-mode bench (fixtures)\n\nWritten by `HOST_E2E=1 scripts/e2e.sh`: headless "
    "`claude -p --model haiku` with only `druzhe mcp`. Usage is from `--output-format json`; "
    "`$` is the API-equivalent cost Claude Code reports. Run 1 fills ats/ with "
    "`{{profile.*}}` placeholders, saves flow `ats-apply` and clicks Submit, which the guard "
    "denies (test stub dialog). Run 2 only calls `flow_run` with a new var: bagent replays "
    "with 0 LLM calls, so its cost is the host reading one tool result.\n\n"
    "| run | turns | input | output | cache read | cache write | $ | wall s |\n"
    "|---|---|---|---|---|---|---|---|\n" + "\n".join(rows) + "\n")
PY
  echo "→ host e2e ok: $out"
fi
# ---- end host mode ---------------------------------------------------------------------

echo "e2e: ok"
