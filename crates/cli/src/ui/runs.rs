//! Runs as the dashboard shows them, derived from the audit log. Every guarded action writes
//! one line, so grouping lines by task gives each run's steps without a hook in `Service`.
//! Runs the dashboard starts itself are tracked from start to finish; the rest (CLI, MCP) are
//! split by an idle gap.

use std::collections::{HashMap, HashSet};

use bagent_core::{Action, ConfirmRequest};
use bagent_guard::{AuditDecision, AuditEntry, ToolTiming};
use serde_json::{Value, json};

/// A task with no new action for this long is a finished run.
pub const RUN_GAP_MS: u64 = 120_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Running,
    WaitingConfirm,
    Done,
    Failed,
    Stopped,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::WaitingConfirm => "waiting_confirm",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    pub fn is_live(self) -> bool {
        matches!(self, Self::Running | Self::WaitingConfirm)
    }
}

struct End {
    at_ms: u64,
    status: RunStatus,
    error: Option<String>,
}

struct Run {
    id: String,
    /// Task id without a per-request counter, so one client's actions share a run.
    key: String,
    task: String,
    flow_id: Option<String>,
    started_ms: u64,
    last_ms: u64,
    steps: Vec<usize>,
    /// Started by the dashboard: open until `finish`, however long it idles.
    tracked: bool,
    /// The daemon's id for this run (from its audit lines), which `Service::cancel_run` and
    /// the recording file name use. None for host actions.
    daemon_run: Option<String>,
    end: Option<End>,
}

impl Run {
    fn mode(&self) -> &'static str {
        if self.key.starts_with("flow:") {
            "replay"
        } else {
            "host"
        }
    }

    fn tier(&self) -> &'static str {
        // Host-mode actions are picked by the host's model, the nearest thing to `top`.
        if self.mode() == "replay" {
            "replay"
        } else {
            "top"
        }
    }

    fn is_open(&self, ts_ms: u64) -> bool {
        self.end.is_none() && (self.tracked || ts_ms.saturating_sub(self.last_ms) < RUN_GAP_MS)
    }
}

/// One step of a run: an action's audit outcome, or a timed tool that runs no action.
enum Line {
    Audit(Box<AuditEntry>),
    Tool(ToolTiming),
}

impl Line {
    fn audit(&self) -> Option<&AuditEntry> {
        match self {
            Line::Audit(e) => Some(e.as_ref()),
            Line::Tool(_) => None,
        }
    }

    fn ts_ms(&self) -> u64 {
        match self {
            Line::Audit(e) => e.ts_ms,
            Line::Tool(t) => t.ts_ms,
        }
    }

    fn task_id(&self) -> &str {
        match self {
            Line::Audit(e) => &e.task_id,
            Line::Tool(t) => &t.task_id,
        }
    }
}

struct Entry {
    line: Line,
    run: usize,
    duration_ms: u64,
}

/// The audit log and the runs grouped from it, in file order.
#[derive(Default)]
pub struct Runs {
    entries: Vec<Entry>,
    runs: Vec<Run>,
    next_tracked: u64,
    /// When each action without its outcome line yet was attempted, by task and action.
    attempts: HashMap<(String, String), u64>,
}

fn attempt_key(e: &AuditEntry) -> (String, String) {
    let action = serde_json::to_string(&e.action).unwrap_or_default();
    (e.task_id.clone(), action)
}

