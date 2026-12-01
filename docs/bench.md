# Bench

How we measure what a task costs with browser-agent, and how it compares with Claude in Chrome.
Each `bagent bench` run writes `docs/bench/<date>.md` and `<date>.json`; this page explains the
method and keeps the manual comparison.

## Method

1. Write the tasks file:

   ```toml
   runs = 3                      # per task unless the task sets its own

   [[task]]
   name = "ats-apply"
   task = "fill the application at ${FIXTURE_BASE_URL}/ats/ using my profile"
   vars = {}                     # --var k=v for the run
   allow = []                    # origin allowlist; empty means config default
   # runs = 5
   ```

   `${VAR}` is read from the environment of the `bagent bench` process.

2. Run `bagent bench tasks.toml` (`--out <dir>` to write elsewhere). For each task, bench deletes
   the flow `bench-<name>`. Run 1 then learns the task with the models and saves that flow.
   Runs 2..N replay it. Each run goes through the daemon exactly like `bagent run`.
3. Each run records these columns:
   - llm calls
   - input tokens (uncached), output tokens, cache read tokens, cache write tokens
   - `$`, from the pricing table in `crates/llm/src/pricing.rs` (unknown models count $0)
   - wall time, measured in the CLI and including confirmations
   - success, meaning the agent's status is `done`
4. Host mode (bagent as an MCP server in Claude, Codex, ChatGPT or Gemini) is billed by the host.
   The cost we add is the tool output the host model reads, estimated as characters / 4. This
   column says `n/a` until bench can call the MCP tools path.

Keep the environment the same between runs: the same Chrome profile, the same models (`[tiers]`
or `--tier-*`), and a confirm path that answers quickly. An irreversible step waits for the human,
and that wait counts as wall time.

## Results

Paste the summary of each `docs/bench/<date>.md` here, newest first.

| date | task | learn: calls / tokens / $ / s | replay (mean): calls / tokens / $ / s | notes |
|---|---|---|---|---|
| | | | | |

## Claude in Chrome (measured manually)

Run the same tasks by hand in Claude in Chrome so the numbers can be compared.

1. Use the same Chrome profile and the same start page, and write the same task text in the
   Claude in Chrome side panel. Begin each run from a new conversation.
2. Before and after each run, write down the usage:
   - On a Console/API key plan: console.anthropic.com → Usage, filtered to the time of the run.
     Note the input, output and cache tokens, and the cost.
   - On a claude.ai plan: claude.ai → Settings → Usage. Note how much the usage meter moved; it
     shows no token counts. Also write down the model shown in the panel.
3. Time each run with a stopwatch, from sending the task until the panel says it is done.
   Count it a success only if the page ends in the same state that `bagent` reaches.
4. Repeat N times. Claude in Chrome has no replay, so each run costs about the same.

| date | task | model | run | input | output | cache | $ or % of plan | wall s | ok |
|---|---|---|---|---|---|---|---|---|---|
| | | | | | | | | | |
