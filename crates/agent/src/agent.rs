//! The standalone run: saved flow first (zero LLM calls), else plan on the top tier and run
//! each step on the cheapest tier that gets it done, recording a flow as it goes.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bagent_core::{
    Action, Browser, Error, Flow, Locator, Postcondition, Snapshot, SnapshotOpts, Step, Target,
    Tier,
};
use bagent_flow::{
    FlowStore, HealHook, HealRequest, Healed, Outcome, ReplayError, Replayer, StoreError,
};
use bagent_guard::{Guard, Guarded, irreversible_reason};
use bagent_llm::{ChatRequest, ChatResponse, Message, Part, Role, ToolSpec};

use crate::prompt::{self, Choice};
use crate::record::{
    derive_postcondition, fill_params, locators_for, template, url_pattern, vars_used, with_target,
};
use crate::{Metrics, Model, Router};

/// A screenshot source for the vision tier: `(media_type, base64)`. `Browser` has no
/// screenshot call, so the caller supplies one; without it the vision tier is skipped.
#[async_trait]
pub trait Screenshot: Send + Sync {
    async fn screenshot(&self) -> bagent_core::Result<(String, String)>;
}

#[derive(Debug, Clone)]
pub struct AgentOpts {
    /// Extra attempts on each tier before escalating.
    pub max_retries: u32,
    /// Plans longer than this are cut.
    pub max_steps: usize,
    /// Wait after an action before the "after" snapshot.
    pub settle: Duration,
    /// Per-step wait for locators and postconditions during replay, and its poll interval.
    pub replay_timeout: Duration,
    pub replay_poll: Duration,
    /// Profile keys the model may use as `{{profile.key}}`. Names only; values stay in the vault.
    pub profile_keys: Vec<String>,
    pub save_flows: bool,
    pub max_tokens: u32,
}

impl Default for AgentOpts {
    fn default() -> Self {
        Self {
            max_retries: 1,
            max_steps: 25,
            settle: Duration::from_millis(300),
            replay_timeout: Duration::from_secs(5),
            replay_poll: Duration::from_millis(150),
            profile_keys: Vec::new(),
            save_flows: true,
            max_tokens: 1024,
        }
    }
}

/// One task. `name` keys the saved flow; `params` become `%name%` vars in it.
#[derive(Debug, Clone, Default)]
pub struct Task {
    pub name: String,
    pub goal: String,
    pub start_url: Option<String>,
    pub params: BTreeMap<String, String>,
    /// Replay this flow by name instead of looking one up by URL.
    pub flow: Option<String>,
}

impl Task {
    pub fn new(name: &str, goal: &str) -> Self {
        Self {
            name: name.into(),
            goal: goal.into(),
            ..Self::default()
        }
    }

    pub fn start_url(mut self, url: &str) -> Self {
        self.start_url = Some(url.into());
        self
    }

    pub fn param(mut self, k: &str, v: &str) -> Self {
        self.params.insert(k.into(), v.into());
        self
    }

