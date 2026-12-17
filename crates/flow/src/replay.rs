//! Zero-LLM replay of a stored flow. A step that cannot be located, errors, or fails its
//! postcondition stops the run and goes to a `HealHook`; a healed step that then passes is
//! saved as a new flow version (ADR 0004).
//!
//! Locating and postconditions are polled (`Replayer::timing`, default 5s every 150ms)
//! because real pages render and update asynchronously.
//!
//! How `Step` is used here: a step that acts on an element is found only through
//! `Step::locators` (or the action's own `Target::Locator` when that list is empty).
//! Snapshot refs do not survive a page load, so recorders must always store locators; a
//! step recorded with only a `Target::Ref` and no locators is a recorder bug, and replay
//! sends it straight to the heal hook.
//!
//! Tab actions (`OpenTab`, `SwitchTab`, `CloseTab`) are ordinary steps: the browser runs
//! them by the flow's tab alias, and their postcondition is checked on the tab they leave
//! current.
//!
//! Confirmation: a step is confirmed before it acts when its stored flag OR the injected
//! `Classify` (`bagent_guard::irreversible_reason` in production) says it is irreversible,
//! so an imported or host-saved step with a dropped flag still asks. Heals keep the old flag
//! and are re-classified. A step confirmed before it acted (by the replayer, or by the live
//! guard through `Browser::act_confirmed`) that then errors or fails its postcondition is
//! never healed and re-run (that could submit or pay twice); it returns `NeedsHeal` saying
//! the action may have run.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bagent_core::{
    Action, Browser, Code, Confirm, ConfirmRequest, Decision, Flow, Locator, Postcondition,
    Snapshot, SnapshotOpts, Step, Target,
};

use crate::vars::injected_vars;
use crate::{FlowStore, Located, RunRecord, StoreError, resolve, substitute};

