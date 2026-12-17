//! What the user sees of a task while it runs and after, and their controls over it. Every
//! audited step goes to the side panel (relay `run_step`) and the dashboard; a task's recap
//! follows when its flow ends or, for a host's actions, once the host has gone quiet. Stop
//! cancels the runs in flight and refuses the task's next actions until its recap; Take over
//! pauses actions on a tab until the user hands it back.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bagent_core::relay::RelayMsg;
use bagent_core::{Action, Target};
use bagent_guard::{AuditDecision, AuditEntry};
use bagent_relay::ExtRelay;
use serde_json::Value;
use tokio::sync::broadcast;

use crate::lock;

/// A host task ends after this long without an action: the host is done, or waiting on the
/// user in chat.
pub const HOST_QUIET: Duration = Duration::from_secs(45);

/// Recaps kept for the dashboard's list, newest last.
const RECAPS_KEPT: usize = 50;

/// What an action refused while the user drives the tab says.
pub const PAUSED: &str = "paused: the user is driving this tab (Take over); wait until they \
                          hand it back, then take a new snapshot";
/// What an action refused after Stop says.
pub const STOPPED: &str = "stopped: the user pressed Stop; do not continue this task, tell \
                           the user what was done";

/// Cancel flags of the daemon runs in flight, by run id.
pub type Runs = Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>;

/// The task being shown: its steps so far.
struct Task {
    id: String,
    started: Instant,
    last: Instant,
    steps: u32,
    /// Hosts it acted on, in order, each once.
    sites: Vec<String>,
    /// An approval in it timed out: nobody said no.
    unanswered: bool,
}

