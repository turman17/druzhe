//! `GET /api/overview`: tasks, tokens and $, approvals and what Druzhe saved, for a period.
//! Built from what Druzhe records (audit.jsonl, calls.jsonl, answers.jsonl, agent-runs.jsonl,
//! the flow store) and the agents' own usage (`crate::usage_logs`). A host task is the MCP
//! calls of one session with no gap over [`IDLE_MS`]. No prompt, assistant text or tool output
//! is read into it, except a task's title: the first 80 characters of the user's request.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use bagent_flow::FlowStore;
use bagent_guard::{AuditDecision, AuditEntry, ToolTiming};
use bagent_llm::Usage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::Paths;
use crate::usage_logs::{self, IDLE_MS, Roots, Segment, add};

/// One MCP tool call, as `calls.jsonl` keeps it: never its arguments or output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallLine {
    pub ts_ms: u64,
    /// The MCP server process: one host session.
    pub session: String,
    /// The host's MCP `clientInfo.name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    pub tool: String,
    pub duration_ms: u64,
    /// Characters the tool returned to the host: what its model read.
    pub out_chars: u64,
    pub ok: bool,
}

/// How long the user took to answer one confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerLine {
    pub ts_ms: u64,
    pub answer_ms: u64,
    pub approved: bool,
}

/// Appends `line` as JSON to `path`, which only the user may read.
pub fn append(path: &Path, line: &impl Serialize) -> Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts
        .open(path)
        .with_context(|| path.display().to_string())?;
    let mut b = serde_json::to_vec(line)?;
    b.push(b'\n');
    f.write_all(&b)?;
    Ok(())
}

/// A task still in progress if its last call was this recent (the side panel's quiet time).
const RUNNING_MS: u64 = crate::activity::HOST_QUIET.as_millis() as u64;
/// A log segment belongs to a task it overlaps give or take this much.
const MATCH_SLACK_MS: u64 = 2 * 60 * 1000;
/// Estimated tokens: what Druzhe sent, at about 4 characters a token.
const CHARS_PER_TOKEN: u64 = 4;
const TASKS_SHOWN: usize = 50;
const SITES_SHOWN: usize = 10;
const DAY_MS: u64 = 86_400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    Today,
    Days7,
    Days30,
    All,
}

impl Period {
    pub fn parse(s: Option<&str>) -> Result<Self> {
        Ok(match s.unwrap_or("30d") {
            "today" => Self::Today,
            "7d" => Self::Days7,
            "30d" => Self::Days30,
            "all" => Self::All,
            other => bail!("period must be today, 7d, 30d or all, not {other:?}"),
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Days7 => "7d",
            Self::Days30 => "30d",
            Self::All => "all",
        }
    }

    /// The start of the period's first UTC day; 0 for all.
    pub fn from_ms(self, now_ms: u64) -> u64 {
        let today = now_ms / DAY_MS * DAY_MS;
        match self {
            Self::Today => today,
            Self::Days7 => today.saturating_sub(6 * DAY_MS),
            Self::Days30 => today.saturating_sub(29 * DAY_MS),
            Self::All => 0,
        }
    }
}

/// The `[agents.<id>]` row (see `config::AGENTS`) a host's `clientInfo.name` follows, by
/// exact name (any case): a client that only contains one, or sends no name, is `other`.
/// Self-reported, so a convenience control, not a security boundary.
pub fn agent_id(client: Option<&str>) -> &'static str {
    const NAMES: [(&str, &str); 10] = [
        ("claude-code", "claude"),
        ("claude-ai", "claude"),
        ("codex-mcp-client", "codex"),
        ("codex", "codex"),
        ("gemini-cli-mcp-client", "gemini"),
        ("gemini-cli", "gemini"),
        ("antigravity", "agy"),
        ("agy", "agy"),
        ("cursor-vscode", "cursor"),
        ("cursor", "cursor"),
    ];
    let c = client.unwrap_or_default().to_ascii_lowercase();
    NAMES
        .iter()
        .find(|(name, _)| *name == c)
        .map_or(crate::config::OTHER_AGENTS, |(_, id)| id)
}

/// The agent a host's `clientInfo.name` names.
pub fn agent_of(client: &str) -> &'static str {
    let c = client.to_ascii_lowercase();
    if c.contains("claude") {
        "Claude Code"
    } else if c.contains("codex") {
        "Codex"
    } else if c.contains("gemini") {
        "Gemini CLI"
    } else if c.contains("antigravity") || c == "agy" {
        "Antigravity"
    } else if c.contains("cursor") {
        "Cursor"
    } else {
        "Unknown"
    }
}

/// A flow replay from the flow store: its steps ran with no model call.
#[derive(Debug, Clone)]
pub struct Replay {
    pub started_ms: u64,
    /// Steps replayed without a model (healed steps called one).
    pub saved_calls: u64,
}

/// Everything the overview is built from, read up front.
#[derive(Debug, Default)]
pub struct Sources {
    pub now_ms: u64,
    pub from_ms: u64,
    /// Outcome lines (not attempts) since `from_ms`.
    pub audit: Vec<AuditEntry>,
    pub timings: Vec<ToolTiming>,
    pub calls: Vec<CallLine>,
    pub answers: Vec<AnswerLine>,
    /// agent-runs.jsonl lines (`druzhe run`).
    pub agent_runs: Vec<Value>,
    pub replays: Vec<Replay>,
    /// The agents' log segments; `None` when reading logs is off or there are none.
    pub segments: Option<Vec<Segment>>,
    /// `(agent, connected)` for the agents strip.
    pub agents: Vec<(String, bool)>,
}

