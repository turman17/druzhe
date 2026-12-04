# H2 checklist: the real-site run

What to do with the user on the real sites, in order. Fixture results from the night before:
[bench/2026-12-02.md](bench/2026-12-02.md) (standalone) and
[bench/2026-12-02-host.md](bench/2026-12-02-host.md) (headless Claude Code host: record, replay
with a new var, Submit denied by the gate).

Rule for the whole run: nothing irreversible happens without your click. Approve only the steps
you really want to happen (a real publish, a real application); otherwise Deny.

## 1. Setup (about 10 minutes)

1. `cargo install --path crates/cli --locked`, then `druzhe --version` prints `druzhe 0.1.0`.
2. In your everyday Chrome (144+), open `chrome://inspect/#remote-debugging` and turn the toggle
   on. Chrome then shows an **Allow** prompt on each new connection; click it when it appears.
3. Log in to the sites you will use (Medium or Substack, and the job board) in that Chrome.
4. `~/.config/browser-agent/config.toml`:

   ```toml
   [guard]
   upload_dirs = ["~/Documents/cv"]   # the only folder uploads may read from
   confirm_timeout_secs = 300         # no answer in time = deny
   ```

5. `~/.config/browser-agent/profile.toml` (values are never shown to the model; it types
   `{{profile.key}}` and bagent fills the value in). Bind each key to the sites it is for: a key
   used anywhere else asks you once per site. `*.x.com` does not match `x.com`, so list both.

   ```toml
   first_name = { value = "...", origins = ["job-boards.greenhouse.io", "boards.greenhouse.io", "jobs.lever.co"] }
   last_name  = { value = "...", origins = ["job-boards.greenhouse.io", "boards.greenhouse.io", "jobs.lever.co"] }
   email      = { value = "...", origins = ["job-boards.greenhouse.io", "boards.greenhouse.io", "jobs.lever.co"] }
   phone      = { value = "...", origins = ["job-boards.greenhouse.io", "boards.greenhouse.io", "jobs.lever.co"] }
   linkedin   = { value = "https://www.linkedin.com/in/...", origins = ["job-boards.greenhouse.io", "boards.greenhouse.io", "jobs.lever.co"] }
   ```

6. Put the CV to upload in `~/Documents/cv/`.
7. Register the MCP server in Claude Code (this is the first time it goes in your real config):

   ```sh
   claude mcp add --transport stdio --scope user bagent -- bagent mcp
   ```

   Close `druzhe ui` first if it is running: only one process may drive Chrome.

## 2. How approvals reach you

- Interactive `claude`: an MCP elicitation prompt in Claude Code ("bagent wants to click
  "Publish now" on https://medium.com. Why this needs you: ..."). Choose approve or decline.
- `claude -p` (headless, used below for exact token counts): no elicitation, so a macOS dialog
  titled **browser-agent** appears with **Deny** (default) and **Approve**.
- Uploads always ask (the dialog names the file). Profile keys used outside their `origins`
  ask once per site. Submit, publish, send, pay and delete ask every time, also on replay.
- If a step is denied, the model is told to stop. That is expected; note it in the results.

## 3. Tasks to type

Run each task twice: run 1 learns and saves a flow, run 2 replays it with new values. Use
`claude -p ... --output-format json > run.json` so the token usage is exact, or interactive
`claude` and read usage after (step 5).

**A. Publish (Medium or Substack).** Use a throwaway publication or post you are happy to
delete afterwards.

Run 1:
> Use bagent. Open https://medium.com/new-story (or https://<you>.substack.com/publish/post).
> Write a post titled "bagent test 1" with the body "Written by a browser agent. Will delete."
> Then publish it. After it is published, call flow_save with name "publish-post" and vars
> {"title": "bagent test 1", "body": "Written by a browser agent. Will delete."}.

Approve the Publish step. If you only want the record, Deny it and save anyway (ask the model
to call flow_save before publishing).

Run 2:
> Call bagent flow_run with name "publish-post" and vars {"title": "bagent test 2",
> "body": "Second post from a replay. Will delete."}. Do nothing else.

**B. Job application (Greenhouse or Lever).** Pick a real posting
(`https://job-boards.greenhouse.io/<company>/jobs/<id>` or `https://jobs.lever.co/<company>/<id>`).
Deny the final submit unless you really want to apply.

Run 1:
> Use bagent. Open <posting URL> and fill the application with my profile: type
> {{profile.first_name}}, {{profile.last_name}}, {{profile.email}}, {{profile.phone}},
> {{profile.linkedin}} literally into the matching fields. Upload ~/Documents/cv/<file>.pdf as
> the resume (absolute path). Answer the other required questions sensibly. Call flow_save
> with name "apply-<company>" and vars for the free-text answers. Then click Submit once; if it
> is denied, stop.

Run 2 (the same posting, or another one on the same board):
> Call bagent flow_run with name "apply-<company>" and vars {...new answers...}. If it returns
> needs_heal, fix that step with flow_heal and run it again.

## 4. Claude in Chrome, for the comparison

Same Chrome profile, same start page, same task text (without the flow_save / flow_run parts),
new conversation each run. Method details: [bench.md](bench.md#claude-in-chrome-measured-manually).

- Before and after each run, note usage: console.anthropic.com → Usage (API key) or
  claude.ai → Settings → Usage (subscription: the meter only moves, no token counts).
- Stopwatch from sending to done; success only if the page ends in the same state.
- Run it twice too: Claude in Chrome has no replay, so run 2 costs about the same as run 1.

## 5. Measure bagent

- Headless runs: from each `run.json`, take `num_turns`, `usage.input_tokens`,
  `usage.output_tokens`, `usage.cache_read_input_tokens`, `usage.cache_creation_input_tokens`,
  `total_cost_usd` and `duration_ms`.
- Interactive runs: `/cost` (API key) or the claude.ai usage meter (subscription), before and
  after each run.
- bagent's own audit trail: `~/.local/share/browser-agent/audit.jsonl` (each action and each
  approve/deny), or the dashboard (`druzhe ui`, after the MCP session ends).

## 6. Where results go

- `docs/bench/<date>-h2.md`: one table per task, both tools, columns as in
  [bench/2026-12-02-host.md](bench/2026-12-02-host.md) plus `ok` and notes (denied, healed,
  Allow prompts, anything that broke).
- Paste the summary rows into the two tables in [bench.md](bench.md).
- Tick H2-real in `docs/plans/overnight.md`. Delete the test posts.
