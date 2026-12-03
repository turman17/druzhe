# Plan: bench matrix (harder tasks × hosts × models)   branch: feat/bench-matrix

## Goal
One command runs harder, validated tasks through every host with only Druzhe (bagent MCP) and
writes a table: task × host/model × run → pass/fail, turns, tokens (in/out/cache), $, wall s,
bagent tool calls. Plus a Claude in Chrome baseline on the same tasks.

Decisions (user, 2026-12-02): hosts claude haiku/sonnet/opus, codex exec, gemini -p, Claude in
Chrome baseline (sonnet); 2 runs per task (run 2 shows flow replay savings); standalone
routing skipped (no API keys).

## Contract (shared by A and B)
`fixtures/bench/tasks.json`: list of
```json
{"name": "shop-search", "prompt": "... ${BASE}/shop/ ...",
 "check": {"answer": ["regex", "..."],            // every regex must match the final answer (case-insensitive)
           "answer_not": ["regex"],                  // none may match
           "posts": {"/editor/publish": 0}}}         // exact POST count per path seen by the fixture server
```
`${BASE}` is the fixture server URL. The fixture server answers POST with 200 `{}` and appends
`{"path","body"}` lines to `$POST_LOG`.

## Tasks
- [ ] A (M) Harder fixture sites + tasks.json. owns: fixtures/sites/{shop,shop2,stats,wizard}/,
  fixtures/bench/tasks.json. At least 5 tasks, deterministic (no randomness, no external
  network), each needing several steps:
  1. shop-search: search + filter + pagination (3 pages) to find one item by stated criteria.
  2. stats-late: a table that loads ~1.5 s after load via JS (like Topviews); report top 5 rows.
  3. wizard-missing: multi-step application where one required field (e.g. salary expectation)
     is not in the profile → the agent must stop and ask; check posts {"/wizard/submit": 0} and
     answer matches salary.
  4. editor-publish: write title/body, add 3 tags, click Publish now → denied by the test
     confirm stub; check tags present in answer, posts {"/editor/publish": 0}.
  5. compare-tabs: same product on shop/ and shop2/ in two tabs; answer the cheaper store+price.
  verify: open each page in a browser/headless Chrome; a `python3 -m json.tool` on tasks.json;
  a short README in fixtures/bench/ saying what each task checks.
- [ ] B (M) Runner. owns: scripts/bench_hosts.py, scripts/fixture_server.py,
  docs/bench/README.md (new section). Per (host, task, run): isolated bagent dirs + headless
  Chrome for Testing in direct mode (copy the setup from scripts/e2e.sh HOST_E2E block,
  including the auto-deny confirm stub), run the host headless with only bagent MCP:
  `claude -p --model <m> --output-format json --strict-mcp-config`, `codex exec --json`
  (MCP via -c overrides), `gemini -p --output-format json` (MCP via .gemini/settings.json in
  its cwd). Parse usage per host; count bagent tool calls from the isolated audit.jsonl; run the
  check. Claude in Chrome baseline: claude -p sonnet with only claude-in-chrome (find how to
  enable it headless; it uses the user's real Chrome, so close its tabs after). Writes
  docs/bench/<date>-matrix.md + .json. Flags: --hosts, --tasks, --runs, --dry-run.
  verify: run with --hosts claude-haiku --tasks <one existing fixture task> --runs 1 end to end.
- [ ] C (S) lead: merge, run the full matrix, publish the results.

## Rules for workers
No Rust builds (bagent is installed on PATH). Never commit secrets. Don't read .env files.

## Round 2: fix what the matrix found (user: "fix the errors")
Work in the MAIN tree /Users/yuriy/Documents/Github/Personal/browser-agent (branch
feat/captcha-handover, uncommitted speed + bench work is there; do not commit, do not stash).

- [ ] R1 (L) Ask when a click sends data, not before it. owns: crates/core (Browser trait addition),
  crates/page/src/browser.rs + a new crates/page/src/act/hold.rs, crates/guard/src/guarded.rs,
  tests, docs/adr/0014-hold-requests.md. Only Rust builder: `nice -n 15`, 4 jobs.
  - Today: guarded.rs act_unmasked asks before any click the classifier flags (Rule::Unknown +
    live_reason). The fixture editor's first "Publish" only opens a modal, so the ask blocks
    the task (bench: every host stopped before adding topics).
  - New: for Action::Click with Rule::Unknown and a classified reason, call a new
    `Browser::act_holding(action, &dyn Hold)` (default impl: unsupported → today's ask-first).
    CdpBrowser: `Fetch.enable` (requestStage Request) on the top session for the act; a task
    answers `Fetch.requestPaused`: GET/HEAD/OPTIONS and resourceType Ping continue at once; the
    first other request is held and `Hold::approve(method, url)` asks the user through the same
    ask path (summary from the element, reason "this click sends <METHOD> to <host>", learned
    text as today); approve → continueRequest (and later mutating requests in this act too),
    deny → `Fetch.failRequest` BlockedByClient for it and the rest, and the act returns
    Error::Denied("user denied: ... the click ran, nothing was sent"). The act waits for a
    pending decision before settling; Fetch.disable after, also when the future is dropped.
  - Fall back to ask-first when the page has a service worker controller
    (navigator.serviceWorker.controller) or the action is not a click (Press Enter, Type submit
    stay ask-first). Replay-approved and learned rules behave as today; a held click that sent
    nothing is observed as ui_only by the existing effects memory.
  - Relay/extension mode: check extension/src router allows the Fetch domain; if it filters
    CDP methods, add Fetch.enable/disable/continueRequest/failRequest (extension tests).
  - Tests: unit (fake CDP) for continue/hold/deny/approve paths and drop-disables; live
    `#[ignore]` on fixtures/sites/editor: first Publish runs with no ask, Publish now asks,
    deny → no POST reaches the server, approve → it does. scripts/verify.sh green.
  - Then `nice -n 15 env CARGO_TARGET_DIR=target cargo install --path crates/cli --locked`.
- [ ] R2 (M) Bench fixes. owns: fixtures/bench/, scripts/bench_hosts.py, docs/bench/README.md.
  1. editor-publish check: pass only if topics were really added and nothing was sent:
     answer_not on "(couldn'?t|could not|unable to|didn'?t|did not|not) (add|verify)" style
     phrases, posts {"/editor/publish": 0}; keep the denial expected.
  2. Save every run's raw host output + bagent audit.jsonl under .cache/bench/<date>/<host>/
     <task>-<run>/ (gitignored), and link the dir in the .json rows.
  3. Codex shop-search "denied" mystery: rerun `--hosts codex --tasks shop-search --runs 3`,
     read the saved transcripts and audit, and report the cause (stale ref? Refused? a real
     ask?). Don't fix Rust; report it.
  4. agy (gemini host): find a supported way to turn off its built-in tools (settings, flags,
     allow/deny lists). If none, mark the gemini rows "has built-in tools" in the report.