pub struct Activity {
    relay: Arc<ExtRelay>,
    /// `(event name, data)` for the dashboard: `run_step`, `run_recap`.
    events: broadcast::Sender<(&'static str, Value)>,
    /// The tasks being shown: at most one flow or CLI task, and one per agent session.
    tasks: Mutex<Vec<Task>>,
    /// The last recaps, oldest first.
    recaps: Mutex<VecDeque<Value>>,
    /// Stop was pressed; cleared when the task ends.
    stopped: AtomicBool,
    /// Tabs the user drives now, by service tab id.
    taken: Mutex<HashSet<String>>,
    /// Cancel flags of the daemon runs in flight (shared with the service), for Stop.
    runs: Runs,
    quiet: Duration,
}

impl Activity {
    pub fn new(relay: Arc<ExtRelay>, runs: Runs, quiet: Duration) -> Self {
        Self {
            relay,
            events: broadcast::channel(256).0,
            tasks: Mutex::default(),
            recaps: Mutex::default(),
            stopped: AtomicBool::new(false),
            taken: Mutex::default(),
            runs,
            quiet,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<(&'static str, Value)> {
        self.events.subscribe()
    }

    /// Versions and an update in progress, for the dashboard's banner and Settings › Updates.
    pub fn emit_update(&self, v: Value) {
        let _ = self.events.send(("update", v));
    }

    /// The settings changed (`approvals_mode`), for the dashboard's "Approvals off" banner.
    pub fn settings(&self, v: Value) {
        let _ = self.events.send(("settings", v));
    }

    /// Shows an audited step: the outcome line of an action (attempt lines wait for it).
    /// Another task's step ends the current one first; agent sessions' tasks run side by
    /// side, each with its own recap.
    pub fn step(&self, e: &AuditEntry, tab_id: Option<i64>) {
        if e.attempt {
            return;
        }
        let status = match e.decision {
            AuditDecision::Denied | AuditDecision::Blocked => "denied",
            AuditDecision::Unanswered => "unanswered",
            _ if e.reason.as_deref().is_some_and(|r| r.starts_with("failed")) => "failed",
            _ => "ok",
        };
        let mut summary = summary(&e.action);
        // Trusted site or approvals off: say it was not asked, and why.
        if let Some(why) = e
            .reason
            .as_deref()
            .and_then(|r| r.strip_prefix("sent without asking ("))
            .and_then(|r| r.split_once(')'))
        {
            summary = format!("{summary} · sent without asking ({})", why.0);
        }
        let key = group(&e.task_id);
        let ended = {
            let mut tasks = lock(&self.tasks);
            let ended: Vec<Task> = tasks
                .extract_if(.., |t| {
                    t.id != key && !(is_session(&t.id) && is_session(&key))
                })
                .collect();
            if !tasks.iter().any(|t| t.id == key) {
                tasks.push(Task {
                    id: key.clone(),
                    started: Instant::now(),
                    last: Instant::now(),
                    steps: 0,
                    sites: Vec::new(),
                    unanswered: false,
                });
            }
            let Some(t) = tasks.iter_mut().find(|t| t.id == key) else {
                unreachable!("just added")
            };
            t.last = Instant::now();
            t.steps += 1;
            t.unanswered |= e.decision == AuditDecision::Unanswered;
            if let Some(h) = host(&e.origin)
                && !t.sites.contains(&h)
            {
                t.sites.push(h);
            }
            ended
        };
        for t in ended {
            self.recap(t, None);
        }
        let msg = RelayMsg::RunStep {
            task_id: key,
            summary,
            status: status.into(),
            tab_id,
            ts_ms: e.ts_ms,
        };
        self.emit("run_step", &msg);
        self.relay.notify(msg);
    }

    /// Ends the current task if it is `task_id`'s, with the flow its steps are saved as.
    pub fn finish(&self, task_id: &str, flow: Option<&str>) {
        let key = group(task_id);
        let ended: Vec<Task> = lock(&self.tasks).extract_if(.., |t| t.id == key).collect();
        for t in ended {
            self.recap(t, flow);
        }
    }

    /// Ends a host task that has been quiet for long enough; call it now and then.
    pub fn tick(&self) {
        let ended: Vec<Task> = lock(&self.tasks)
            .extract_if(.., |t| t.last.elapsed() >= self.quiet)
            .collect();
        for t in ended {
            self.recap(t, None);
        }
    }

    fn recap(&self, t: Task, flow: Option<&str>) {
        self.stopped.store(false, Ordering::SeqCst);
        let plural = if t.steps == 1 { "" } else { "s" };
        let mut title = match flow {
            Some(f) => format!("Ran flow {f:?}: {} step{plural}", t.steps),
            None if t.sites.is_empty() => format!("{} step{plural}", t.steps),
            None => format!("{} step{plural} on {}", t.steps, t.sites.join(", ")),
        };
        if t.unanswered {
            title.push_str(" · stopped: nobody answered an approval (timed out)");
        }
        let msg = RelayMsg::RunRecap {
            task_id: t.id,
            title,
            steps: t.steps,
            wall_ms: (t.last - t.started).as_millis() as u64,
            tokens: None,
            // Flows replay with zero model calls.
            cost_usd: flow.map(|_| 0.0),
            flow: flow.map(String::from),
            gif: None,
        };
        if let Ok(v) = serde_json::to_value(&msg) {
            let mut r = lock(&self.recaps);
            if r.len() == RECAPS_KEPT {
                r.pop_front();
            }
            r.push_back(v);
        }
        self.emit("run_recap", &msg);
        self.relay.notify(msg);
    }

    /// The last recaps, newest first.
    pub fn recaps(&self) -> Vec<Value> {
        lock(&self.recaps).iter().rev().cloned().collect()
    }

    fn emit(&self, name: &'static str, msg: &RelayMsg) {
        if let Ok(v) = serde_json::to_value(msg) {
            let _ = self.events.send((name, v));
        }
    }

    /// The user pressed Stop (side panel or the page's dock): runs in flight stop before
    /// their next step and the task's next actions are refused.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        for c in lock(&self.runs).values() {
            c.store(true, Ordering::SeqCst);
        }
        tracing::info!("stopped by the user");
    }

    /// A new task the user started (a flow from the dashboard, a schedule) is not stopped.
    pub fn resume(&self) {
        self.stopped.store(false, Ordering::SeqCst);
    }

    /// The user takes tab `tab` over (`on`) or hands it back.
    pub fn takeover(&self, tab: &str, on: bool) {
        let mut taken = lock(&self.taken);
        if on {
            taken.insert(tab.to_string());
        } else {
            taken.remove(tab);
        }
    }

    pub fn is_taken(&self, tab: &str) -> bool {
        lock(&self.taken).contains(tab)
    }

    /// Why an action on `tab` may not run now, if it may not.
    pub fn refusal(&self, tab: &str) -> Option<&'static str> {
        if self.is_taken(tab) {
            Some(PAUSED)
        } else if self.stopped.load(Ordering::SeqCst) {
            Some(STOPPED)
        } else {
            None
        }
    }
}