/// `act:123-4` and `act:123-5` are the same client; `flow:apply` is one flow.
fn task_key(task_id: &str) -> String {
    match task_id.rsplit_once('-') {
        Some((head, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => head.into(),
        _ => task_id.into(),
    }
}

fn task_label(key: &str) -> String {
    if let Some(name) = key.strip_prefix("flow:") {
        format!("flow: {name}")
    } else if key == "act" || key.starts_with("act:") {
        "host actions".into()
    } else {
        key.into()
    }
}

fn action_kind(a: &Action) -> String {
    serde_json::to_value(a)
        .ok()
        .and_then(|v| v["action"].as_str().map(String::from))
        .unwrap_or_default()
}

fn summary(e: &AuditEntry) -> String {
    let what = match &e.action {
        Action::Navigate { url } => format!("navigate {url}"),
        a => action_kind(a),
    };
    match &e.reason {
        Some(r) => format!("{what}: {r}"),
        None => what,
    }
}

/// An allowed or approved action that the browser then failed (the guard's `failed: ...`).
fn failed(e: &AuditEntry) -> bool {
    matches!(e.decision, AuditDecision::Allowed | AuditDecision::Approved)
        && e.reason.as_deref().is_some_and(|r| r.starts_with("failed"))
}

fn step_status(e: &AuditEntry) -> &'static str {
    if failed(e) {
        return "failed";
    }
    match e.decision {
        AuditDecision::Allowed | AuditDecision::Approved => "ok",
        AuditDecision::Denied => "denied",
        AuditDecision::Unanswered => "unanswered",
        AuditDecision::Blocked => "failed",
    }
}

fn audit_kind(e: &AuditEntry) -> &'static str {
    match (&e.decision, &e.action) {
        (AuditDecision::Blocked, _) => "blocked",
        (AuditDecision::Approved | AuditDecision::Denied | AuditDecision::Unanswered, _) => {
            "confirm"
        }
        (_, Action::Navigate { .. }) => "navigate",
        _ => "action",
    }
}

fn outcome(d: &AuditDecision) -> &'static str {
    match d {
        AuditDecision::Allowed => "ok",
        AuditDecision::Approved => "approved",
        AuditDecision::Denied => "denied",
        AuditDecision::Unanswered => "unanswered",
        AuditDecision::Blocked => "blocked",
    }
}

/// `{{name}}` placeholders still in `action`'s strings, in order, without repeats.
pub fn unresolved(action: &Action) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => {
                let mut rest = s.as_str();
                while let Some((_, after)) = rest.split_once("{{") {
                    let Some((name, tail)) = after.split_once("}}") else {
                        break;
                    };
                    let name = name.trim().to_string();
                    if !out.contains(&name) {
                        out.push(name);
                    }
                    rest = tail;
                }
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            Value::Object(o) => o.values().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&serde_json::to_value(action).unwrap_or_default(), &mut out);
    out
}

/// A pending confirmation as the dashboard shows it (`Confirmation` in webui/API.md). The
/// dashboard is the user's own, so `sending` shows their values.
pub fn confirmation_view(
    id: &str,
    run_id: Option<&str>,
    req: &ConfirmRequest,
    created_at: u64,
) -> Value {
    let mut v = json!({
        "id": id,
        "run_id": run_id,
        "created_at": created_at,
        "summary": req.summary,
        "origin": req.origin,
        "reason": req.reason,
        "learned": req.learned,
        "action": req.action,
        "unresolved": unresolved(&req.action),
    });
    if let Some(s) = req.shown() {
        v["sending"] = json!(s);
    }
    v
}

#[derive(Debug, Default)]
pub struct AuditQuery {
    pub q: Option<String>,
    pub kind: Option<String>,
    pub outcome: Option<String>,
    pub run_id: Option<String>,
    pub since: Option<i64>,
    pub limit: Option<usize>,
}

impl Runs {
    /// Notes an action's attempt line; its outcome line, pushed next, is the step.
    pub fn attempt(&mut self, e: &AuditEntry) {
        self.attempts.insert(attempt_key(e), e.ts_ms);
    }

    /// Adds one audit outcome line; returns the index of the run it joined. The step lasts
    /// from the action's attempt line, if it had one.
    pub fn push(&mut self, e: AuditEntry) -> usize {
        let duration_ms = self
            .attempts
            .remove(&attempt_key(&e))
            .map_or(0, |at| e.ts_ms.saturating_sub(at));
        let run_id = e.run_id.clone();
        self.add(Line::Audit(Box::new(e)), run_id, duration_ms)
    }