/// The data files the overview reads, and the usage cache it writes.
#[derive(Debug, Clone)]
pub struct Files {
    pub audit: PathBuf,
    pub calls: PathBuf,
    pub answers: PathBuf,
    pub agent_runs: PathBuf,
    pub cache: PathBuf,
}

impl Files {
    pub fn of(p: &Paths) -> Self {
        Self {
            audit: p.audit_log(),
            calls: p.calls_log(),
            answers: p.answers_log(),
            agent_runs: p.agent_runs(),
            cache: p.usage_cache(),
        }
    }
}

fn jsonl<T: serde::de::DeserializeOwned>(path: &Path) -> Vec<T> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Reads the sources for `period`. `roots: None` reads no agent logs.
pub async fn gather(
    files: Files,
    store: &FlowStore,
    roots: Option<Roots>,
    agents: Vec<(String, bool)>,
    period: Period,
    now_ms: u64,
) -> Result<Sources> {
    let from_ms = period.from_ms(now_ms);
    let mut replays = Vec::new();
    for f in store.list().await? {
        for r in store.runs(&f.id).await? {
            let started_ms = u64::try_from(r.started_at).unwrap_or(0) * 1000;
            if started_ms >= from_ms {
                replays.push(Replay {
                    started_ms,
                    saved_calls: (f.steps.len() as u64).saturating_sub(u64::from(r.healed_steps)),
                });
            }
        }
    }
    // Agent logs can be large on their first read: off the async workers.
    let mut src =
        tokio::task::spawn_blocking(move || read_files(&files, roots.as_ref(), from_ms)).await?;
    src.now_ms = now_ms;
    src.replays = replays;
    src.agents = agents;
    Ok(src)
}

fn read_files(files: &Files, roots: Option<&Roots>, from_ms: u64) -> Sources {
    let mut src = Sources {
        from_ms,
        ..Sources::default()
    };
    for line in std::fs::read_to_string(&files.audit)
        .unwrap_or_default()
        .lines()
    {
        if let Ok(e) = serde_json::from_str::<AuditEntry>(line) {
            if !e.attempt && e.ts_ms >= from_ms {
                src.audit.push(e);
            }
        } else if let Ok(t) = serde_json::from_str::<ToolTiming>(line)
            && t.ts_ms >= from_ms
        {
            src.timings.push(t);
        }
    }
    src.calls = jsonl::<CallLine>(&files.calls)
        .into_iter()
        .filter(|c| c.ts_ms >= from_ms)
        .collect();
    src.answers = jsonl::<AnswerLine>(&files.answers)
        .into_iter()
        .filter(|a| a.ts_ms >= from_ms)
        .collect();
    src.agent_runs = jsonl::<Value>(&files.agent_runs)
        .into_iter()
        .filter(|v| v["started_at"].as_u64().unwrap_or(0) * 1000 >= from_ms)
        .collect();
    src.segments = roots
        .filter(|r| r.exist())
        .map(|r| usage_logs::scan(r, from_ms, &files.cache));
    src
}

/// The overview for `period`: the agents' logs under `env`'s home, read when
/// `read_agent_logs`.
pub async fn overview(
    paths: &Paths,
    store: &FlowStore,
    read_agent_logs: bool,
    env: Option<crate::agents::Env>,
    period: Period,
) -> Result<Value> {
    // No agent env (a test, or HOME unset): no agents and no logs to read.
    let agents = env.iter().flat_map(|e| e.agents()).filter(|a| a.present);
    let agents = agents
        .map(|a| (label(a.label).to_string(), a.connected()))
        .collect();
    let roots = env
        .filter(|_| read_agent_logs)
        .map(|e| Roots::new(&e.home, e.claude_dir.as_deref(), e.codex_home.as_deref()));
    let src = gather(
        Files::of(paths),
        store,
        roots,
        agents,
        period,
        crate::now_ms(),
    )
    .await?;
    Ok(build(period, &src))
}

/// The agents list's label as the overview names it.
fn label(l: &str) -> &str {
    l.split(" (").next().unwrap_or(l)
}

#[derive(Debug, Default)]
struct Task {
    id: String,
    started_ms: u64,
    ended_ms: u64,
    agent: String,
    title: Option<String>,
    sites: Vec<String>,
    steps: u64,
    usage: Usage,
    cost_usd: f64,
    estimated: bool,
    browser_ms: u64,
    approved: u64,
    denied: u64,
    outcome: &'static str,
    flow: Option<String>,
    /// Host task fields, while it is built.
    session: Option<String>,
    calls: u64,
    call_ms: u64,
    legacy_steps: u64,
    timing_ms: u64,
    out_chars: u64,
    last_failed: bool,
    stopped: bool,
    host: bool,
    has_log: bool,
}

impl Task {
    fn tokens_in(&self) -> u64 {
        self.usage.input_tokens + self.usage.cache_read_tokens + self.usage.cache_write_tokens
    }

    fn audit(&mut self, e: &AuditEntry) {
        if let Some(h) = crate::activity::host(&e.origin)
            && !self.sites.contains(&h)
        {
            self.sites.push(h);
        }
        match e.decision {
            AuditDecision::Approved => self.approved += 1,
            AuditDecision::Denied => self.denied += 1,
            _ => {}
        }
        let reason = e.reason.as_deref().unwrap_or_default();
        self.stopped |= reason.starts_with("stopped");
        self.last_failed = e.decision == AuditDecision::Blocked || reason.starts_with("failed");
        self.legacy_steps += 1;
        self.ended_ms = self.ended_ms.max(e.ts_ms);
    }
}