/// A host's actions each have their own task id (`act:mcp-s1-3`); an agent session's are
/// one task to the user (`act:s1`), and the CLI's and older hosts' are one (`act`).
fn group(task_id: &str) -> String {
    match task_id.strip_prefix("act:") {
        Some(id) => match crate::service::session_of(id) {
            Some(tag) => format!("act:{tag}"),
            None => "act".into(),
        },
        None => task_id.to_string(),
    }
}

/// An agent session's task (see `group`).
fn is_session(key: &str) -> bool {
    key.starts_with("act:")
}

pub(crate) fn host(origin: &str) -> Option<String> {
    let h = origin.split_once("://")?.1.split(['/', ':']).next()?;
    (!h.is_empty()).then(|| h.to_string())
}

/// The step as the overlay captions it: never typed values or URL paths.
fn summary(a: &Action) -> String {
    let name = match a.target() {
        Some(Target::Locator(l)) => l.name.clone().or(l.label.clone()).or(l.text_near.clone()),
        _ => None,
    };
    bagent_page::overlay::caption(a, name.as_deref())
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::{Locator, Ref};
    use bagent_relay::RelayConfig;
    use serde_json::json;

    fn activity(quiet: Duration) -> (Activity, Runs) {
        let runs = Arc::default();
        let relay = Arc::new(ExtRelay::new(RelayConfig::default()));
        (Activity::new(relay, Arc::clone(&runs), quiet), runs)
    }

    fn entry(task: &str, a: Action, d: AuditDecision, reason: Option<&str>) -> AuditEntry {
        let mut e = AuditEntry::now(task, "https://news.test", &a, d);
        e.reason = reason.map(String::from);
        e
    }

    fn click(name: &str) -> Action {
        Action::Click {
            target: Locator::role("button", name).into(),
        }
    }

    fn next(rx: &mut broadcast::Receiver<(&'static str, Value)>) -> (&'static str, Value) {
        rx.try_recv().unwrap()
    }

    #[test]
    fn host_steps_are_one_task_and_recap_when_quiet() {
        let (a, _) = activity(Duration::ZERO);
        let mut rx = a.subscribe();
        let mut attempt = entry("act:mcp-1", click("Publish"), AuditDecision::Allowed, None);
        attempt.attempt = true;
        a.step(&attempt, None);
        assert!(rx.try_recv().is_err(), "attempts wait for their outcome");
        a.step(
            &entry("act:mcp-1", click("Publish"), AuditDecision::Approved, None),
            Some(4),
        );
        let fill = Action::Fill {
            target: Ref(3).into(),
            value: "hunter2".into(),
        };
        a.step(
            &entry("act:mcp-2", fill, AuditDecision::Allowed, Some("failed: x")),
            None,
        );
        let (name, s) = next(&mut rx);
        assert_eq!(name, "run_step");
        assert_eq!(
            (
                s["task_id"].as_str(),
                s["summary"].as_str(),
                s["status"].as_str(),
                &s["tab_id"]
            ),
            (Some("act"), Some("Clicking Publish"), Some("ok"), &json!(4))
        );
        let (_, s) = next(&mut rx);
        assert_eq!(
            (s["summary"].as_str(), s["status"].as_str()),
            (Some("Typing"), Some("failed"))
        );
        assert!(!s.to_string().contains("hunter2"));
        a.tick();
        let (name, r) = next(&mut rx);
        assert_eq!(name, "run_recap");
        assert_eq!(r["title"], "2 steps on news.test");
        assert_eq!(r["steps"], 2);
        assert!(r.get("flow").is_none());
        a.tick();
        assert!(rx.try_recv().is_err(), "one recap per task");
    }

    #[test]
    fn a_step_sent_without_asking_says_why() {
        let (a, _) = activity(Duration::from_secs(60));
        let mut rx = a.subscribe();
        let why = "sent without asking (trusted site): submits a form";
        a.step(
            &entry(
                "act:mcp-1",
                click("Pay"),
                AuditDecision::Approved,
                Some(why),
            ),
            None,
        );
        let (_, s) = next(&mut rx);
        assert_eq!(
            s["summary"],
            "Clicking Pay · sent without asking (trusted site)"
        );
    }

    #[test]
    fn a_flow_recaps_when_it_ends_and_another_task_ends_the_last() {
        let (a, _) = activity(Duration::from_secs(60));
        let mut rx = a.subscribe();
        a.step(
            &entry("act:mcp-1", click("Go"), AuditDecision::Allowed, None),
            None,
        );
        a.step(
            &entry("flow:apply", click("Next"), AuditDecision::Denied, None),
            None,
        );
        next(&mut rx);
        let (name, r) = next(&mut rx);
        assert_eq!((name, r["task_id"].as_str()), ("run_recap", Some("act")));
        let (_, s) = next(&mut rx);
        assert_eq!(s["status"], "denied");
        a.tick();
        assert!(rx.try_recv().is_err(), "not quiet yet");
        a.finish("flow:other", Some("other"));
        assert!(rx.try_recv().is_err(), "not this task");
        a.finish("flow:apply", Some("apply"));
        let (_, r) = next(&mut rx);
        assert_eq!(r["title"], "Ran flow \"apply\": 1 step");
        let kept = a.recaps();
        assert_eq!((kept.len(), &kept[0]["task_id"]), (2, &json!("flow:apply")));
        assert_eq!(
            (r["flow"].as_str(), r["cost_usd"].as_f64()),
            (Some("apply"), Some(0.0))
        );
    }

    #[test]
    fn an_unanswered_approval_is_told_as_such() {
        let (a, _) = activity(Duration::ZERO);
        let mut rx = a.subscribe();
        let reason = "approval_timeout: nobody answered; nothing ran";
        a.step(
            &entry(
                "act:mcp-1",
                click("Publish"),
                AuditDecision::Unanswered,
                Some(reason),
            ),
            None,
        );
        let (_, s) = next(&mut rx);
        assert_eq!(s["status"], "unanswered");
        a.tick();
        let (name, r) = next(&mut rx);
        assert_eq!(name, "run_recap");
        assert_eq!(
            r["title"],
            "1 step on news.test · stopped: nobody answered an approval (timed out)"
        );
    }

    #[test]
    fn each_sessions_steps_are_its_own_task() {
        let (a, _) = activity(Duration::from_secs(60));
        let mut rx = a.subscribe();
        a.step(
            &entry("act:mcp-s1-1", click("Go"), AuditDecision::Allowed, None),
            None,
        );
        let reason = "approval_timeout: nobody answered; nothing ran";
        a.step(
            &entry(
                "act:mcp-s2-1",
                click("Publish"),
                AuditDecision::Unanswered,
                Some(reason),
            ),
            None,
        );
        let (_, s1) = next(&mut rx);
        let (_, s2) = next(&mut rx);
        assert_eq!(
            (&s1["task_id"], &s2["task_id"]),
            (&json!("act:s1"), &json!("act:s2"))
        );
        assert!(rx.try_recv().is_err(), "s2's step does not end s1's task");
        a.finish("act:mcp-s1-9", None);
        let (_, r) = next(&mut rx);
        assert_eq!(
            r["title"], "1 step on news.test",
            "s2's timeout is not s1's"
        );
        a.finish("act:mcp-s2-9", None);
        let (_, r) = next(&mut rx);
        assert!(
            r["title"].as_str().unwrap().contains("nobody answered"),
            "{r}"
        );
    }

    #[test]
    fn stop_cancels_runs_and_refuses_until_the_task_ends() {
        let (a, runs) = activity(Duration::ZERO);
        let c = Arc::new(AtomicBool::new(false));
        lock(&runs).insert("run-1".into(), c.clone());
        assert_eq!(a.refusal("7"), None);
        a.step(
            &entry("act:mcp-1", click("Go"), AuditDecision::Allowed, None),
            None,
        );
        a.stop();
        assert!(c.load(Ordering::SeqCst));
        assert_eq!(a.refusal("7"), Some(STOPPED));
        a.tick();
        assert_eq!(a.refusal("7"), None);
        a.stop();
        a.resume();
        assert_eq!(a.refusal("7"), None);
    }

    #[test]
    fn takeover_pauses_only_that_tab() {
        let (a, _) = activity(Duration::ZERO);
        a.takeover("7", true);
        assert_eq!(a.refusal("7"), Some(PAUSED));
        assert_eq!(a.refusal("8"), None);
        a.takeover("7", false);
        assert_eq!(a.refusal("7"), None);
    }
}