    /// Adds a timed tool (snapshot, read, tabs) as a step; returns the index of its run.
    pub fn push_tool(&mut self, t: ToolTiming) -> usize {
        let duration_ms = t.duration_ms;
        self.add(Line::Tool(t), None, duration_ms)
    }

    fn add(&mut self, line: Line, run_id: Option<String>, duration_ms: u64) -> usize {
        let key = task_key(line.task_id());
        let ts_ms = line.ts_ms();
        // Two daemon runs of one task (a CLI replay while the dashboard's is open) stay apart.
        let open = self.runs.iter().rposition(|r| {
            r.key == key
                && r.is_open(ts_ms)
                && (run_id.is_none() || r.daemon_run.is_none() || r.daemon_run == run_id)
        });
        let idx = open.unwrap_or_else(|| {
            self.runs.push(Run {
                id: format!("r-{}", self.entries.len()),
                task: task_label(&key),
                key,
                flow_id: None,
                started_ms: ts_ms,
                last_ms: ts_ms,
                steps: Vec::new(),
                tracked: false,
                daemon_run: None,
                end: None,
            });
            self.runs.len() - 1
        });
        let run = &mut self.runs[idx];
        if run.daemon_run.is_none() {
            run.daemon_run = run_id;
        }
        run.last_ms = run.last_ms.max(ts_ms);
        run.steps.push(self.entries.len());
        self.entries.push(Entry {
            line,
            run: idx,
            duration_ms,
        });
        idx
    }

    /// The last action of run `r`, skipping timed tools.
    fn last_action(&self, r: &Run) -> Option<&AuditEntry> {
        r.steps
            .iter()
            .rev()
            .find_map(|&i| self.entries[i].line.audit())
    }

    /// Opens a run for a flow the dashboard is about to replay; its audit lines join it.
    pub fn start_flow(&mut self, name: &str, flow_id: &str, now_ms: u64) -> String {
        self.next_tracked += 1;
        let key = format!("flow:{name}");
        // A replay of the same flow still idling from the CLI is over now.
        for r in self.runs.iter_mut().filter(|r| r.key == key) {
            if r.is_open(now_ms) {
                r.end = Some(End {
                    at_ms: r.last_ms,
                    status: RunStatus::Done,
                    error: None,
                });
            }
        }
        let id = format!("u-{}-{}", now_ms, self.next_tracked);
        self.runs.push(Run {
            id: id.clone(),
            task: task_label(&key),
            key,
            flow_id: Some(flow_id.into()),
            started_ms: now_ms,
            last_ms: now_ms,
            steps: Vec::new(),
            tracked: true,
            // The dashboard passes its run id as the request id, which the daemon runs under.
            daemon_run: Some(id.clone()),
            end: None,
        });
        id
    }

    /// Ends every open run of task `key` (e.g. setup steps, which have no run of their own).
    pub fn finish_task(
        &mut self,
        key: &str,
        status: RunStatus,
        error: Option<String>,
        now_ms: u64,
    ) {
        for r in self.runs.iter_mut().filter(|r| r.key == key) {
            if r.is_open(now_ms) {
                r.end = Some(End {
                    at_ms: now_ms,
                    status,
                    error: error.clone(),
                });
            }
        }
    }