/// How long a step waits for its element to appear and for its postcondition to hold.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
pub const DEFAULT_POLL: Duration = Duration::from_millis(150);

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("missing vars: {}", .0.join(", "))]
    MissingVars(Vec<String>),
    /// Values may not contain `{{`: vault placeholders are resolved after vars, so a value
    /// like `{{profile.password}}` would put the secret wherever the var goes.
    #[error("var values may not contain '{{{{': {}", .0.join(", "))]
    UnsafeVars(Vec<String>),
    #[error("no step {0} in flow")]
    StepIndex(usize),
    #[error(transparent)]
    Browser(#[from] bagent_core::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// What a heal hook gets: the failing step as stored (placeholders intact), the page as it
/// is now, and the postcondition that failed (None when the step could not be located or
/// the action itself errored; `reason` says which).
#[derive(Debug, Clone, PartialEq)]
pub struct HealRequest {
    pub step_index: usize,
    pub step: Step,
    pub snapshot: Snapshot,
    pub failed: Option<Postcondition>,
    pub reason: String,
}

/// A replacement step (with `%var%` placeholders, as it should be stored) and what finding
/// it cost.
#[derive(Debug, Clone, PartialEq)]
pub struct Healed {
    pub step: Step,
    pub llm_calls: u32,
    pub tokens: u64,
    pub cost_usd: f64,
}

/// Says why a step is irreversible, or None, from the step (target already located),
/// the step before it (what has focus) and the page when the step was located.
pub type Classify = dyn Fn(&Step, Option<&Step>, Option<&Snapshot>) -> Option<String> + Send + Sync;

/// Standalone mode escalates to a model here; host mode returns None so the request goes
/// back to the host, which later calls `apply_heals`.
#[async_trait]
pub trait HealHook: Send + Sync {
    async fn heal(&self, req: &HealRequest) -> bagent_core::Result<Option<Healed>>;
}

/// Never heals: every failure is returned as `Outcome::NeedsHeal`.
pub struct NoHeal;

#[async_trait]
impl HealHook for NoHeal {
    async fn heal(&self, _: &HealRequest) -> bagent_core::Result<Option<Healed>> {
        Ok(None)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done,
    NeedsHeal(Box<HealRequest>),
    /// The user denied an irreversible step; nothing after it ran.
    Denied {
        step_index: usize,
    },
}

#[derive(Debug)]
pub struct ReplayReport {
    pub outcome: Outcome,
    /// The stored run, with its id.
    pub run: RunRecord,
    /// The flow after the run: a new version if any step was healed.
    pub flow: Flow,
}

enum StepResult {
    Passed {
        /// The step was confirmed as irreversible.
        gated: bool,
    },
    Denied,
    Failed {
        /// True when the action ran but the step postcondition did not hold.
        postcondition: bool,
        /// The action was confirmed and sent: it may have run, so it is never retried.
        gated: bool,
        reason: String,
    },
}

pub struct Replayer<'a> {
    browser: &'a dyn Browser,
    confirm: &'a dyn Confirm,
    heal: &'a dyn HealHook,
    store: &'a FlowStore,
    classify: &'a Classify,
    timeout: Duration,
    poll: Duration,
}

impl<'a> Replayer<'a> {
    pub fn new(
        browser: &'a dyn Browser,
        confirm: &'a dyn Confirm,
        heal: &'a dyn HealHook,
        store: &'a FlowStore,
        classify: &'a Classify,
    ) -> Self {
        Self {
            browser,
            confirm,
            heal,
            store,
            classify,
            timeout: DEFAULT_TIMEOUT,
            poll: DEFAULT_POLL,
        }
    }

    /// Per-step wait for locating and for the postcondition, and the interval between tries.
    pub fn timing(mut self, timeout: Duration, poll: Duration) -> Self {
        self.timeout = timeout;
        self.poll = poll;
        self
    }

    /// Replays `flow` with `vars`. Missing vars fail before any action and record no run;
    /// otherwise the run is recorded whatever the outcome.
    pub async fn run(
        &self,
        flow: &Flow,
        vars: &HashMap<String, String>,
    ) -> Result<ReplayReport, ReplayError> {
        let mut steps = Vec::with_capacity(flow.steps.len());
        let mut missing = BTreeSet::new();
        let mut injected = BTreeSet::new();
        for s in &flow.steps {
            match substitute(s, vars) {
                Ok(live) => {
                    injected.extend(injected_vars(s, &live));
                    steps.push(live);
                }
                Err(ReplayError::MissingVars(v)) => missing.extend(v),
                Err(e) => return Err(e),
            }
        }
        if !injected.is_empty() {
            return Err(ReplayError::UnsafeVars(injected.into_iter().collect()));
        }
        // Checked on every value, used or not: a later edit could start using it.
        let mut unsafe_vars: Vec<String> = vars
            .iter()
            .filter(|(_, v)| v.contains("{{"))
            .map(|(k, _)| k.clone())
            .collect();
        if !unsafe_vars.is_empty() {
            unsafe_vars.sort();
            return Err(ReplayError::UnsafeVars(unsafe_vars));
        }
        if !missing.is_empty() {
            return Err(ReplayError::MissingVars(missing.into_iter().collect()));
        }

        let mut run = RunRecord {
            flow_id: flow.id.clone(),
            flow_version: flow.version,
            started_at: now(),
            ..RunRecord::default()
        };
        let mut heals = Vec::new();
        let result = self.execute(flow, &steps, vars, &mut run, &mut heals).await;

        run.healed_steps = u32::try_from(heals.len()).unwrap_or(u32::MAX);
        let patched = if heals.is_empty() {
            None
        } else {
            Some(apply_heals(self.store, &flow.id, flow.version, heals, self.classify).await)
        };
        run.finished_at = Some(now());
        match &result {
            Ok(Outcome::Done) => run.ok = true,
            Ok(Outcome::NeedsHeal(req)) => {
                run.error = Some(format!("step {}: {}", req.step_index, req.reason));
            }
            Ok(Outcome::Denied { step_index }) => {
                run.error = Some(format!("step {step_index}: denied by user"));
            }
            Err(e) => run.error = Some(e.to_string()),
        }
        run.id = Some(self.store.record_run(&run).await?);
        let outcome = result?;
        let flow = match patched {
            Some(f) => f?,
            None => flow.clone(),
        };
        Ok(ReplayReport { outcome, run, flow })
    }

    async fn execute(
        &self,
        flow: &Flow,
        steps: &[Step],
        vars: &HashMap<String, String>,
        run: &mut RunRecord,
        heals: &mut Vec<(usize, Step)>,
    ) -> Result<Outcome, ReplayError> {
        for (i, (stored, step)) in flow.steps.iter().zip(steps).enumerate() {
            let prev = i.checked_sub(1).and_then(|p| steps.get(p));
            let (failed, reason) = match self.step(step, prev).await? {
                StepResult::Passed { .. } => continue,
                StepResult::Denied => return Ok(Outcome::Denied { step_index: i }),
                StepResult::Failed {
                    postcondition,
                    gated,
                    reason,
                } => {
                    let failed = step.postcondition.clone().filter(|_| postcondition);
                    if gated {
                        // The confirmed action was sent; acting again could repeat it.
                        let reason = format!(
                            "{reason}: the confirmed action may have run; not retried, check the \
                             page"
                        );
                        let req = self.request(i, stored.clone(), failed, reason).await?;
                        return Ok(Outcome::NeedsHeal(Box::new(req)));
                    }
                    (failed, reason)
                }
            };
            let req = self.request(i, stored.clone(), failed, reason).await?;
            let Some(healed) = self.heal.heal(&req).await? else {
                return Ok(Outcome::NeedsHeal(Box::new(req)));
            };
            run.llm_calls += healed.llm_calls;
            run.tokens += healed.tokens;
            run.cost_usd += healed.cost_usd;
            // A heal must never drop the confirmation an irreversible step needs.
            let mut fixed = healed.step;
            fixed.irreversible |= stored.irreversible;
            let live = substitute(&fixed, vars)?;
            let unsafe_vars = injected_vars(&fixed, &live);
            if !unsafe_vars.is_empty() {
                return Err(ReplayError::UnsafeVars(unsafe_vars));
            }
            match self.step(&live, prev).await? {
                StepResult::Passed { gated } => {
                    fixed.irreversible |= gated;
                    heals.push((i, fixed));
                }
                StepResult::Denied => return Ok(Outcome::Denied { step_index: i }),
                StepResult::Failed {
                    postcondition,
                    reason,
                    ..
                } => {
                    let failed = live.postcondition.clone().filter(|_| postcondition);
                    let req = self.request(i, fixed, failed, reason).await?;
                    return Ok(Outcome::NeedsHeal(Box::new(req)));
                }
            }
        }
        Ok(Outcome::Done)
    }

    /// Locates, confirms if irreversible, acts, then checks the postcondition. `prev` is the
    /// step before it (live), for the classifier.
    async fn step(&self, step: &Step, prev: Option<&Step>) -> Result<StepResult, ReplayError> {
        let mut action = step.action.clone();
        let mut matched = None;
        let mut snap = None;
        if let Some(target) = target_mut(&mut action) {
            let locators = match (&step.locators[..], &*target) {
                ([], Target::Locator(l)) => vec![l.clone()],
                // A recorded ref is stale on replay; only stored locators can find the element.
                ([], Target::Ref(_)) => vec![],
                (ls, _) => ls.to_vec(),
            };
            let Some((found, page)) = self.locate(&locators).await? else {
                return Ok(StepResult::Failed {
                    postcondition: false,
                    gated: false,
                    reason: "no locator matched".into(),
                });
            };
            matched = locators.get(found.index).cloned();
            *target = found.target;
            snap = Some(page);
        }
        let live = Step {
            action: action.clone(),
            ..step.clone()
        };
        let classified = (self.classify)(&live, prev, snap.as_ref());
        let gated = step.irreversible || classified.is_some();
        if gated {
            let req = ConfirmRequest {
                learned: None,
                summary: summary(&step.action, matched.as_ref()),
                origin: origin(&self.browser.url().await?),
                reason: step
                    .note
                    .clone()
                    .or(classified)
                    .unwrap_or_else(|| "irreversible step".into()),
                // Flow vars are substituted, vault placeholders are not; the confirming
                // `Confirm` (the daemon's guard) knows the task and run.
                action: action.clone(),
                run_id: None,
                task_id: String::new(),
                sending: None,
                revealed: None,
            };
            if self.confirm.confirm(&req).await? == Decision::Deny {
                return Ok(StepResult::Denied);
            }
        }
        let gated = match self.browser.act_confirmed(&action).await {
            Ok((_, live_gated)) => gated || live_gated,
            // The live guard asked the user: their "no", or no answer, ends the run as if the
            // replayer had asked; neither is the step failing, so neither is healed.
            Err(e) if e.code() == Some(Code::DeniedByUser) => return Ok(StepResult::Denied),
            Err(e) if e.code() == Some(Code::ApprovalTimeout) => return Err(e.into()),
            Err(e) => {
                return Ok(StepResult::Failed {
                    postcondition: false,
                    // A refusal (`Denied`) stopped it before it was sent.
                    gated: e.may_have_run()
                        || (gated && !matches!(e, bagent_core::Error::Denied(_))),
                    reason: format!("action failed: {}", error_kind(&e)),
                });
            }
        };
        if let Some(cond) = &step.postcondition
            && !self.holds(cond).await?
        {
            return Ok(StepResult::Failed {
                postcondition: true,
                gated,
                reason: "postcondition failed".into(),
            });
        }
        Ok(StepResult::Passed { gated })
    }

    /// Snapshot + resolve until an element is found or the step times out. Returns the
    /// snapshot it was found in, too.
    async fn locate(
        &self,
        locators: &[Locator],
    ) -> Result<Option<(Located, Snapshot)>, ReplayError> {
        if locators.is_empty() {
            return Ok(None);
        }
        self.poll_until(async || {
            let snap = self.browser.snapshot(&SnapshotOpts::default()).await?;
            let found = resolve(self.browser, &snap, locators).await?;
            Ok(found.map(|f| (f, snap)))
        })
        .await
    }

    /// Re-checks `cond` until it holds or the step times out; pages update asynchronously.
    async fn holds(&self, cond: &Postcondition) -> Result<bool, ReplayError> {
        let held = self
            .poll_until(async || Ok(self.browser.check(cond).await?.then_some(())))
            .await?;
        Ok(held.is_some())
    }

    /// Runs `f` (at least once) until it yields a value or `timeout` has passed.
    async fn poll_until<T>(
        &self,
        mut f: impl AsyncFnMut() -> Result<Option<T>, ReplayError>,
    ) -> Result<Option<T>, ReplayError> {
        let deadline = tokio::time::Instant::now() + self.timeout;
        loop {
            if let Some(v) = f().await? {
                return Ok(Some(v));
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(None);
            }
            tokio::time::sleep(self.poll).await;
        }
    }

    async fn request(
        &self,
        step_index: usize,
        step: Step,
        failed: Option<Postcondition>,
        reason: String,
    ) -> Result<HealRequest, ReplayError> {
        Ok(HealRequest {
            step_index,
            step,
            snapshot: self.browser.snapshot(&SnapshotOpts::default()).await?,
            failed,
            reason,
        })
    }
}

/// Replaces steps by index in `version` (the version the run replayed) and saves the
/// result as the next version. Fails with `StoreError::VersionConflict` if the flow has
/// moved on since. A replaced step keeps the old step's irreversible flag and is
/// re-classified, so a heal can never drop a confirmation.
pub async fn apply_heals(
    store: &FlowStore,
    flow_id: &str,
    version: u32,
    heals: Vec<(usize, Step)>,
    classify: &Classify,
) -> Result<Flow, ReplayError> {
    let mut flow = store
        .get_version(flow_id, version)
        .await?
        .ok_or_else(|| StoreError::NotFound(flow_id.into()))?;
    for (i, mut step) in heals {
        let old = flow.steps.get(i).ok_or(ReplayError::StepIndex(i))?;
        step.irreversible |= old.irreversible;
        let prev = i.checked_sub(1).and_then(|p| flow.steps.get(p));
        step.irreversible |= classify(&step, prev, None).is_some();
        flow.steps[i] = step;
    }
    Ok(store.patch_if(flow_id, version, flow.steps).await?)
}

/// What kind of error an action hit, without its message: messages can carry resolved
/// values (a filled secret, a vault file path) and this text is stored and sent to models.
fn error_kind(e: &bagent_core::Error) -> String {
    use bagent_core::Error as E;
    match e {
        E::Parse(_) => "parse error".into(),
        E::Locator(_) => "invalid locator".into(),
        E::Cdp { code, .. } => format!("cdp error {code}"),
        E::Transport(_) => "transport error".into(),
        E::Timeout(_) => "timed out".into(),
        E::NotFound(_) => "element not found".into(),
        e if e.may_have_run() => "sent, then errored".into(),
        E::Denied(_) => "denied".into(),
        E::Io(_) => "io error".into(),
        E::Json(_) => "json error".into(),
        E::Refused(_) => "refused".into(),
        E::Extension(_) => "extension error".into(),
        E::Other(_) => "error".into(),
    }
}

fn target_mut(action: &mut Action) -> Option<&mut Target> {
    match action {
        Action::Click { target }
        | Action::Fill { target, .. }
        | Action::Type { target, .. }
        | Action::Select { target, .. }
        | Action::Check { target, .. }
        | Action::Upload { target, .. } => Some(target),
        Action::Scroll { target, .. } => target.as_mut(),
        Action::Navigate { .. }
        | Action::Press { .. }
        | Action::Wait { .. }
        | Action::OpenTab { .. }
        | Action::SwitchTab { .. }
        | Action::CloseTab { .. } => None,
    }
}

/// e.g. `click "Submit application"`, for the confirmation prompt.
fn summary(action: &Action, locator: Option<&Locator>) -> String {
    let kind = serde_json::to_value(action)
        .ok()
        .and_then(|v| v["action"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let what = locator.and_then(|l| {
        [&l.name, &l.label, &l.text_near, &l.css, &l.xpath]
            .into_iter()
            .find_map(|f| f.clone())
    });
    match what {
        Some(w) => format!("{kind} {w:?}"),
        None => kind,
    }
}

/// `scheme://host[:port]` of a URL, or the input unchanged if it has no scheme.
fn origin(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            format!("{scheme}://{host}")
        }
        None => url.to_string(),
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