enum Ev<'a> {
    Audit(&'a AuditEntry),
    Timing(&'a ToolTiming),
    Call(&'a CallLine),
}

impl Ev<'_> {
    fn ts(&self) -> u64 {
        match self {
            Ev::Audit(e) => e.ts_ms,
            Ev::Timing(t) => t.ts_ms,
            Ev::Call(c) => c.ts_ms,
        }
    }
}

fn is_host(task_id: &str) -> bool {
    task_id == "act" || task_id.starts_with("act:")
}

/// Host tasks: the host's lines in time order, split at idle gaps and session changes.
fn host_tasks(src: &Sources) -> Vec<Task> {
    let mut evs: Vec<Ev> = src
        .audit
        .iter()
        .filter(|e| is_host(&e.task_id))
        .map(Ev::Audit)
        .chain(
            src.timings
                .iter()
                .filter(|t| is_host(&t.task_id))
                .map(Ev::Timing),
        )
        .chain(src.calls.iter().map(Ev::Call))
        .collect();
    evs.sort_by_key(Ev::ts);
    let mut out: Vec<Task> = Vec::new();
    for ev in evs {
        let ts = ev.ts();
        let session = match &ev {
            Ev::Call(c) => Some(c.session.as_str()),
            _ => None,
        };
        let joins = out.last().is_some_and(|t| {
            ts.saturating_sub(t.ended_ms) <= IDLE_MS
                && match (session, &t.session) {
                    (Some(s), Some(ts)) => s == ts,
                    _ => true,
                }
        });
        if !joins {
            out.push(Task {
                id: format!("host-{ts}"),
                started_ms: ts,
                ended_ms: ts,
                agent: "Unknown".into(),
                host: true,
                ..Task::default()
            });
        }
        let t = out.last_mut().expect("pushed above");
        match ev {
            Ev::Audit(e) => t.audit(e),
            Ev::Timing(x) => {
                t.legacy_steps += 1;
                t.timing_ms += x.duration_ms;
                t.last_failed = x.error.is_some();
                t.ended_ms = t.ended_ms.max(x.ts_ms + x.duration_ms);
            }
            Ev::Call(c) => {
                t.session.get_or_insert_with(|| c.session.clone());
                if let Some(cl) = &c.client {
                    t.agent = agent_of(cl).into();
                }
                t.calls += 1;
                t.call_ms += c.duration_ms;
                t.out_chars += c.out_chars;
                t.last_failed = !c.ok;
                t.ended_ms = t.ended_ms.max(c.ts_ms + c.duration_ms);
            }
        }
    }
    for t in &mut out {
        // Call lines count each tool call once; older data has only audit and timing lines.
        (t.steps, t.browser_ms) = if t.calls > 0 {
            (t.calls, t.call_ms)
        } else {
            (t.legacy_steps, t.timing_ms)
        };
        t.outcome = if t.stopped {
            "stopped"
        } else if src.now_ms.saturating_sub(t.ended_ms) < RUNNING_MS {
            "running"
        } else if t.last_failed {
            "failed"
        } else {
            "done"
        };
    }
    out
}

/// `druzhe run` tasks (exact usage from agent-runs.jsonl) and the other daemon runs (flow
/// replays from the dashboard or a schedule) from their audit lines.
fn standalone_tasks(src: &Sources) -> Vec<Task> {
    let mut by_run: BTreeMap<String, Task> = BTreeMap::new();
    for v in &src.agent_runs {
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        let id = v["run_id"].as_str().unwrap_or_default().to_string();
        let started_ms = n("started_at") * 1000;
        by_run.insert(
            id.clone(),
            Task {
                id: format!("run-{id}"),
                started_ms,
                ended_ms: (n("finished_at") * 1000).max(started_ms),
                agent: "Standalone".into(),
                steps: n("model_steps") + n("replay_steps"),
                usage: Usage {
                    input_tokens: n("input_tokens"),
                    output_tokens: n("output_tokens"),
                    cache_read_tokens: n("cache_read_tokens"),
                    cache_write_tokens: n("cache_write_tokens"),
                },
                cost_usd: v["cost_usd"].as_f64().unwrap_or(0.0),
                outcome: match v["status"].as_str() {
                    Some("cancelled") => "stopped",
                    Some("error") => "failed",
                    _ => "done",
                },
                flow: v["flow"].as_str().map(String::from),
                ..Task::default()
            },
        );
    }
    let from_log: Vec<String> = by_run.keys().cloned().collect();
    for e in src
        .audit
        .iter()
        .filter(|e| !is_host(&e.task_id) && e.task_id != crate::agents::AUDIT_TASK)
    {
        let key = e.run_id.clone().unwrap_or_else(|| e.task_id.clone());
        let t = by_run.entry(key.clone()).or_insert_with(|| Task {
            id: format!("run-{key}"),
            started_ms: e.ts_ms,
            ended_ms: e.ts_ms,
            agent: "Standalone".into(),
            ..Task::default()
        });
        t.started_ms = t.started_ms.min(e.ts_ms);
        t.audit(e);
    }
    by_run
        .into_iter()
        .map(|(id, mut t)| {
            if !from_log.contains(&id) {
                t.steps = t.legacy_steps;
                t.outcome = if t.stopped {
                    "stopped"
                } else if t.last_failed {
                    "failed"
                } else {
                    "done"
                };
            }
            t
        })
        .collect()
}

/// Adds each log segment's exact usage to the host task it overlaps; a segment with no task
/// becomes one (Druzhe was used, its lines are elsewhere). Tasks left get estimates.
fn attach_usage(tasks: &mut Vec<Task>, segments: Option<&[Segment]>) {
    for s in segments.unwrap_or_default() {
        let best = tasks
            .iter_mut()
            .filter(|t| {
                t.host
                    && (t.agent == s.agent || t.agent == "Unknown")
                    && s.start_ms <= t.ended_ms + MATCH_SLACK_MS
                    && s.end_ms + MATCH_SLACK_MS >= t.started_ms
            })
            .min_by_key(|t| t.started_ms.abs_diff(s.start_ms));
        let t = match best {
            Some(t) => t,
            None => {
                tasks.push(Task {
                    id: format!("log-{}-{}", s.session, s.start_ms),
                    started_ms: s.start_ms,
                    ended_ms: s.end_ms,
                    steps: u64::from(s.calls),
                    outcome: "done",
                    host: true,
                    ..Task::default()
                });
                tasks.last_mut().expect("pushed above")
            }
        };
        t.agent.clone_from(&s.agent);
        t.has_log = true;
        t.usage = add(t.usage, s.usage());
        t.cost_usd += s.cost_usd();
        if t.title.is_none() {
            t.title.clone_from(&s.title);
        }
    }
    for t in tasks.iter_mut().filter(|t| t.host && !t.has_log) {
        t.estimated = true;
        t.usage.input_tokens = t.out_chars / CHARS_PER_TOKEN;
    }
}

fn ymd(ms: u64) -> String {
    crate::ui::ymd((ms / 1000) as i64)
}

fn median(mut v: Vec<u64>) -> Option<u64> {
    v.sort_unstable();
    match v.len() {
        0 => None,
        n if n % 2 == 1 => Some(v[n / 2]),
        n => Some((v[n / 2 - 1] + v[n / 2]) / 2),
    }
}

#[derive(Default)]
struct Sum {
    usage: Usage,
    cost: f64,
    tasks: u64,
}

/// The overview JSON (docs/api.md) from `src`.
pub fn build(period: Period, src: &Sources) -> Value {
    let mut tasks = host_tasks(src);
    attach_usage(&mut tasks, src.segments.as_deref());
    tasks.extend(standalone_tasks(src));
    tasks.retain(|t| t.ended_ms >= src.from_ms);
    tasks.sort_by_key(|t| std::cmp::Reverse(t.started_ms));

    let count = |o: &str| tasks.iter().filter(|t| t.outcome == o).count() as u64;
    let (done, failed, stopped) = (count("done"), count("failed"), count("stopped"));
    let finished = done + failed + stopped;

    let mut by_agent: BTreeMap<&str, Sum> = BTreeMap::new();
    let mut total = Sum::default();
    for t in &tasks {
        for s in [&mut total, by_agent.entry(&t.agent).or_default()] {
            s.usage = add(s.usage, t.usage);
            s.cost += t.cost_usd;
            s.tasks += 1;
        }
    }
    let usage_json = |name: Option<&str>, s: &Sum| {
        let mut v = json!({
            "input": s.usage.input_tokens, "output": s.usage.output_tokens,
            "cache_read": s.usage.cache_read_tokens, "cache_write": s.usage.cache_write_tokens,
            "cost_usd": s.cost,
        });
        if let Some(n) = name {
            v["agent"] = json!(n);
        }
        v
    };
    let mut agent_rows: Vec<(&&str, &Sum)> = by_agent.iter().collect();
    agent_rows.sort_by(|a, b| b.1.cost.total_cmp(&a.1.cost).then(a.0.cmp(b.0)));
    let mut tokens = usage_json(None, &total);
    tokens["estimated"] = json!(tasks.iter().any(|t| t.estimated && t.tokens_in() > 0));
    tokens["by_agent"] = agent_rows
        .iter()
        .map(|(a, s)| usage_json(Some(a), s))
        .collect();

    let audit = &src.audit;
    let decided = |d: AuditDecision| audit.iter().filter(|e| e.decision == d).count() as u64;
    let (approved, denied) = (
        decided(AuditDecision::Approved),
        decided(AuditDecision::Denied),
    );
    let auto_allowed = audit
        .iter()
        .filter(|e| {
            e.decision == AuditDecision::Allowed
                && e.reason
                    .as_deref()
                    .is_some_and(|r| r.starts_with("learned:"))
        })
        .count();

    // A replayed step saves a model call at the average cost of one from the logs.
    let (logged_cost, logged_steps) = tasks
        .iter()
        .filter(|t| !t.estimated && t.cost_usd > 0.0 && t.steps > 0)
        .fold((0.0, 0), |(c, n), t| (c + t.cost_usd, n + t.steps));
    let per_step = if logged_steps > 0 {
        logged_cost / logged_steps as f64
    } else {
        0.0
    };
    let saved_calls: u64 = src.replays.iter().map(|r| r.saved_calls).sum();
    let browser_ms: u64 = tasks.iter().map(|t| t.browser_ms).sum();

    let first_day = match period {
        Period::All => tasks
            .iter()
            .map(|t| t.started_ms)
            .min()
            .unwrap_or(src.now_ms),
        _ => src.from_ms,
    } / DAY_MS;
    let mut days: BTreeMap<u64, BTreeMap<&str, Sum>> = (first_day..=src.now_ms / DAY_MS)
        .map(|d| (d, BTreeMap::new()))
        .collect();
    for t in &tasks {
        if let Some(d) = days.get_mut(&(t.started_ms / DAY_MS)) {
            let s = d.entry(&t.agent).or_default();
            s.tasks += 1;
            s.cost += t.cost_usd;
        }
    }
    let by_day: Vec<Value> = days
        .iter()
        .map(|(d, agents)| {
            json!({
                "day": ymd(d * DAY_MS),
                "tasks": agents.values().map(|s| s.tasks).sum::<u64>(),
                "cost_usd": agents.values().map(|s| s.cost).sum::<f64>(),
                "by_agent": agents.iter().map(|(a, s)| json!({
                    "agent": a, "tasks": s.tasks, "cost_usd": s.cost,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();

    let mut sites: HashMap<&str, (u64, u64, u64)> = HashMap::new();
    for t in &tasks {
        for s in &t.sites {
            let e = sites.entry(s).or_default();
            e.0 += 1;
            e.1 += t.approved + t.denied;
            e.2 += t.denied;
        }
    }
    let mut sites: Vec<_> = sites.into_iter().collect();
    sites.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
    sites.truncate(SITES_SHOWN);

    let agents: Vec<Value> = src
        .agents
        .iter()
        .map(|(a, connected)| {
            let last = tasks
                .iter()
                .filter(|t| &t.agent == a)
                .map(|t| t.ended_ms)
                .max();
            json!({"agent": a, "connected": connected, "last_used_ms": last})
        })
        .collect();

    let rows: Vec<Value> = tasks
        .iter()
        .take(TASKS_SHOWN)
        .map(|t| {
            json!({
                "id": t.id, "started_ms": t.started_ms, "ended_ms": t.ended_ms,
                "agent": t.agent, "title": t.title, "sites": t.sites, "steps": t.steps,
                "tokens_in": t.tokens_in(), "tokens_out": t.usage.output_tokens,
                "cost_usd": t.cost_usd, "estimated": t.estimated,
                "duration_ms": t.ended_ms - t.started_ms,
                "approvals": {"approved": t.approved, "denied": t.denied},
                "outcome": t.outcome, "recap_id": null, "flow": t.flow,
            })
        })
        .collect();

    json!({
        "period": period.name(),
        "from_ms": src.from_ms,
        "to_ms": src.now_ms,
        "usage_source": if src.segments.is_some() { "logs" } else { "estimate" },
        "tiles": {
            "tasks": {
                "total": tasks.len(), "done": done, "failed": failed, "stopped": stopped,
                "success_rate": if finished > 0 { done as f64 / finished as f64 } else { 0.0 },
            },
            "tokens": tokens,
            "approvals": {
                "asked": approved + denied, "approved": approved, "denied": denied,
                "auto_allowed": auto_allowed,
                "median_answer_ms": median(src.answers.iter().map(|a| a.answer_ms).collect()),
            },
            "saved": {
                "flow_replays": src.replays.len(),
                "model_calls_saved": saved_calls,
                "cost_saved_usd": saved_calls as f64 * per_step,
                "browser_minutes": (browser_ms as f64 / 6000.0).round() / 10.0,
            },
        },
        "by_day": by_day,
        "tasks": rows,
        "sites": sites.iter().map(|(s, (n, a, d))| json!({
            "site": s, "tasks": n, "approvals": a, "denied": d,
        })).collect::<Vec<_>>(),
        "agents": agents,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::temp_dir;
    use crate::usage_logs::parse_utc_ms;
    use crate::usage_logs::tests::{claude_fixture, codex_fixture};
    use bagent_core::{Action, Ref};

    fn at(ts: &str) -> u64 {
        parse_utc_ms(ts).unwrap()
    }

    fn call(ts: &str, session: &str, client: &str, tool: &str, out: u64, ok: bool) -> CallLine {
        CallLine {
            ts_ms: at(ts),
            session: session.into(),
            client: Some(client.into()),
            tool: tool.into(),
            duration_ms: 1000,
            out_chars: out,
            ok,
        }
    }

    fn audit(
        ts: &str,
        task: &str,
        origin: &str,
        d: AuditDecision,
        reason: Option<&str>,
    ) -> AuditEntry {
        let mut e = AuditEntry::now(
            task,
            origin,
            &Action::Click {
                target: Ref(1).into(),
            },
            d,
        );
        e.ts_ms = at(ts);
        e.reason = reason.map(String::from);
        e
    }

    /// Claude Code books at larchwick.test (one approval, one learned button), Codex reads,
    /// Gemini fails at shop.test after a denial, a fourth session is stopped, and one
    /// `druzhe run` finished.
    fn fixture(name: &str) -> (PathBuf, Files) {
        let home = temp_dir(name);
        claude_fixture(&home);
        codex_fixture(&home);
        let data = home.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let files = Files {
            audit: data.join("audit.jsonl"),
            calls: data.join("calls.jsonl"),
            answers: data.join("answers.jsonl"),
            agent_runs: data.join("agent-runs.jsonl"),
            cache: data.join("usage-cache.json"),
        };
        let write = |p: &Path, lines: Vec<String>| {
            std::fs::write(p, lines.into_iter().map(|l| l + "\n").collect::<String>()).unwrap();
        };
        let j = |v: &dyn erased::Ser| v.json();
        write(
            &files.calls,
            vec![
                j(&call(
                    "2026-12-01T10:00:05Z",
                    "s1",
                    "claude-code",
                    "tab_open",
                    4000,
                    true,
                )),
                j(&call(
                    "2026-12-01T10:00:07Z",
                    "s1",
                    "claude-code",
                    "act",
                    400,
                    true,
                )),
                j(&call(
                    "2026-12-01T11:00:02Z",
                    "s2",
                    "codex-mcp-client",
                    "snapshot",
                    800,
                    true,
                )),
                j(&call(
                    "2026-12-02T09:00:00Z",
                    "s3",
                    "gemini-cli-mcp-client",
                    "act",
                    2000,
                    false,
                )),
                j(&call(
                    "2026-12-02T15:00:00Z",
                    "s4",
                    "claude-code",
                    "act",
                    100,
                    true,
                )),
            ],
        );
        let book = "https://larchwick.test/book";
        let mut lines = vec![
            j(&audit(
                "2026-12-01T10:00:07Z",
                "act:mcp-1",
                book,
                AuditDecision::Approved,
                None,
            )),
            j(&audit(
                "2026-12-01T10:00:08Z",
                "act:mcp-2",
                book,
                AuditDecision::Allowed,
                Some("learned: only changes the page"),
            )),
            j(&audit(
                "2026-12-02T09:00:00Z",
                "act:mcp-1",
                "https://shop.test/",
                AuditDecision::Denied,
                Some("user denied"),
            )),
            j(&audit(
                "2026-12-02T15:00:00Z",
                "act:mcp-1",
                book,
                AuditDecision::Blocked,
                Some("stopped: the user pressed Stop"),
            )),
        ];
        // An attempt line is not a step.
        let mut attempt = audit(
            "2026-12-01T10:00:07Z",
            "act:mcp-1",
            book,
            AuditDecision::Approved,
            None,
        );
        attempt.attempt = true;
        lines.push(j(&attempt));
        write(&files.audit, lines);
        write(
            &files.answers,
            vec![
                j(&AnswerLine {
                    ts_ms: at("2026-12-01T10:00:07Z"),
                    answer_ms: 4000,
                    approved: true,
                }),
                j(&AnswerLine {
                    ts_ms: at("2026-12-02T09:00:00Z"),
                    answer_ms: 10000,
                    approved: false,
                }),
            ],
        );
        let run = json!({
            "run_id": "r1", "flow": "fill", "status": "done",
            "started_at": at("2026-12-03T08:00:00Z") / 1000,
            "finished_at": at("2026-12-03T08:01:00Z") / 1000,
            "input_tokens": 100, "output_tokens": 40, "cache_read_tokens": 10,
            "cache_write_tokens": 0, "cost_usd": 0.01, "model_steps": 2, "replay_steps": 3,
        });
        write(&files.agent_runs, vec![run.to_string()]);
        (home, files)
    }

    /// `serde_json::to_string` for the fixture's mixed line types.
    mod erased {
        pub trait Ser {
            fn json(&self) -> String;
        }
        impl<T: serde::Serialize> Ser for T {
            fn json(&self) -> String {
                serde_json::to_string(self).unwrap()
            }
        }
    }

    const NOW: &str = "2026-12-03T12:00:00Z";

    async fn overview_of(files: &Files, roots: Option<Roots>, period: Period) -> Value {
        let store = FlowStore::in_memory().await.unwrap();
        let agents = vec![("Claude Code".into(), true), ("Codex".into(), false)];
        let src = gather(files.clone(), &store, roots, agents, period, at(NOW))
            .await
            .unwrap();
        build(period, &src)
    }

    /// The agent's oldest task.
    fn task<'a>(v: &'a Value, agent: &str) -> &'a Value {
        v["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|t| t["agent"] == agent)
            .unwrap_or_else(|| panic!("no {agent} task in {v:#}"))
    }

    fn close(a: &Value, b: f64) {
        let a = a.as_f64().unwrap();
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }

    #[tokio::test]
    async fn exact_usage_from_the_agents_logs_with_prices() {
        let (home, files) = fixture("ov-logs");
        let v = overview_of(&files, Some(Roots::new(&home, None, None)), Period::Days30).await;
        assert_eq!(v["usage_source"], "logs");
        assert_eq!(v["period"], "30d");
        let claude = task(&v, "Claude Code");
        let claude_cost = (17.0 * 2.0 + 90.0 * 10.0 + 6000.0 * 0.2 + 600.0 * 2.5) / 1e6;
        assert_eq!(claude["tokens_in"], 17 + 6000 + 600);
        assert_eq!(claude["tokens_out"], 90);
        close(&claude["cost_usd"], claude_cost);
        assert_eq!(claude["estimated"], false);
        assert_eq!(claude["steps"], 2);
        assert_eq!(claude["sites"], json!(["larchwick.test"]));
        assert_eq!(claude["approvals"], json!({"approved": 1, "denied": 0}));
        assert_eq!(claude["outcome"], "done");
        assert!(
            claude["title"]
                .as_str()
                .unwrap()
                .starts_with("Book a table for two")
        );
        let codex = task(&v, "Codex");
        let codex_cost = (2200.0 * 2.0 + 90.0 * 10.0 + 2800.0 * 0.1) / 1e6;
        close(&codex["cost_usd"], codex_cost);
        assert_eq!(codex["title"], "Check my order status");

        let tokens = &v["tiles"]["tokens"];
        // Gemini has no log: 2000 characters sent ≈ 500 tokens, estimated, unpriced.
        let gemini = task(&v, "Gemini CLI");
        assert_eq!(
            (gemini["tokens_in"].as_u64(), gemini["estimated"].as_bool()),
            (Some(500), Some(true))
        );
        // The stopped Claude task sent 100 characters: 25 more estimated.
        assert_eq!(tokens["input"], 17 + 2200 + 500 + 25 + 100);
        assert_eq!(tokens["output"], 90 + 90 + 40);
        assert_eq!(tokens["cache_read"], 6000 + 2800 + 10);
        assert_eq!(tokens["estimated"], true);
        close(&tokens["cost_usd"], claude_cost + codex_cost + 0.01);
        let by_agent = tokens["by_agent"].as_array().unwrap();
        assert_eq!(by_agent[0]["agent"], "Standalone");
        close(
            &by_agent.iter().find(|a| a["agent"] == "Codex").unwrap()["cost_usd"],
            codex_cost,
        );

        // A second read comes from the cache and agrees.
        assert!(files.cache.exists());
        let again = overview_of(&files, Some(Roots::new(&home, None, None)), Period::Days30).await;
        assert_eq!(again["tiles"], v["tiles"]);
    }

    #[tokio::test]
    async fn tasks_outcomes_approvals_and_days() {
        let (home, files) = fixture("ov-tasks");
        let v = overview_of(&files, Some(Roots::new(&home, None, None)), Period::Days30).await;
        let t = &v["tiles"]["tasks"];
        assert_eq!(
            t,
            &json!({"total": 5, "done": 3, "failed": 1, "stopped": 1, "success_rate": 0.6})
        );
        assert_eq!(task(&v, "Gemini CLI")["outcome"], "failed");
        let stopped: Vec<_> = v["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["outcome"] == "stopped")
            .collect();
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped[0]["agent"], "Claude Code");
        // Newest first.
        assert_eq!(v["tasks"][0]["agent"], "Standalone");
        assert_eq!(v["tasks"][0]["flow"], "fill");
        assert_eq!(
            v["tiles"]["approvals"],
            json!({"asked": 2, "approved": 1, "denied": 1, "auto_allowed": 1, "median_answer_ms": 7000})
        );
        assert_eq!(
            v["sites"],
            json!([
                {"site": "larchwick.test", "tasks": 2, "approvals": 1, "denied": 0},
                {"site": "shop.test", "tasks": 1, "approvals": 1, "denied": 1},
            ])
        );
        let days = v["by_day"].as_array().unwrap();
        assert_eq!(days.len(), 30);
        let dec1 = days.iter().find(|d| d["day"] == "2026-12-01").unwrap();
        assert_eq!(dec1["tasks"], 2);
        assert_eq!(dec1["by_agent"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["agents"][0],
            json!({"agent": "Claude Code", "connected": true, "last_used_ms": at("2026-12-02T15:00:01Z")})
        );
        assert_eq!(v["agents"][1]["last_used_ms"], at("2026-12-01T11:00:03Z"));
        // 5 calls of 1 s each, and the run's minute is not browser time it logged.
        close(&v["tiles"]["saved"]["browser_minutes"], 0.1);
        // Today only: the standalone run.
        let today = overview_of(&files, Some(Roots::new(&home, None, None)), Period::Today).await;
        assert_eq!(today["tiles"]["tasks"]["total"], 1);
        assert_eq!(today["by_day"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn idle_gaps_and_session_changes_split_tasks() {
        let calls = vec![
            call(
                "2026-12-01T10:00:00Z",
                "s1",
                "claude-code",
                "read",
                10,
                true,
            ),
            call(
                "2026-12-01T10:09:00Z",
                "s1",
                "claude-code",
                "read",
                10,
                true,
            ),
            // Over 10 minutes after the last one ended.
            call(
                "2026-12-01T10:20:00Z",
                "s1",
                "claude-code",
                "read",
                10,
                true,
            ),
            // Another session at once.
            call(
                "2026-12-01T10:20:30Z",
                "s2",
                "codex-mcp-client",
                "read",
                10,
                false,
            ),
        ];
        let src = Sources {
            now_ms: at(NOW),
            calls,
            ..Sources::default()
        };
        let v = build(Period::All, &src);
        let tasks = v["tasks"].as_array().unwrap();
        let shape: Vec<_> = tasks
            .iter()
            .map(|t| {
                (
                    t["agent"].as_str().unwrap(),
                    t["steps"].as_u64().unwrap(),
                    t["outcome"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                ("Codex", 1, "failed"),
                ("Claude Code", 1, "done"),
                ("Claude Code", 2, "done")
            ]
        );
        assert_eq!(tasks[2]["duration_ms"], 9 * 60_000 + 1000);
        // A task whose last call just ended is still running.
        let src = Sources {
            now_ms: at("2026-12-01T10:20:40Z"),
            ..src
        };
        assert_eq!(build(Period::All, &src)["tasks"][0]["outcome"], "running");
    }

    #[test]
    fn replays_save_model_calls_at_the_logged_step_cost() {
        let src = Sources {
            now_ms: at(NOW),
            calls: vec![
                call(
                    "2026-12-01T10:00:00Z",
                    "s1",
                    "claude-code",
                    "read",
                    10,
                    true,
                ),
                call(
                    "2026-12-01T10:00:01Z",
                    "s1",
                    "claude-code",
                    "read",
                    10,
                    true,
                ),
            ],
            segments: Some(vec![Segment {
                agent: "Claude Code".into(),
                session: "x".into(),
                start_ms: at("2026-12-01T10:00:00Z"),
                end_ms: at("2026-12-01T10:00:02Z"),
                calls: 2,
                models: [(
                    "claude-opus-5-5".to_string(),
                    Usage {
                        input_tokens: 0,
                        output_tokens: 100_000,
                        cache_read_tokens: 0,
                        cache_write_tokens: 0,
                    },
                )]
                .into(),
                prompt_at: None,
                title: None,
            }]),
            replays: vec![Replay {
                started_ms: at("2026-12-02T10:00:00Z"),
                saved_calls: 5,
            }],
            ..Sources::default()
        };
        let v = build(Period::All, &src);
        // $2 over 2 steps: $1 a step; 5 replayed steps save $5.
        assert_eq!(v["tiles"]["saved"]["flow_replays"], 1);
        assert_eq!(v["tiles"]["saved"]["model_calls_saved"], 5);
        close(&v["tiles"]["saved"]["cost_saved_usd"], 5.0);
    }

    #[tokio::test]
    async fn no_prompt_assistant_text_or_tool_output_reaches_the_api() {
        let (home, files) = fixture("ov-private");
        let v = overview_of(&files, Some(Roots::new(&home, None, None)), Period::All).await;
        let body = v.to_string();
        for secret in [
            "SECRET ASSISTANT TEXT",
            "SECRET TOOL OUTPUT",
            "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            "environment_context",
            "/clear",
        ] {
            assert!(!body.contains(secret), "{secret:?} in {body}");
        }
        for t in v["tasks"].as_array().unwrap() {
            assert!(t["title"].as_str().is_none_or(|s| s.chars().count() <= 80));
        }
        let cache = std::fs::read_to_string(&files.cache).unwrap();
        assert!(!cache.contains("Book a table") && !cache.contains("order status"));
    }

    #[tokio::test]
    async fn with_the_toggle_off_only_estimates() {
        let (_home, files) = fixture("ov-off");
        let v = overview_of(&files, None, Period::Days30).await;
        assert_eq!(v["usage_source"], "estimate");
        assert!(!files.cache.exists(), "no log was read");
        let claude = task(&v, "Claude Code");
        assert_eq!(claude["estimated"], true);
        // 4400 characters sent ≈ 1100 tokens.
        assert_eq!(claude["tokens_in"], 1100);
        assert_eq!(claude["title"], Value::Null);
        for t in v["tasks"].as_array().unwrap() {
            assert!(t["agent"] == "Standalone" || t["estimated"] == true, "{t}");
        }
        assert_eq!(v["tiles"]["tokens"]["estimated"], true);
    }

    #[test]
    fn periods() {
        let now = at(NOW);
        assert_eq!(Period::parse(None).unwrap(), Period::Days30);
        assert!(Period::parse(Some("week")).is_err());
        assert_eq!(Period::Today.from_ms(now), at("2026-12-03T00:00:00Z"));
        assert_eq!(Period::Days7.from_ms(now), at("2026-11-27T00:00:00Z"));
        assert_eq!(agent_of("gemini-cli-mcp-client"), "Gemini CLI");
        assert_eq!(agent_of("codex-mcp-client"), "Codex");
        assert_eq!(agent_id(Some("claude-code")), "claude");
        assert_eq!(agent_id(Some("gemini-cli-mcp-client")), "gemini");
        assert_eq!(agent_id(Some("some-new-host")), "other");
        assert_eq!(agent_id(Some("Claude-Code")), "claude");
        assert_eq!(agent_id(Some("x-claude")), "other", "no substring match");
        assert_eq!(agent_id(Some("claude-code-impostor")), "other");
        assert_eq!(agent_id(None), "other");
        let ids: Vec<&str> = crate::config::AGENTS.iter().map(|a| a.0).collect();
        for kind in crate::agents::KINDS {
            assert!(ids.contains(&kind.id()), "{}", kind.id());
        }
        assert_eq!(agent_of("something"), "Unknown");
    }
}

/// The live check on real data, run by hand only: `LIVE_DATA=<data dir> LIVE_OUT=<empty dir>
/// cargo test -p bagent --lib live_overview -- --ignored --nocapture`. Reads the real logs
/// under HOME and `LIVE_DATA`; writes only the cache and a copy of flows.db under `LIVE_OUT`.
#[cfg(test)]
#[tokio::test]
#[ignore]
async fn live_overview() {
    // Only by hand: `scripts/e2e.sh` runs every ignored test, and this one needs real data.
    let (Ok(data), Ok(out)) = (std::env::var("LIVE_DATA"), std::env::var("LIVE_OUT")) else {
        eprintln!("live_overview: set LIVE_DATA and LIVE_OUT to run it");
        return;
    };
    let (data, out) = (PathBuf::from(data), PathBuf::from(out));
    let db = out.join("flows.db");
    if data.join("flows.db").exists() {
        std::fs::copy(data.join("flows.db"), &db).unwrap();
    }
    let store = FlowStore::open(&format!("sqlite://{}?mode=rwc", db.display()))
        .await
        .unwrap();
    let files = Files {
        audit: data.join("audit.jsonl"),
        calls: data.join("calls.jsonl"),
        answers: data.join("answers.jsonl"),
        agent_runs: data.join("agent-runs.jsonl"),
        cache: out.join("usage-cache.json"),
    };
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    let t = std::time::Instant::now();
    let src = gather(
        files,
        &store,
        Some(Roots::new(&home, None, None)),
        vec![],
        Period::Days30,
        crate::now_ms(),
    )
    .await
    .unwrap();
    let mut v = build(Period::Days30, &src);
    eprintln!("built in {:?}", t.elapsed());
    for t in v["tasks"].as_array_mut().unwrap() {
        t["title"] = json!(
            t["title"]
                .as_str()
                .map(|s| s.chars().take(20).collect::<String>())
        );
    }
    println!("{}", serde_json::to_string_pretty(&v).unwrap());
}