    /// Ends a run; false if it is unknown or already ended.
    pub fn finish(
        &mut self,
        id: &str,
        status: RunStatus,
        error: Option<String>,
        now_ms: u64,
    ) -> bool {
        match self.runs.iter_mut().find(|r| r.id == id) {
            Some(r) if r.end.is_none() => {
                r.end = Some(End {
                    at_ms: now_ms,
                    status,
                    error,
                });
                true
            }
            _ => false,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.attempts.clear();
        self.runs.retain(|r| r.tracked);
        for r in &mut self.runs {
            r.steps.clear();
        }
    }

    fn find(&self, id: &str) -> Option<&Run> {
        self.runs.iter().find(|r| r.id == id)
    }

    pub fn run_id(&self, idx: usize) -> &str {
        &self.runs[idx].id
    }

    /// The daemon's id for dashboard run `id`, if it has one.
    pub fn daemon_run(&self, id: &str) -> Option<String> {
        self.find(id)?.daemon_run.clone()
    }

    fn status(&self, r: &Run, now_ms: u64, waiting: &HashSet<String>) -> RunStatus {
        if let Some(end) = &r.end {
            return end.status;
        }
        if waiting.contains(&r.id) {
            return RunStatus::WaitingConfirm;
        }
        if r.tracked || now_ms.saturating_sub(r.last_ms) < RUN_GAP_MS {
            return RunStatus::Running;
        }
        match self.last_action(r) {
            Some(e) if failed(e) => RunStatus::Failed,
            Some(e) => match e.decision {
                AuditDecision::Denied | AuditDecision::Unanswered => RunStatus::Stopped,
                AuditDecision::Blocked => RunStatus::Failed,
                AuditDecision::Allowed | AuditDecision::Approved => RunStatus::Done,
            },
            None => RunStatus::Done,
        }
    }

    pub fn run_status(
        &self,
        id: &str,
        now_ms: u64,
        waiting: &HashSet<String>,
    ) -> Option<RunStatus> {
        self.find(id).map(|r| self.status(r, now_ms, waiting))
    }

    fn summary_of(&self, r: &Run, now_ms: u64, waiting: &HashSet<String>) -> Value {
        let status = self.status(r, now_ms, waiting);
        let ended = match &r.end {
            Some(e) => Some(e.at_ms),
            None if !status.is_live() => Some(r.last_ms),
            None => None,
        };
        json!({
            "id": r.id,
            "task": r.task,
            "status": status.as_str(),
            "mode": r.mode(),
            "flow_id": r.flow_id,
            "started_at": r.started_ms / 1000,
            "ended_at": ended.map(|t| t / 1000),
            "totals": totals(),
        })
    }

    pub fn step(&self, entry: usize) -> Value {
        let Entry {
            line,
            run,
            duration_ms,
        } = &self.entries[entry];
        let r = &self.runs[*run];
        let n = r.steps.iter().position(|&i| i == entry).unwrap_or(0) + 1;
        let (action, summary, status, error) = match line {
            Line::Audit(e) => (
                json!(e.action),
                summary(e),
                step_status(e),
                (failed(e)
                    || matches!(
                        e.decision,
                        AuditDecision::Denied | AuditDecision::Unanswered | AuditDecision::Blocked
                    ))
                .then(|| e.reason.clone().unwrap_or_else(|| "denied".into())),
            ),
            Line::Tool(t) => (
                json!({"action": t.tool}),
                t.tool.clone(),
                if t.error.is_some() { "failed" } else { "ok" },
                t.error.clone(),
            ),
        };
        let mut v = json!({
            "n": n,
            "at": line.ts_ms() / 1000,
            "tier": r.tier(),
            "model": null,
            "action": action,
            "summary": summary,
            "status": status,
            "input_tokens": 0,
            "output_tokens": 0,
            "cache_read_tokens": 0,
            "cost_usd": 0.0,
            "duration_ms": duration_ms,
        });
        if let Some(err) = error {
            v["error"] = json!(err);
        }
        v
    }

    /// Newest first.
    pub fn summaries(&self, limit: usize, now_ms: u64, waiting: &HashSet<String>) -> Vec<Value> {
        let mut runs: Vec<&Run> = self.runs.iter().collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.started_ms));
        runs.into_iter()
            .take(limit)
            .map(|r| self.summary_of(r, now_ms, waiting))
            .collect()
    }

    pub fn summary(&self, id: &str, now_ms: u64, waiting: &HashSet<String>) -> Option<Value> {
        self.find(id).map(|r| self.summary_of(r, now_ms, waiting))
    }

    pub fn detail(&self, id: &str, now_ms: u64, waiting: &HashSet<String>) -> Option<Value> {
        let r = self.find(id)?;
        let mut v = self.summary_of(r, now_ms, waiting);
        let origin = self.last_action(r).map(|e| e.origin.clone());
        v["origin"] = json!(origin.unwrap_or_default());
        v["steps"] = r.steps.iter().map(|&i| self.step(i)).collect();
        v["snapshot"] = Value::Null;
        v["has_screenshot"] = json!(false);
        if let Some(err) = r.end.as_ref().and_then(|e| e.error.clone()) {
            v["error"] = json!(err);
        }
        Some(v)
    }

    /// The live run that started last, if any.
    pub fn current(&self, now_ms: u64, waiting: &HashSet<String>) -> Option<String> {
        self.runs
            .iter()
            .filter(|r| self.status(r, now_ms, waiting).is_live())
            .max_by_key(|r| r.last_ms)
            .map(|r| r.id.clone())
    }

    /// The run a confirmation belongs to: the one the daemon ran under that id (dashboard
    /// replays), else the live run of the same task. Only a request without a task (older
    /// callers) falls back to the latest live run, so another task's run is never blamed.
    pub fn run_for_confirm(
        &self,
        req: &ConfirmRequest,
        now_ms: u64,
        waiting: &HashSet<String>,
    ) -> Option<String> {
        if let Some(r) = req.run_id.as_deref().and_then(|id| self.find(id)) {
            return Some(r.id.clone());
        }
        if req.task_id.is_empty() {
            return self.current(now_ms, waiting);
        }
        let key = task_key(&req.task_id);
        self.runs
            .iter()
            .filter(|r| r.key == key && self.status(r, now_ms, waiting).is_live())
            .max_by_key(|r| r.last_ms)
            .map(|r| r.id.clone())
    }

    /// Ids and statuses of every run, to notice changes over time.
    pub fn statuses(&self, now_ms: u64, waiting: &HashSet<String>) -> Vec<(String, RunStatus)> {
        self.runs
            .iter()
            .map(|r| (r.id.clone(), self.status(r, now_ms, waiting)))
            .collect()
    }

    /// Matching audit entries, newest first, and how many matched before `limit`.
    pub fn audit(&self, q: &AuditQuery) -> (Vec<Value>, usize) {
        let needle =
            q.q.as_deref()
                .map(str::to_lowercase)
                .filter(|s| !s.is_empty());
        let mut total = 0;
        let mut out = Vec::new();
        let limit = q.limit.unwrap_or(200);
        for (i, entry) in self.entries.iter().enumerate().rev() {
            // Timed tools are not decisions.
            let Some(e) = entry.line.audit() else {
                continue;
            };
            let run = &self.runs[entry.run];
            let summary = summary(e);
            let kind = audit_kind(e);
            let outcome = outcome(&e.decision);
            let at = (e.ts_ms / 1000) as i64;
            let keep = q.kind.as_deref().is_none_or(|k| k.is_empty() || k == kind)
                && q.outcome
                    .as_deref()
                    .is_none_or(|o| o.is_empty() || o == outcome)
                && q.run_id
                    .as_deref()
                    .is_none_or(|id| id.is_empty() || id == run.id)
                && q.since.is_none_or(|s| at >= s)
                && needle.as_deref().is_none_or(|n| {
                    [summary.as_str(), e.origin.as_str(), run.task.as_str()]
                        .iter()
                        .any(|f| f.to_lowercase().contains(n))
                });
            if !keep {
                continue;
            }
            total += 1;
            if out.len() < limit {
                out.push(json!({
                    "id": format!("a-{i}"),
                    "at": at,
                    "run_id": run.id,
                    "kind": kind,
                    "origin": e.origin,
                    "summary": summary,
                    "tier": run.tier(),
                    "outcome": outcome,
                }));
            }
        }
        (out, total)
    }
}