    pub fn flow(mut self, name: &str) -> Self {
        self.flow = Some(name.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunStatus {
    Done,
    /// The user denied an irreversible action at plan (or flow) step `step`.
    Denied {
        step: usize,
    },
    /// A captcha or bot check: the user takes over from here.
    Handover {
        reason: String,
    },
    /// The allowlist or vault refused an action.
    Blocked {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct RunReport {
    pub status: RunStatus,
    /// True when a saved flow ran (healed steps included).
    pub replayed: bool,
    /// The flow that ran or was saved.
    pub flow_id: Option<String>,
    /// Steps recorded in this run, as stored (placeholders, locators). Empty on replay.
    pub steps: Vec<Step>,
    /// Every model call of the run, heal attempts that failed included.
    pub metrics: Metrics,
    /// The flow store's `runs` row a replay wrote (it holds only healed steps' costs).
    pub flow_run_id: Option<i64>,
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Browser(#[from] Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Replay(#[from] ReplayError),
}

/// Model-side state shared by the run loop and the heal hook.
struct Brain {
    router: Router,
    opts: AgentOpts,
    screenshot: Option<Arc<dyn Screenshot>>,
}

pub struct Agent {
    brain: Arc<Brain>,
    guard: Guard,
    store: FlowStore,
}

enum StepOut {
    Done(Option<Box<Step>>),
    Stop(RunStatus),
}

impl Agent {
    pub fn new(router: Router, guard: Guard, store: FlowStore) -> Self {
        Self {
            brain: Arc::new(Brain {
                router,
                opts: AgentOpts::default(),
                screenshot: None,
            }),
            guard,
            store,
        }
    }

    pub fn opts(mut self, opts: AgentOpts) -> Self {
        self.brain_mut().opts = opts;
        self
    }

    pub fn screenshot(mut self, s: Arc<dyn Screenshot>) -> Self {
        self.brain_mut().screenshot = Some(s);
        self
    }

    fn brain_mut(&mut self) -> &mut Brain {
        Arc::get_mut(&mut self.brain).unwrap_or_else(|| unreachable!("configured before use"))
    }

    /// A heal hook for replaying flows of `task` elsewhere (e.g. host-less `flow_run`).
    pub fn heal_hook(&self, task: &Task) -> impl HealHook + use<> {
        AgentHeal {
            brain: self.brain.clone(),
            task: task.clone(),
            metrics: Arc::default(),
        }
    }

    pub async fn run(
        &self,
        browser: Arc<dyn Browser>,
        task: &Task,
    ) -> Result<RunReport, AgentError> {
        let task_id = new_id(&task.name);
        // Read before acting: a version saved meanwhile (dashboard edit, another run) is
        // never overwritten by this run's recording.
        let existing = self
            .store
            .by_name(&task.name)
            .await?
            .map(|f| (f.id, f.version));
        let g = self
            .guard
            .clone()
            .stop_on_captcha(true)
            .wrap(browser, task_id);
        let mut steps = Vec::new();
        let mut metrics = Metrics::default();
        let report = |status, steps, metrics| RunReport {
            status,
            replayed: false,
            flow_id: None,
            steps,
            metrics,
            flow_run_id: None,
        };

        if let Some(url) = &task.start_url {
            let nav = Action::Navigate { url: url.clone() };
            if let Err(e) = g.act(&fill_params(&nav, &task.params)).await {
                return stop_for(&g, e).map(|s| report(s, steps, metrics));
            }
            steps.push(Step {
                action: template(&nav, &task.params),
                locators: vec![],
                postcondition: Some(template(
                    &Postcondition::UrlMatches(url_pattern(url)),
                    &task.params,
                )),
                irreversible: false,
                note: None,
            });
        }
        let start_url = g.url().await?;

        if let Some(flow) = self.find_flow(&start_url, task).await?
            && flow.vars.iter().all(|v| task.params.contains_key(v))
        {
            return self.replay(&g, task, flow).await;
        }

        let snap = match self.snapshot(&g).await {
            Ok(s) => s,
            Err(e) => return stop_for(&g, e).map(|s| report(s, steps, metrics)),
        };
        let Some(plan) = self.brain.plan(task, &snap, &mut metrics).await else {
            let reason = "planner returned no plan".to_string();
            return Ok(report(RunStatus::Failed { reason }, steps, metrics));
        };
        let n = plan.len().min(self.brain.opts.max_steps);
        let mut last = None;
        for (i, goal) in plan.iter().take(n).enumerate() {
            let out = self
                .brain
                .step(&g, task, (i, n, goal), &mut last, &mut metrics)
                .await;
            match out {
                Ok(StepOut::Done(step)) => steps.extend(step.map(|s| *s)),
                Ok(StepOut::Stop(status)) => return Ok(report(status, steps, metrics)),
                Err(e) => return stop_for(&g, e).map(|s| report(s, steps, metrics)),
            }
        }

        let flow_id = if self.brain.opts.save_flows {
            Some(self.save(task, &start_url, &steps, existing).await?)
        } else {
            None
        };
        Ok(RunReport {
            flow_id,
            ..report(RunStatus::Done, steps, metrics)
        })
    }

    async fn snapshot(&self, g: &Guarded) -> bagent_core::Result<Snapshot> {
        g.snapshot(&interactive()).await
    }

    /// The named flow, else a flow for this URL saved under the task's name. URL alone is not
    /// enough: two tasks on one page must not replay each other's flows.
    async fn find_flow(&self, url: &str, task: &Task) -> Result<Option<Flow>, AgentError> {
        if let Some(name) = &task.flow {
            return Ok(self.store.by_name(name).await?);
        }
        let found = self.store.match_url(url).await?;
        Ok(found.into_iter().find(|f| f.name == task.name))
    }

    async fn replay(&self, g: &Guarded, task: &Task, flow: Flow) -> Result<RunReport, AgentError> {
        let heal = AgentHeal {
            brain: self.brain.clone(),
            task: task.clone(),
            metrics: Arc::default(),
        };
        let o = &self.brain.opts;
        let replayer = Replayer::new(g, g, &heal, &self.store, &irreversible_reason)
            .timing(o.replay_timeout, o.replay_poll);
        let vars: HashMap<_, _> = task.params.clone().into_iter().collect();
        let result = replayer.run(&flow, &vars).await;
        let metrics = *heal.metrics.lock().unwrap_or_else(|p| p.into_inner());
        let flow_run_id = result.as_ref().ok().and_then(|r| r.run.id);
        let status = match result {
            Ok(rep) => match rep.outcome {
                Outcome::Done => RunStatus::Done,
                // The guard audited the deny.
                Outcome::Denied { step_index } => RunStatus::Denied { step: step_index },
                // A step the live guard asked about, and the user denied, fails to act.
                Outcome::NeedsHeal(req) if g.user_denied() => RunStatus::Denied {
                    step: req.step_index,
                },
                Outcome::NeedsHeal(req) => RunStatus::Failed {
                    reason: format!(
                        "step {} could not be healed: {}",
                        req.step_index, req.reason
                    ),
                },
            },
            Err(ReplayError::Browser(e)) => stop_for(g, e)?,
            Err(e) => return Err(e.into()),
        };
        Ok(RunReport {
            status,
            replayed: true,
            flow_id: Some(flow.id),
            steps: Vec::new(),
            metrics,
            flow_run_id,
        })
    }

    /// Saves a new flow, or a new version of `existing` (the `(id, version)` stored under the
    /// task's name when the run started) with this run's vars and URL pattern. A version saved
    /// since then is a `VersionConflict`, and nothing is written.
    async fn save(
        &self,
        task: &Task,
        start_url: &str,
        steps: &[Step],
        existing: Option<(String, u32)>,
    ) -> Result<String, AgentError> {
        let patterns = vec![template(&url_pattern(start_url), &task.params)];
        let vars = vars_used(&steps, &task.params);
        if let Some((id, version)) = existing {
            self.store
                .replace_if(&id, version, steps.to_vec(), &patterns, &vars)
                .await?;
            return Ok(id);
        }
        let now = unix_now();
        let flow = Flow {
            id: new_id(&task.name),
            name: task.name.clone(),
            version: 1,
            url_patterns: patterns,
            vars,
            steps: steps.to_vec(),
            created_at: now,
            updated_at: now,
        };
        self.store.insert(&flow).await?;
        Ok(flow.id)
    }
}

impl Brain {
    /// Escalation order. Vision needs a screenshot source.
    fn tiers(&self) -> Vec<Tier> {
        let mut t = vec![Tier::Cheap, Tier::Top];
        if self.screenshot.is_some() {
            t.push(Tier::Vision);
        }
        t
    }

    async fn call(
        &self,
        model: &Model,
        system: &str,
        tools: Vec<ToolSpec>,
        content: Vec<Part>,
        metrics: &mut Metrics,
    ) -> bagent_llm::Result<ChatResponse> {
        let mut req = ChatRequest::new(
            model.model.clone(),
            vec![Message {
                role: Role::User,
                content,
            }],
        );
        req.system = Some(system.into());
        req.tools = tools;
        req.max_tokens = self.opts.max_tokens;
        req.cache = true;
        let resp = model.provider.chat(&req).await?;
        metrics.add(&model.model, &resp.usage);
        Ok(resp)
    }

    fn header(&self, task: &Task) -> String {
        prompt::task_block(&task.goal, &task.params, &self.opts.profile_keys)
    }

    async fn plan(
        &self,
        task: &Task,
        snap: &Snapshot,
        metrics: &mut Metrics,
    ) -> Option<Vec<String>> {
        let model = self
            .router
            .pick(Tier::Top)
            .or(self.router.pick(Tier::Cheap))?;
        let text = format!("{}Page:\n{}", self.header(task), prompt::page_block(snap));
        let resp = self
            .call(
                model,
                prompt::PLANNER,
                prompt::planner_tools(),
                vec![Part::Text(text)],
                metrics,
            )
            .await
            .ok()?;
        prompt::parse_plan(&resp)
    }

    /// Asks the executor on `tier` for one action against `snap`.
    async fn choose(
        &self,
        tier: Tier,
        model: &Model,
        text: String,
        metrics: &mut Metrics,
    ) -> Result<Choice, String> {
        let mut content = vec![Part::Text(text)];
        if tier == Tier::Vision
            && let Some(s) = &self.screenshot
        {
            let (media_type, data) = s.screenshot().await.map_err(|e| e.to_string())?;
            content.push(Part::Image { media_type, data });
        }
        let resp = self
            .call(
                model,
                prompt::EXECUTOR,
                prompt::executor_tools(),
                content,
                metrics,
            )
            .await
            .map_err(|e| format!("model error: {e}"))?;
        prompt::parse_choice(&resp)
    }

    fn executor_text(
        &self,
        task: &Task,
        step: &str,
        feedback: Option<&str>,
        snap: &Snapshot,
    ) -> String {
        let mut t = format!("{}Current step: {step}\n", self.header(task));
        if let Some(f) = feedback {
            t.push_str(&format!("A previous attempt failed: {f}\n"));
        }
        t.push_str("Page:\n");
        t.push_str(&prompt::page_block(snap));
        t
    }

    /// One plan step: choose, guard, act, verify; on failure retry, then escalate a tier.
    async fn step(
        &self,
        g: &Guarded,
        task: &Task,
        (i, n, goal): (usize, usize, &String),
        last: &mut Option<Step>,
        metrics: &mut Metrics,
    ) -> Result<StepOut, Error> {
        let label = format!("{}/{n}: {goal}", i + 1);
        let mut feedback: Option<String> = None;
        for tier in self.tiers() {
            let Some(model) = self.router.pick(tier) else {
                continue;
            };
            for _ in 0..=self.opts.max_retries {
                let before = g.snapshot(&interactive()).await?;
                let text = self.executor_text(task, &label, feedback.as_deref(), &before);
                let action = match self.choose(tier, model, text, metrics).await {
                    Ok(Choice::Act(a)) => a,
                    Ok(Choice::StepDone) => return Ok(StepOut::Done(None)),
                    Ok(Choice::Cannot(r)) => {
                        feedback = Some(format!("the model said it cannot: {r}"));
                        continue;
                    }
                    Err(f) => {
                        feedback = Some(f);
                        continue;
                    }
                };
                let info = match action.target() {
                    Some(Target::Ref(r)) => match before.get(*r) {
                        Some(info) => Some(info.clone()),
                        None => {
                            feedback = Some(format!("there is no element {} on the page", r.id()));
                            continue;
                        }
                    },
                    _ => None,
                };
                let locators = info
                    .as_ref()
                    .map(|i| template(&locators_for(&before, i.r#ref), &task.params))
                    .unwrap_or_default();
                let stored = template(&with_target(&action, locators.first()), &task.params);

                let probe = Step {
                    action: action.clone(),
                    locators: locators.clone(),
                    postcondition: None,
                    irreversible: false,
                    note: None,
                };
                let named = irreversible_reason(&probe, last.as_ref(), Some(&before)).is_some();
                // The guard judges the live element and asks; the recorded flag also keeps
                // what the snapshot names say, so replay asks at least as often.
                let gated = match g.act_judged(&fill_params(&action, &task.params)).await {
                    Ok((_, gated)) => gated,
                    Err(_) if g.user_denied() => {
                        return Ok(StepOut::Stop(RunStatus::Denied { step: i }));
                    }
                    // An error after dispatch (e.g. a settle timeout) does not mean it did not
                    // run; repeating a submit could submit or pay twice. The guard says so for
                    // actions the user approved; the snapshot names for the rest.
                    Err(e) if e.may_have_run() || (named && !matches!(e, Error::Denied(_))) => {
                        return Ok(StepOut::Stop(RunStatus::Failed {
                            reason: format!(
                                "step {label}: the irreversible action failed ({e}) but may have \
                                 run; not retried"
                            ),
                        }));
                    }
                    Err(e @ Error::Denied(_)) => return Err(e),
                    Err(e) => {
                        feedback = Some(format!("the action failed: {e}"));
                        continue;
                    }
                };
                let irreversible = gated.is_some() || named;
                // What has focus for a later Enter/Space, with its role even when unnamed.
                let mut focus = probe;
                focus.locators.extend(info.as_ref().map(|i| Locator {
                    role: Some(i.role.clone()),
                    ..Locator::default()
                }));
                *last = Some(focus);
                if !self.opts.settle.is_zero() {
                    tokio::time::sleep(self.opts.settle).await;
                }
                let after = g.snapshot(&interactive()).await?;
                let post = derive_postcondition(&stored, locators.first(), &before, &after);
                let ok = match &post {
                    Some(pc) => g.check(&fill_params(pc, &task.params)).await?,
                    None => self.verify(task, &label, &after, metrics).await,
                };
                if !ok && gated.is_some() {
                    // It already ran with the user's approval; trying again could submit or
                    // pay twice. Replay stops the same way.
                    return Ok(StepOut::Stop(RunStatus::Failed {
                        reason: format!(
                            "step {label}: the approved action ran but its effect did not show; \
                             not retried"
                        ),
                    }));
                }
                if !ok {
                    feedback = Some("the action ran but the step's effect did not show".into());
                    continue;
                }
                return Ok(StepOut::Done(Some(Box::new(Step {
                    action: stored,
                    locators,
                    postcondition: post,
                    irreversible,
                    note: Some(goal.clone()),
                }))));
            }
        }
        let reason = feedback.unwrap_or_else(|| "no model configured".into());
        Ok(StepOut::Stop(RunStatus::Failed {
            reason: format!("step {label}: {reason}"),
        }))
    }

    /// Cheap-tier check, used only when the step left no structural trace to check.
    async fn verify(
        &self,
        task: &Task,
        label: &str,
        after: &Snapshot,
        metrics: &mut Metrics,
    ) -> bool {
        let Some(model) = self.router.pick(Tier::Cheap) else {
            return false;
        };
        let text = format!(
            "{}Step to check: {label}\nPage after the step:\n{}",
            self.header(task),
            prompt::page_block(after)
        );
        match self
            .call(
                model,
                prompt::VERIFIER,
                prompt::verifier_tools(),
                vec![Part::Text(text)],
                metrics,
            )
            .await
        {
            Ok(resp) => prompt::parse_verdict(&resp).0,
            Err(_) => false,
        }
    }
}

/// Heals one failed replay step by asking the executor, escalating tiers, for the element
/// the stored action should now target. It never acts; replay runs and checks the result.
struct AgentHeal {
    brain: Arc<Brain>,
    task: Task,
    metrics: Arc<Mutex<Metrics>>,
}

#[async_trait]
impl HealHook for AgentHeal {
    async fn heal(&self, req: &HealRequest) -> bagent_core::Result<Option<Healed>> {
        let b = &self.brain;
        let stored = serde_json::to_string(&req.step.action)?;
        let goal = req.step.note.clone().unwrap_or_else(|| stored.clone());
        let mut feedback = format!(
            "replaying the saved action {stored} failed ({}); pick the element it should act on now",
            req.reason
        );
        let mut local = Metrics::default();
        let mut healed = None;
        'tiers: for tier in b.tiers() {
            let Some(model) = b.router.pick(tier) else {
                continue;
            };
            for _ in 0..=b.opts.max_retries {
                let text = b.executor_text(&self.task, &goal, Some(&feedback), &req.snapshot);
                let action = match b.choose(tier, model, text, &mut local).await {
                    Ok(Choice::Act(a)) => a,
                    Ok(Choice::StepDone) => {
                        feedback = "the step is not done; the saved action still has to run".into();
                        continue;
                    }
                    Ok(Choice::Cannot(r)) => {
                        feedback = format!("the model said it cannot: {r}");
                        continue;
                    }
                    Err(f) => {
                        feedback = f;
                        continue;
                    }
                };
                let r = match action.target() {
                    Some(Target::Ref(r)) if req.snapshot.get(*r).is_some() => Some(*r),
                    Some(Target::Ref(r)) => {
                        feedback = format!("there is no element {} on the page", r.id());
                        continue;
                    }
                    _ => None,
                };
                let locators = r
                    .map(|r| template(&locators_for(&req.snapshot, r), &self.task.params))
                    .unwrap_or_default();
                // Keep the stored values (placeholders); only the target moves.
                let new_action = match (req.step.action.target(), r) {
                    (Some(_), Some(_)) => with_target(&req.step.action, locators.first()),
                    _ => template(&with_target(&action, locators.first()), &self.task.params),
                };
                // A check on the old element (a fill's ValueEquals) follows it to the new one.
                let postcondition = match locators.first() {
                    Some(to) => req
                        .step
                        .postcondition
                        .clone()
                        .map(|p| retarget(p, &own_locators(&req.step), to)),
                    None => req.step.postcondition.clone(),
                };
                let mut step = Step {
                    action: new_action,
                    locators,
                    postcondition,
                    ..req.step.clone()
                };
                let probe = Step {
                    action: action.clone(),
                    ..step.clone()
                };
                step.irreversible |=
                    irreversible_reason(&probe, None, Some(&req.snapshot)).is_some();
                healed = Some(step);
                break 'tiers;
            }
        }
        self.metrics
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .merge(&local);
        Ok(healed.map(|step| Healed {
            step,
            llm_calls: local.llm_calls,
            tokens: local.tokens(),
            cost_usd: local.cost_usd,
        }))
    }
}

/// The locators a step finds its element by: its list, else the action's own locator.
fn own_locators(step: &Step) -> Vec<Locator> {
    match step.action.target() {
        Some(Target::Locator(l)) if step.locators.is_empty() => vec![l.clone()],
        _ => step.locators.clone(),
    }
}

/// `p` with every locator in `from` replaced by `to`.
fn retarget(p: Postcondition, from: &[Locator], to: &Locator) -> Postcondition {
    let swap = |l: Locator| if from.contains(&l) { to.clone() } else { l };
    match p {
        Postcondition::ElementPresent(l) => Postcondition::ElementPresent(swap(l)),
        Postcondition::ElementAbsent(l) => Postcondition::ElementAbsent(swap(l)),
        Postcondition::TextContains { target, text } => Postcondition::TextContains {
            target: target.map(swap),
            text,
        },
        Postcondition::ValueEquals { target, value } => Postcondition::ValueEquals {
            target: swap(target),
            value,
        },
        Postcondition::Any(ps) => {
            Postcondition::Any(ps.into_iter().map(|p| retarget(p, from, to)).collect())
        }
        Postcondition::All(ps) => {
            Postcondition::All(ps.into_iter().map(|p| retarget(p, from, to)).collect())
        }
        p @ Postcondition::UrlMatches(_) => p,
    }
}

/// Maps a guard refusal to a run status: captcha -> handover, allowlist/vault -> blocked.
fn stop_for(g: &Guarded, e: Error) -> Result<RunStatus, AgentError> {
    if let Some(kind) = g.captcha() {
        return Ok(RunStatus::Handover {
            reason: format!("{kind:?} on the page; please take over"),
        });
    }
    match e {
        Error::Denied(reason) => Ok(RunStatus::Blocked { reason }),
        e => Err(e.into()),
    }
}

fn interactive() -> SnapshotOpts {
    SnapshotOpts {
        interactive: true,
        ..SnapshotOpts::default()
    }
}

/// Seconds since the Unix epoch.
pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// `slug-<hex nanos>`: unique enough for one user's flows and task ids.
pub fn new_id(name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{}-{nanos:x}", slug.trim_matches('-'))
}
