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