/// The audit log carries no model usage; flow replays make no LLM calls.
fn totals() -> Value {
    json!({"llm_calls": 0, "input_tokens": 0, "output_tokens": 0, "cost_usd": 0.0})
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::Locator;

    fn entry(task: &str, ts_ms: u64, decision: AuditDecision) -> AuditEntry {
        let mut e = AuditEntry::now(
            task,
            "https://shop.test",
            &Action::Click {
                target: Locator::role("button", "Go").into(),
            },
            decision,
        );
        e.ts_ms = ts_ms;
        e
    }

    fn none() -> HashSet<String> {
        HashSet::new()
    }

    fn confirm_req(task_id: &str, run_id: Option<&str>) -> ConfirmRequest {
        ConfirmRequest {
            learned: None,
            summary: "fill textbox \"Email\"".into(),
            origin: "https://shop.test".into(),
            reason: "submit".into(),
            action: Action::Fill {
                target: Locator::role("textbox", "Email").into(),
                value: "{{profile.email}} / {{ profile.name }} {{profile.email}}".into(),
            },
            run_id: run_id.map(String::from),
            task_id: task_id.into(),
            sending: None,
            revealed: None,
        }
    }

    fn attempt(task: &str, ts_ms: u64) -> AuditEntry {
        let mut e = entry(task, ts_ms, AuditDecision::Allowed);
        e.attempt = true;
        e
    }

    fn tool(task: &str, ts_ms: u64, name: &str, duration_ms: u64) -> ToolTiming {
        ToolTiming {
            ts_ms,
            task_id: task.into(),
            tool: name.into(),
            duration_ms,
            error: None,
        }
    }

    #[test]
    fn a_step_lasts_from_its_attempt_to_its_outcome() {
        let mut r = Runs::default();
        r.attempt(&attempt("act:mcp-1", 1_000));
        let run = r.push(entry("act:mcp-1", 1_850, AuditDecision::Allowed));
        // An outcome with no attempt (a refusal) took no measurable time.
        r.push(entry("act:mcp-2", 1_900, AuditDecision::Blocked));
        let d = r.detail(r.run_id(run), 2_000, &none()).unwrap();
        assert_eq!(d["steps"][0]["duration_ms"], 850);
        assert_eq!(d["steps"][1]["duration_ms"], 0);
    }

    #[test]
    fn timed_tools_are_steps_but_not_audit_entries() {
        let mut r = Runs::default();
        r.push_tool(tool("act:mcp-1", 1_000, "snapshot", 120));
        r.attempt(&attempt("act:mcp-2", 1_200));
        let run = r.push(entry("act:mcp-2", 1_500, AuditDecision::Denied));
        r.push_tool(tool("act:mcp-3", 1_600, "read", 40));
        let d = r.detail(r.run_id(run), 1_000_000, &none()).unwrap();
        let steps = d["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 3, "{steps:?}");
        assert_eq!(steps[0]["action"], json!({"action": "snapshot"}));
        assert_eq!(steps[0]["summary"], "snapshot");
        assert_eq!(steps[0]["status"], "ok");
        assert_eq!(steps[0]["duration_ms"], 120);
        assert_eq!(steps[1]["duration_ms"], 300);
        assert_eq!(steps[2]["n"], 3);
        // The run's status and origin come from its last action, not a read after it.
        assert_eq!(d["status"], "stopped");
        assert_eq!(d["origin"], "https://shop.test");
        let (entries, total) = r.audit(&AuditQuery::default());
        assert_eq!(total, 1, "{entries:?}");
    }

    #[test]
    fn confirmation_shows_action_and_unresolved_placeholders() {
        let req = confirm_req("flow:apply", None);
        let v = confirmation_view("c-1", Some("u-1"), &req, 42);
        assert_eq!(v["run_id"], "u-1");
        assert_eq!(
            v["action"]["value"],
            "{{profile.email}} / {{ profile.name }} {{profile.email}}"
        );
        assert_eq!(v["unresolved"], json!(["profile.email", "profile.name"]));
        assert_eq!(v["created_at"], 42);
        assert!(v.get("sending").is_none());
        // The dashboard is the user's own: it shows the revealed preview.
        let mut req = req;
        let s = |v: &str| bagent_core::Sending {
            method: "POST".into(),
            url: "https://shop.test/p".into(),
            fields: vec![bagent_core::Field {
                name: "from".into(),
                value: v.into(),
            }],
            truncated: false,
        };
        req.sending = Some(s("{{profile.email}}"));
        req.revealed = Some(bagent_core::Revealed(s("me@x.test")));
        let v = confirmation_view("c-1", None, &req, 42);
        assert_eq!(v["sending"]["fields"][0]["value"], "me@x.test");
    }

    #[test]
    fn confirmation_maps_to_its_exact_run() {
        let mut r = Runs::default();
        let flow = r.start_flow("apply", "f1", 1_000);
        let i = r.push(entry("act:9-1", 2_000, AuditDecision::Allowed));
        let host = r.run_id(i).to_string();
        // The dashboard's own run id wins.
        let req = confirm_req("flow:apply", Some(&flow));
        assert_eq!(r.run_for_confirm(&req, 3_000, &none()), Some(flow.clone()));
        // An unknown daemon run id: the live run of the same task.
        let req = confirm_req("flow:apply", Some("run-7"));
        assert_eq!(r.run_for_confirm(&req, 3_000, &none()), Some(flow));
        let req = confirm_req("act:9-2", None);
        assert_eq!(r.run_for_confirm(&req, 3_000, &none()), Some(host.clone()));
        // A task with no run yet is not pinned on another task's run.
        let req = confirm_req("act:5-1", None);
        assert_eq!(r.run_for_confirm(&req, 3_000, &none()), None);
        // No task at all: the latest live run.
        let req = confirm_req("", None);
        assert_eq!(r.run_for_confirm(&req, 3_000, &none()), Some(host));
    }

    #[test]
    fn runs_map_to_daemon_run_ids() {
        // M14: Stop and recordings need the daemon's id, not the dashboard's "r-N".
        let mut r = Runs::default();
        let mut e = entry("flow:apply", 1_000, AuditDecision::Allowed);
        e.run_id = Some("123-4".into());
        let cli = r.push(e.clone());
        let host = r.push(entry("act:9-1", 1_000, AuditDecision::Allowed));
        e.run_id = Some("mcp-7".into());
        let other = r.push(e);
        assert_ne!(cli, other, "two daemon runs of one flow stay apart");
        assert_eq!(r.daemon_run(r.run_id(cli)).as_deref(), Some("123-4"));
        assert_eq!(r.daemon_run(r.run_id(other)).as_deref(), Some("mcp-7"));
        assert_eq!(r.daemon_run(r.run_id(host)), None);
        let ui = r.start_flow("apply", "f1", 2_000);
        assert_eq!(r.daemon_run(&ui), Some(ui.clone()));
    }

    #[test]
    fn groups_by_task_and_idle_gap() {
        let mut r = Runs::default();
        let a = r.push(entry("act:1-1", 1_000, AuditDecision::Allowed));
        let b = r.push(entry("act:1-2", 2_000, AuditDecision::Allowed));
        let c = r.push(entry("flow:apply", 2_500, AuditDecision::Allowed));
        let d = r.push(entry("act:1-3", 2_000 + RUN_GAP_MS, AuditDecision::Allowed));
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        let list = r.summaries(10, 2_000 + RUN_GAP_MS, &none());
        assert_eq!(list.len(), 3);
        assert_eq!(list[0]["status"], "running");
        assert_eq!(list[2]["status"], "done");
        assert_eq!(list[2]["task"], "host actions");
        assert_eq!(list[1]["mode"], "replay");
    }

    #[test]
    fn tracked_flow_run_collects_its_lines_until_finished() {
        let mut r = Runs::default();
        let id = r.start_flow("apply", "f1", 1_000);
        r.push(entry(
            "flow:apply",
            1_000 + 10 * RUN_GAP_MS,
            AuditDecision::Allowed,
        ));
        r.push(entry(
            "flow:apply",
            1_000 + 11 * RUN_GAP_MS,
            AuditDecision::Approved,
        ));
        let now = 1_000 + 20 * RUN_GAP_MS;
        assert_eq!(r.run_status(&id, now, &none()), Some(RunStatus::Running));
        assert!(r.finish(&id, RunStatus::Done, None, now));
        let d = r.detail(&id, now, &none()).unwrap();
        assert_eq!(d["status"], "done");
        assert_eq!(d["flow_id"], "f1");
        assert_eq!(d["steps"].as_array().unwrap().len(), 2);
        assert_eq!(d["steps"][1]["n"], 2);
        // After it ended, the next replay line starts a new run.
        r.push(entry("flow:apply", now + 1, AuditDecision::Allowed));
        assert_eq!(r.summaries(10, now + 1, &none()).len(), 2);
    }

    #[test]
    fn waiting_confirm_and_denied_end() {
        let mut r = Runs::default();
        let i = r.push(entry("act:9-1", 1_000, AuditDecision::Denied));
        let id = r.run_id(i).to_string();
        let waiting: HashSet<String> = [id.clone()].into();
        assert_eq!(
            r.run_status(&id, 1_500, &waiting),
            Some(RunStatus::WaitingConfirm)
        );
        assert_eq!(r.current(1_500, &none()), Some(id.clone()));
        assert_eq!(
            r.run_status(&id, 1_000 + RUN_GAP_MS, &none()),
            Some(RunStatus::Stopped)
        );
        assert_eq!(r.current(1_000 + RUN_GAP_MS, &none()), None);
    }

    #[test]
    fn audit_filters_newest_first() {
        let mut r = Runs::default();
        r.push(entry("act:1-1", 1_000, AuditDecision::Allowed));
        r.push(entry("act:1-2", 2_000, AuditDecision::Blocked));
        r.push(entry("act:1-3", 3_000, AuditDecision::Approved));
        let (all, total) = r.audit(&AuditQuery::default());
        assert_eq!(total, 3);
        assert_eq!(all[0]["id"], "a-2");
        assert_eq!(all[0]["kind"], "confirm");
        let (b, total) = r.audit(&AuditQuery {
            outcome: Some("blocked".into()),
            ..Default::default()
        });
        assert_eq!((total, b[0]["kind"].as_str()), (1, Some("blocked")));
        let (lim, total) = r.audit(&AuditQuery {
            q: Some("SHOP.test".into()),
            limit: Some(1),
            since: Some(2),
            ..Default::default()
        });
        assert_eq!((lim.len(), total), (1, 2));
    }

    #[test]
    fn an_approved_action_the_browser_failed_is_a_failed_step_and_run() {
        let mut r = Runs::default();
        let reason = "failed: timeout: navigation did not finish";
        let mut e = entry("act:9-1", 1_000, AuditDecision::Approved);
        e.reason = Some(reason.into());
        let i = r.push(e);
        let id = r.run_id(i).to_string();
        assert_eq!(
            r.run_status(&id, 1_000 + RUN_GAP_MS, &none()),
            Some(RunStatus::Failed)
        );
        let d = r.detail(&id, 1_000 + RUN_GAP_MS, &none()).unwrap();
        assert_eq!(d["steps"][0]["status"], "failed");
        assert_eq!(d["steps"][0]["error"], reason);
    }

    #[test]
    fn an_unanswered_approval_is_not_a_deny() {
        let mut r = Runs::default();
        let reason = "approval_timeout: nobody answered within 120s; nothing ran";
        let mut e = entry("act:9-1", 1_000, AuditDecision::Unanswered);
        e.reason = Some(reason.into());
        let i = r.push(e);
        let id = r.run_id(i).to_string();
        assert_eq!(
            r.run_status(&id, 1_000 + RUN_GAP_MS, &none()),
            Some(RunStatus::Stopped)
        );
        let d = r.detail(&id, 1_000 + RUN_GAP_MS, &none()).unwrap();
        assert_eq!(d["steps"][0]["status"], "unanswered");
        assert_eq!(d["steps"][0]["error"], reason);
        let (a, _) = r.audit(&AuditQuery {
            outcome: Some("unanswered".into()),
            ..Default::default()
        });
        assert_eq!((a.len(), a[0]["kind"].as_str()), (1, Some("confirm")));
        let (denied, _) = r.audit(&AuditQuery {
            outcome: Some("denied".into()),
            ..Default::default()
        });
        assert!(denied.is_empty());
    }
}
