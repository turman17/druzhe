# Bench results

Method and the Claude in Chrome comparison: [../bench.md](../bench.md). One file per run:

- `<date>.md` / `.json`: standalone `bagent bench` on the fixture sites with the `script`
  provider (canned tool calls from `fixtures/*.json`, so tokens and $ are 0; llm calls and wall
  time are real).
- `<date>-host.md`: host mode with a real host, written by `HOST_E2E=1 scripts/e2e.sh`.
- `<date>-h2.md`: the real-site run with the user ([../h2-checklist.md](../h2-checklist.md)).

## Rerun the fixture bench

The script provider restarts its replies on every run, so each task file gets its own daemon
and script. With Chrome for Testing in `.cache/chrome` (`scripts/e2e.sh` installs it):

```sh
python3 -m http.server 8765 --bind 127.0.0.1 --directory fixtures/sites &
export FIXTURE_BASE_URL=http://127.0.0.1:8765
h=$(mktemp -d /tmp/bgb.XXXXXX)   # short: the daemon socket lives here
"$CHROME_PATH" --headless=new --remote-debugging-port=0 --user-data-dir="$h/profile" about:blank &
export BAGENT_CONFIG_DIR=$h/c BAGENT_DATA_DIR=$h/d BAGENT_RUNTIME_DIR=$h/r
mkdir -p "$h/c"
o="origins = [\"$FIXTURE_BASE_URL\"]"
printf 'first_name = { value = "Ada", %s }\nlast_name = { value = "Lovelace", %s }\nemail = { value = "ada@example.com", %s }\nphone = { value = "+44 20 7946 0000", %s }\n' "$o" "$o" "$o" "$o" >"$h/c/profile.toml"
for t in ats editor; do
  printf '[chrome]\nmode = "direct"\nuser_data_dir = "%s"\n[providers.fake]\nkind = "script"\nscript = "%s"\n[tiers]\ntop = "fake/claude-opus-5-5"\ncheap = "fake/claude-haiku-5-5"\n' \
    "$h/profile" "$PWD/docs/bench/fixtures/$t.json" >"$h/c/config.toml"
  bagent stop 2>/dev/null; bagent bench "docs/bench/fixtures/$t.toml"
done
bagent stop
```

Each `bagent bench` writes its own report (`<date>.md`, then `<date>-2.md`); the committed
`2026-12-02.md` joins the two tables.

## Bench matrix (hosts × tasks)

`scripts/bench_hosts.py` runs `fixtures/bench/tasks.json` through real hosts that have only
bagent as their tool and writes `<date>-matrix.md` / `.json`: per task × host × run, pass/fail
(the task's `check`), turns, tokens, $, wall time, host tool calls and bagent actions.

```sh
scripts/bench_hosts.py --hosts claude-haiku,codex,gemini --tasks shop-search --runs 1
scripts/bench_hosts.py --dry-run     # print each host command, run nothing
```

- Fixtures come from `scripts/fixture_server.py` (static `fixtures/sites`; every POST gets 200
  `{}` and is logged, so `check.posts` can count them).
- Each (host, task) gets its own bagent dirs under `/tmp/bgm.*`, shared by its runs, so run 2
  can replay the flow run 1 saved. Each run gets a fresh headless Chrome for Testing in direct
  mode and a confirm stub that always denies (as in `HOST_E2E=1 scripts/e2e.sh`).
- `claude-<model>`: `claude -p --output-format stream-json --strict-mcp-config --tools ""`.
- `codex[:model]`: `codex --no-daemon exec --json --ignore-user-config`, bagent via `-c
  mcp_servers.bagent.*`; the model defaults to the one in `~/.codex/config.toml`.
- `gemini[:model]`: `agy -p --output-format json` (Antigravity CLI). `gemini` 0.43 now refuses
  individual accounts (`IneligibleTierError`). agy reads MCP servers only from
  `~/.gemini/config/mcp_config.json`, so it runs with its own HOME, linked to the real login.
  It runs as a project custom agent (`--agent bagent-only`, written into its cwd) with
  `excludeDefaultComponents: true` and `inheritMcp: true`: that drops the built-in tools (files,
  shell, web search, subagents) and leaves `call_mcp_tool`, `list_resources`, `read_resource`
  and `manage_task`.
- `cic[:model]` (default sonnet): the Claude in Chrome baseline, `claude -p --chrome
  --strict-mcp-config` with an empty MCP config and `--allowedTools 'mcp__claude-in-chrome__*'`.
  It drives the user's real Chrome (the extension must be connected); the prompt asks it to
  close its tabs, and it does (`tabs_close_mcp`).
- `$`: Claude Code's own figure; codex and gemini are priced from a copy of
  `crates/llm/src/pricing.rs`, and show – when the model isn't listed.
- `check.denied: true` (editor-publish) needs at least one ask that the stub denied in that run;
  `denied` in the .json is per run. Hosts that answer bagent's MCP elicitation themselves never
  reach the stub: `codex exec` declines it at once, so a codex denial shows `denied: 0` and only
  the audit has it (`"decision":"denied"`).
- Every run's raw host output (`stdout.txt`, `stderr.txt`, `argv.json`), its slice of the
  bagent `audit.jsonl` and its POST log go to `.cache/bench/<date>/<host>/<task>-<run>/`
  (gitignored); the .json row links it as `artifacts`.
