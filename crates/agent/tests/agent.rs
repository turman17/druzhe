//! The standalone agent against a scripted fake `LlmProvider` and a fake `Browser`: flow-first
//! replay, plan/execute/verify, escalation, guard rules, recording and metrics.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bagent_agent::{
    Agent, AgentOpts, Caps, Guard, Model, Router, RunReport, RunStatus, Screenshot, Task,
};
use bagent_core::{
    ActOutcome, Action, Browser, Confirm, ConfirmRequest, Decision, Element, Flow, Locator,
    Postcondition, Ref, RefInfo, Snapshot, SnapshotOpts, Step, Target, Tier,
};
use bagent_flow::{FlowStore, HealHook, HealRequest};
use bagent_guard::{AuditLog, CaptchaKind, Handover, OriginAllowlist, Vault};
use bagent_llm::{
    ChatRequest, ChatResponse, EventStream, LlmProvider, Part, StopReason, StreamEvent, ToolCall,
    Usage,
};
use futures_util::StreamExt;
use serde_json::{Value, json};

// ---- fake LLM --------------------------------------------------------------------------

/// Answers from a queue (one tool call each) and records every request.
#[derive(Default)]
struct ScriptedLlm {
    replies: Mutex<VecDeque<(String, Value)>>,
    requests: Mutex<Vec<ChatRequest>>,
}

impl ScriptedLlm {
    fn new(replies: &[(&str, Value)]) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(
                replies
                    .iter()
                    .map(|(n, a)| (n.to_string(), a.clone()))
                    .collect(),
            ),
            requests: Mutex::default(),
        })
    }
    fn requests(&self) -> Vec<ChatRequest> {
        self.requests.lock().unwrap().clone()
    }
    fn models(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.model).collect()
    }
    /// Every text the model was sent, joined: system, messages and tool results.
    fn all_text(&self) -> String {
        let mut out = String::new();
        for r in self.requests() {
            out.push_str(r.system.as_deref().unwrap_or_default());
            for m in &r.messages {
                for p in &m.content {
                    out.push_str(&format!("{p:?}"));
                }
            }
        }
        out
    }
}

#[async_trait]
impl LlmProvider for ScriptedLlm {
    async fn stream(&self, req: &ChatRequest) -> bagent_llm::Result<EventStream> {
        self.requests.lock().unwrap().push(req.clone());
        let (name, arguments) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected LLM call to {}", req.model));
        let content = if name.is_empty() {
            vec![Part::Text("no idea".into())]
        } else {
            vec![Part::ToolCall(ToolCall {
                id: "c1".into(),
                name,
                arguments,
                signature: None,
            })]
        };
        let resp = ChatResponse {
            content,
            stop: StopReason::ToolUse,
            usage: Usage {
                input_tokens: 100,
                output_tokens: 10,
                cache_read_tokens: 1000,
                cache_write_tokens: 0,
            },
        };
        Ok(futures_util::stream::iter([Ok(StreamEvent::Done(resp))]).boxed())
    }
}

const CHEAP: &str = "claude-haiku-5-5";
const TOP: &str = "claude-opus-5-5";

fn router(llm: &Arc<ScriptedLlm>) -> Router {
    let p: Arc<dyn LlmProvider> = llm.clone();
    Router::new(vec![Model::new(p.clone(), CHEAP), Model::new(p, TOP)])
}

// ---- fake browser ----------------------------------------------------------------------

fn info(n: u32, role: &str, name: &str) -> RefInfo {
    RefInfo {
        r#ref: Ref(n),
        role: role.into(),
        name: name.into(),
        frame_id: None,
    }
}

fn snap(url: &str, refs: Vec<RefInfo>, extra: &str) -> Snapshot {
    let mut text = String::new();
    for r in &refs {
        text.push_str(&format!(
            "- {} \"{}\" [ref={}]\n",
            r.role,
            r.name,
            r.r#ref.id()
        ));
    }
    text.push_str(extra);
    Snapshot {
        url: url.into(),
        title: "T".into(),
        text,
        refs,
    }
}

const FORM: &str = "https://jobs.test/apply";
const THANKS: &str = "https://jobs.test/thanks";

fn form() -> Snapshot {
    snap(
        FORM,
        vec![
            info(1, "textbox", "Email"),
            info(2, "textbox", "Name"),
            info(3, "button", "Submit application"),
            info(4, "button", "Show tips"),
        ],
        "",
    )
}

fn thanks() -> Snapshot {
    snap(THANKS, vec![info(1, "heading", "Thanks")], "")
}

/// Pages by URL; clicks (by element name) and Enter move between them; fills are stored by
/// element name so `ValueEquals` can check them.
struct FakeBrowser {
    pages: HashMap<String, Snapshot>,
    url: Mutex<String>,
    clicks: HashMap<String, String>,
    enter: Option<String>,
    /// Fills land nowhere, like a field that drops synthetic input.
    deaf: bool,
    values: Mutex<HashMap<String, String>>,
    acts: Mutex<Vec<Action>>,
    focus: Mutex<Option<Element>>,
    /// On the first action, another client saves a new version of this flow.
    edit: Mutex<Option<(FlowStore, String)>>,
    /// Clicks on this element are dispatched, then time out waiting for the page to settle.
    slow_click: Option<String>,
    /// Every page shows a human check while set.
    captcha: Mutex<bool>,
}

impl FakeBrowser {
    fn new(start: &str, pages: Vec<Snapshot>) -> Self {
        Self {
            pages: pages.into_iter().map(|s| (s.url.clone(), s)).collect(),
            url: Mutex::new(start.into()),
            clicks: HashMap::new(),
            enter: None,
            deaf: false,
            values: Mutex::default(),
            acts: Mutex::default(),
            focus: Mutex::default(),
            edit: Mutex::default(),
            slow_click: None,
            captcha: Mutex::default(),
        }
    }
    /// The live element: the ref's snapshot entry, or the ref a locator matches.
    fn element(&self, t: &Target) -> Option<Element> {
        let s = self.current();
        let info = match t {
            Target::Ref(r) => s.get(*r).cloned(),
            Target::Locator(l) => s
                .refs
                .iter()
                .find(|i| {
                    l.role.as_ref().is_none_or(|r| *r == i.role)
                        && l.name.as_ref().or(l.label.as_ref()) == Some(&i.name)
                })
                .cloned(),
        }?;
        Some(Element {
            tag: if info.role == "button" {
                "button"
            } else {
                "input"
            }
            .into(),
            role: info.role,
            name: info.name,
            in_form: true,
            ..Element::default()
        })
    }
    fn click(mut self, name: &str, to: &str) -> Self {
        self.clicks.insert(name.into(), to.into());
        self
    }
    fn current(&self) -> Snapshot {
        let url = self.url.lock().unwrap().clone();
        let mut s = self
            .pages
            .get(&url)
            .cloned()
            .unwrap_or_else(|| snap(&url, vec![], ""));
        if *self.captcha.lock().unwrap() {
            s.text.push_str("- text \"Verify you are human\"\n");
        }
        s
    }
    fn acts(&self) -> Vec<Action> {
        self.acts.lock().unwrap().clone()
    }
    fn name_of(&self, t: &Target) -> String {
        match t {
            Target::Ref(r) => self.current().get(*r).map(|i| i.name.clone()).unwrap(),
            Target::Locator(l) => l.name.clone().or(l.label.clone()).unwrap_or_default(),
        }
    }
}

fn glob(p: &str, t: &str) -> bool {
    match p.split_once('*') {
        None => p == t,
        Some((a, b)) => t.starts_with(a) && t.len() >= a.len() + b.len() && t.ends_with(b),
    }
}

#[async_trait]
impl Browser for FakeBrowser {
    async fn snapshot(&self, _: &SnapshotOpts) -> bagent_core::Result<Snapshot> {
        Ok(self.current())
    }
    async fn act(&self, action: &Action) -> bagent_core::Result<ActOutcome> {
        self.acts.lock().unwrap().push(action.clone());
        let edit = self.edit.lock().unwrap().take();
        if let Some((store, id)) = edit {
            store.patch_if(&id, 1, vec![]).await.unwrap();
        }
        if let Some(t) = action.target() {
            *self.focus.lock().unwrap() = self.element(t);
        }
        let before = self.url.lock().unwrap().clone();
        match action {
            Action::Navigate { url } => *self.url.lock().unwrap() = url.clone(),
            Action::Fill { target, value } => {
                if let Target::Ref(r) = target
                    && self.current().get(*r).is_none()
                {
                    return Err(bagent_core::Error::NotFound("stale ref".into()));
                }
                let n = self.name_of(target);
                if !self.deaf {
                    self.values.lock().unwrap().insert(n, value.clone());
                }
            }
            Action::Click { target } => {
                let n = self.name_of(target);
                if let Some(to) = self.clicks.get(&n) {
                    *self.url.lock().unwrap() = to.clone();
                }
                if self.slow_click.as_ref() == Some(&n) {
                    return Err(bagent_core::Error::Timeout("settle".into()));
                }
            }
            Action::Press { key } if key == "Enter" => {
                if let Some(to) = &self.enter {
                    *self.url.lock().unwrap() = to.clone();
                }
            }
            _ => {}
        }
        let url = self.url.lock().unwrap().clone();
        // A click that moves to another page is a form submit: it posts, as a real one would.
        let posted = matches!(action, Action::Click { .. }) && url != before;
        Ok(ActOutcome {
            effects: bagent_core::Effects {
                mutations: posted
                    .then(|| "POST /apply".to_string())
                    .into_iter()
                    .collect(),
                navigated: url != before,
            },
            navigated: url != before,
            note: None,
            url,
        })
    }
    async fn describe(&self, t: Option<&Target>) -> bagent_core::Result<Option<Element>> {
        Ok(match t {
            Some(t) => self.element(t),
            None => self.focus.lock().unwrap().clone(),
        })
    }
    async fn read_text(&self, _: Option<&Target>) -> bagent_core::Result<String> {
        Ok(self.current().text)
    }
    async fn url(&self) -> bagent_core::Result<String> {
        Ok(self.url.lock().unwrap().clone())
    }
    async fn check(&self, cond: &Postcondition) -> bagent_core::Result<bool> {
        let s = self.current();
        let has = |l: &Locator| {
            s.refs.iter().any(|i| {
                l.role.as_ref().is_none_or(|r| *r == i.role)
                    && l.name
                        .as_ref()
                        .or(l.label.as_ref())
                        .is_none_or(|n| *n == i.name)
            })
        };
        Ok(match cond {
            Postcondition::UrlMatches(p) => glob(p, &s.url),
            Postcondition::ElementPresent(l) => has(l),
            Postcondition::ElementAbsent(l) => !has(l),
            Postcondition::TextContains { text, .. } => s.text.contains(text),
            Postcondition::ValueEquals { target, value } => {
                let n = target
                    .name
                    .clone()
                    .or(target.label.clone())
                    .unwrap_or_default();
                self.values.lock().unwrap().get(&n) == Some(value)
            }
            _ => false,
        })
    }
}

// ---- confirm, screenshot ---------------------------------------------------------------

struct Answer(Decision, AtomicU32);

impl Answer {
    fn new(d: Decision) -> Arc<Self> {
        Arc::new(Self(d, AtomicU32::new(0)))
    }
    fn asked(&self) -> u32 {
        self.1.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Confirm for Answer {
    async fn confirm(&self, _: &ConfirmRequest) -> bagent_core::Result<Decision> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(self.0)
    }
}

struct Shot;

#[async_trait]
impl Screenshot for Shot {
    async fn screenshot(&self) -> bagent_core::Result<(String, String)> {
        Ok(("image/png".into(), "iVBORw0K".into()))
    }
}

/// Bound to the test site, so filling it there needs no approval.
const PROFILE: &str = r#"name = { value = "Ada Secretname", origins = ["jobs.test"] }"#;

fn opts() -> AgentOpts {
    AgentOpts {
        settle: Duration::ZERO,
        replay_timeout: Duration::from_millis(20),
        replay_poll: Duration::from_millis(5),
        ..AgentOpts::default()
    }
}

async fn agent(llm: &Arc<ScriptedLlm>, confirm: Arc<Answer>) -> (Agent, FlowStore) {
    let store = FlowStore::in_memory().await.unwrap();
    let guard = Guard::new(confirm).vault(Vault::from_toml(PROFILE).unwrap());
    let a = Agent::new(router(llm), guard, store.clone()).opts(opts());
    (a, store)
}

fn apply_task() -> Task {
    Task::new("jobs apply", "Apply with my email and name")
        .start_url(FORM)
        .param("email", "ada@x.test")
}

fn apply_script() -> Vec<(&'static str, Value)> {
    vec![
        (
            "plan",
            json!({"steps": ["Fill email", "Fill name", "Submit the application"]}),
        ),
        ("fill", json!({"ref": "e1", "value": "ada@x.test"})),
        ("fill", json!({"ref": "e2", "value": "{{profile.name}}"})),
        ("click", json!({"ref": "e3"})),
    ]
}

fn apply_browser() -> FakeBrowser {
    FakeBrowser::new("about:blank", vec![form(), thanks()]).click("Submit application", THANKS)
}

// ---- tests -----------------------------------------------------------------------------

#[tokio::test]
async fn plans_executes_verifies_and_records_a_flow() {
    let llm = ScriptedLlm::new(&apply_script());
    let confirm = Answer::new(Decision::Approve);
    let (agent, store) = agent(&llm, confirm.clone()).await;
    let b = apply_browser();

    let b = Arc::new(b);
    let r = agent.run(b.clone(), &apply_task()).await.unwrap();

    assert_eq!(r.status, RunStatus::Done);
    assert!(!r.replayed);
    // Planner on the top tier, then one cheap call per step; structural postconditions
    // (value, URL) mean no verifier calls.
    assert_eq!(llm.models(), vec![TOP, CHEAP, CHEAP, CHEAP]);
    assert_eq!(confirm.asked(), 1, "submit needs confirmation");
    assert_eq!(*b.url.lock().unwrap(), THANKS);

    let flow = store.by_name("jobs apply").await.unwrap().unwrap();
    assert_eq!(r.flow_id.as_deref(), Some(flow.id.as_str()));
    assert_eq!(flow.vars, vec!["email".to_string()]);
    assert_eq!(flow.url_patterns, vec![format!("{FORM}*")]);
    let [nav, email, name, submit] = &flow.steps[..] else {
        panic!("{:#?}", flow.steps)
    };
    assert_eq!(nav.action, Action::Navigate { url: FORM.into() });
    assert_eq!(
        email.action,
        Action::Fill {
            target: Locator::role("textbox", "Email").into(),
            value: "%email%".into()
        }
    );
    assert!(email.locators.contains(&Locator::role("textbox", "Email")));
    assert!(
        email
            .locators
            .iter()
            .any(|l| l.label.as_deref() == Some("Email"))
    );
    assert_eq!(
        email.postcondition,
        Some(Postcondition::ValueEquals {
            target: Locator::role("textbox", "Email"),
            value: "%email%".into()
        })
    );
    assert!(matches!(&name.action, Action::Fill { value, .. } if value == "{{profile.name}}"));
    assert!(submit.irreversible);
    assert_eq!(
        submit.postcondition,
        Some(Postcondition::UrlMatches(format!("{THANKS}*")))
    );
}

#[tokio::test]
async fn vault_values_reach_the_browser_but_never_the_model() {
    let llm = ScriptedLlm::new(&apply_script());
    let (agent, store) = agent(&llm, Answer::new(Decision::Approve)).await;
    let b = apply_browser();
    let b = Arc::new(b);
    agent.run(b.clone(), &apply_task()).await.unwrap();

    assert!(
        b.acts()
            .iter()
            .any(|a| matches!(a, Action::Fill { value, .. } if value == "Ada Secretname"))
    );
    assert!(!llm.all_text().contains("Secretname"));
    let saved = serde_json::to_string(&store.list().await.unwrap()).unwrap();
    assert!(!saved.contains("Secretname"));
}

#[tokio::test]
async fn page_text_is_fenced_and_prompts_are_cache_friendly() {
    let llm = ScriptedLlm::new(&apply_script());
    let (agent, _) = agent(&llm, Answer::new(Decision::Approve)).await;
    agent
        .run(Arc::new(apply_browser()), &apply_task())
        .await
        .unwrap();

    let reqs = llm.requests();
    let exec: Vec<_> = reqs.iter().filter(|r| r.model == CHEAP).collect();
    assert!(reqs.iter().all(|r| r.cache));
    // Static system prompt and tools, identical on every executor call.
    assert!(
        exec.windows(2)
            .all(|w| w[0].system == w[1].system && w[0].tools == w[1].tools)
    );
    let last = format!("{:?}", exec[0].messages.last().unwrap());
    assert!(last.contains("UNTRUSTED-"), "{last}");
    assert!(!exec[0].system.as_deref().unwrap().contains("Email"));
}

#[tokio::test]
async fn a_saved_flow_replays_with_zero_llm_calls() {
    let llm = ScriptedLlm::new(&apply_script());
    let confirm = Answer::new(Decision::Approve);
    let (agent, _) = agent(&llm, confirm.clone()).await;
    agent
        .run(Arc::new(apply_browser()), &apply_task())
        .await
        .unwrap();
    let calls = llm.requests().len();

    let b = apply_browser();
    let b = Arc::new(b);
    let r = agent
        .run(b.clone(), &apply_task().param("email", "bob@x.test"))
        .await
        .unwrap();

    assert_eq!(r.status, RunStatus::Done);
    assert!(r.replayed);
    assert_eq!(r.metrics.llm_calls, 0);
    assert_eq!(llm.requests().len(), calls);
    assert_eq!(confirm.asked(), 2, "replay still confirms the submit");
    assert_eq!(*b.url.lock().unwrap(), THANKS);
    assert!(
        b.acts()
            .iter()
            .any(|a| matches!(a, Action::Fill { value, .. } if value == "bob@x.test"))
    );
    assert!(
        b.acts()
            .iter()
            .any(|a| matches!(a, Action::Fill { value, .. } if value == "Ada Secretname"))
    );
}

fn old_flow() -> Flow {
    Flow {
        id: "old".into(),
        name: "jobs apply".into(),
        version: 1,
        url_patterns: vec!["https://old.test/*".into()],
        vars: vec!["zip".into()],
        steps: vec![],
        created_at: 0,
        updated_at: 0,
    }
}

#[tokio::test]
async fn relearning_a_flow_replaces_its_vars_and_url_patterns() {
    // M8: a re-learned flow must not keep the old vars, or the next run's lookup wants them.
    let llm = ScriptedLlm::new(&apply_script());
    let (agent, store) = agent(&llm, Answer::new(Decision::Approve)).await;
    store.insert(&old_flow()).await.unwrap();

    let r = agent
        .run(Arc::new(apply_browser()), &apply_task())
        .await
        .unwrap();

    assert_eq!(r.flow_id.as_deref(), Some("old"));
    let flow = store.get("old").await.unwrap().unwrap();
    assert_eq!(flow.version, 2);
    assert_eq!(flow.vars, vec!["email".to_string()]);
    assert_eq!(flow.url_patterns, vec![format!("{FORM}*")]);
}

#[tokio::test]
async fn relearning_never_overwrites_a_flow_edited_during_the_run() {
    // M8: the save is checked against the version read when the run started.
    let llm = ScriptedLlm::new(&apply_script());
    let (agent, store) = agent(&llm, Answer::new(Decision::Approve)).await;
    store.insert(&old_flow()).await.unwrap();
    let b = apply_browser();
    *b.edit.lock().unwrap() = Some((store.clone(), "old".into()));

    let r = agent.run(Arc::new(b), &apply_task()).await;

    assert!(r.is_err(), "{r:?}");
    let flow = store.get("old").await.unwrap().unwrap();
    assert_eq!(flow.version, 2, "the other client's version stays");
    assert_eq!(flow.vars, vec!["zip".to_string()]);
}

#[tokio::test]
async fn flow_can_be_picked_by_name() {
    let llm = ScriptedLlm::new(&[]);
    let (agent, store) = agent(&llm, Answer::new(Decision::Approve)).await;
    store
        .insert(&Flow {
            id: "f1".into(),
            name: "tips".into(),
            version: 1,
            url_patterns: vec!["https://elsewhere.test/*".into()],
            vars: vec![],
            steps: vec![Step {
                action: Action::Click {
                    target: Locator::role("button", "Show tips").into(),
                },
                locators: vec![],
                postcondition: None,
                irreversible: false,
                note: None,
            }],
            created_at: 0,
            updated_at: 0,
        })
        .await
        .unwrap();
    let b = FakeBrowser::new(FORM, vec![form()]);
    let b = Arc::new(b);
    let r = agent
        .run(b.clone(), &Task::new("x", "show tips").flow("tips"))
        .await
        .unwrap();
    assert_eq!(r.status, RunStatus::Done);
    assert!(r.replayed);
    assert_eq!(r.flow_id.as_deref(), Some("f1"));
}

#[tokio::test]
async fn failed_step_escalates_cheap_then_top_then_vision() {
    let llm = ScriptedLlm::new(&[
        ("plan", json!({"steps": ["Fill email"]})),
        ("fill", json!({"ref": "e99", "value": "x"})), // cheap: unknown ref
        ("cannot", json!({"reason": "not sure"})),     // top
        ("fill", json!({"ref": "e1", "value": "%email%"})), // vision
    ]);
    let p: Arc<dyn LlmProvider> = llm.clone();
    let router = Router::new(vec![
        Model::new(p.clone(), CHEAP),
        Model::new(p.clone(), TOP).with_caps(Caps {
            top: true,
            vision: false,
        }),
        Model::new(p, "claude-fable-5-1"),
    ]);
    let store = FlowStore::in_memory().await.unwrap();
    let agent = Agent::new(router, Guard::new(Answer::new(Decision::Approve)), store)
        .opts(AgentOpts {
            max_retries: 0,
            ..opts()
        })
        .screenshot(Arc::new(Shot));
    let b = FakeBrowser::new(FORM, vec![form()]);
    let b = Arc::new(b);
    let r = agent
        .run(
            b.clone(),
            &Task::new("t", "fill").param("email", "a@x.test"),
        )
        .await
        .unwrap();

    assert_eq!(r.status, RunStatus::Done);
    assert_eq!(llm.models(), vec![TOP, CHEAP, TOP, "claude-fable-5-1"]);
    let vision = &llm.requests()[3];
    let parts = &vision.messages.last().unwrap().content;
    assert!(parts.iter().any(|p| matches!(p, Part::Image { .. })));
    assert!(
        format!("{parts:?}").contains("not sure"),
        "feedback carried over"
    );
    assert_eq!(
        r.steps[0].action.target(),
        Some(&Locator::role("textbox", "Email").into())
    );
}

#[tokio::test]
async fn gives_up_after_the_last_tier() {
    let llm = ScriptedLlm::new(&[
        ("plan", json!({"steps": ["Fill email"]})),
        ("", json!(null)),
        ("", json!(null)),
        ("", json!(null)),
        ("", json!(null)),
    ]);
    let (agent, store) = agent(&llm, Answer::new(Decision::Approve)).await;
    let b = FakeBrowser::new(FORM, vec![form()]);
    let b = Arc::new(b);
    let r = agent.run(b.clone(), &Task::new("t", "fill")).await.unwrap();
    // Two tiers (no vision model), max_retries 1 => two attempts each.
    assert!(
        matches!(r.status, RunStatus::Failed { .. }),
        "{:?}",
        r.status
    );
    assert_eq!(llm.requests().len(), 5);
    assert!(
        store.list().await.unwrap().is_empty(),
        "failed runs are not saved"
    );
}

#[tokio::test]
async fn a_failed_structural_check_retries_then_escalates() {
    let fill = ("fill", json!({"ref": "e1", "value": "a@x.test"}));
    let llm = ScriptedLlm::new(&[
        ("plan", json!({"steps": ["Fill email"]})),
        fill.clone(),
        fill.clone(),
        fill.clone(),
        fill,
    ]);
    let (agent, _) = agent(&llm, Answer::new(Decision::Approve)).await;
    let mut b = FakeBrowser::new(FORM, vec![form()]);
    b.deaf = true;
    let b = Arc::new(b);
    let r = agent.run(b.clone(), &Task::new("t", "fill")).await.unwrap();
    assert_eq!(llm.models(), vec![TOP, CHEAP, CHEAP, TOP, TOP]);
    let RunStatus::Failed { reason } = r.status else {
        panic!("{:?}", r.status)
    };
    assert!(reason.contains("did not show"), "{reason}");
}

#[tokio::test]
async fn approved_submit_without_a_visible_effect_is_never_retried() {
    // L17: the step used to retry, and the model could submit again.
    let mut script = apply_script();
    script.extend([
        (
            "verdict",
            json!({"ok": false, "reason": "still on the form"}),
        ),
        ("click", json!({"ref": "e3"})),
        ("verdict", json!({"ok": true, "reason": "done"})),
    ]);
    let llm = ScriptedLlm::new(&script);
    let confirm = Answer::new(Decision::Approve);
    let (agent, store) = agent(&llm, confirm.clone()).await;
    // The submit click goes nowhere.
    let b = Arc::new(FakeBrowser::new("about:blank", vec![form(), thanks()]));
    let r = agent.run(b.clone(), &apply_task()).await.unwrap();
    let RunStatus::Failed { reason } = r.status else {
        panic!("{:?}", r.status)
    };
    assert!(reason.contains("not retried"), "{reason}");
    let clicks = b
        .acts()
        .iter()
        .filter(|a| matches!(a, Action::Click { .. }))
        .count();
    assert_eq!(clicks, 1);
    assert_eq!(confirm.asked(), 1);
    assert!(store.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_approved_submit_that_errors_is_never_retried() {
    // L19 / M4: the click may have gone through before the error; retrying could submit twice.
    let mut script = apply_script();
    script.push(("click", json!({"ref": "e3"})));
    let llm = ScriptedLlm::new(&script);
    let confirm = Answer::new(Decision::Approve);
    let (agent, _) = agent(&llm, confirm.clone()).await;
    let mut b = FakeBrowser::new("about:blank", vec![form(), thanks()]);
    b.slow_click = Some("Submit application".into());
    let b = Arc::new(b);
    let r = agent.run(b.clone(), &apply_task()).await.unwrap();
    let RunStatus::Failed { reason } = r.status else {
        panic!("{:?}", r.status)
    };
    assert!(reason.contains("may have run"), "{reason}");
    let clicks = b
        .acts()
        .iter()
        .filter(|a| matches!(a, Action::Click { .. }))
        .count();
    assert_eq!(clicks, 1);
    assert_eq!(confirm.asked(), 1);
}

#[tokio::test]
async fn denied_submit_stops_before_acting() {
    let llm = ScriptedLlm::new(&apply_script());
    let (agent, store) = agent(&llm, Answer::new(Decision::Deny)).await;
    let b = apply_browser();
    let b = Arc::new(b);
    let r = agent.run(b.clone(), &apply_task()).await.unwrap();
    assert_eq!(r.status, RunStatus::Denied { step: 2 });
    assert!(!b.acts().iter().any(|a| matches!(a, Action::Click { .. })));
    assert!(store.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn enter_after_typing_in_a_form_is_gated_as_submit() {
    let llm = ScriptedLlm::new(&[
        ("plan", json!({"steps": ["Fill email", "Press Enter"]})),
        ("fill", json!({"ref": "e1", "value": "a@x.test"})),
        ("press", json!({"key": "Enter"})),
    ]);
    let confirm = Answer::new(Decision::Deny);
    let (agent, _) = agent(&llm, confirm.clone()).await;
    let mut b = FakeBrowser::new(FORM, vec![form(), thanks()]);
    b.enter = Some(THANKS.into());
    let b = Arc::new(b);
    let r = agent
        .run(b.clone(), &Task::new("t", "apply"))
        .await
        .unwrap();
    assert_eq!(confirm.asked(), 1);
    assert_eq!(r.status, RunStatus::Denied { step: 1 });
    assert!(!b.acts().iter().any(|a| matches!(a, Action::Press { .. })));
}

#[tokio::test]
async fn captcha_hands_over_without_calling_a_model() {
    let llm = ScriptedLlm::new(&[]);
    let (agent, _) = agent(&llm, Answer::new(Decision::Approve)).await;
    let page = snap(FORM, vec![], "- text \"Verify you are human\"\n");
    let b = FakeBrowser::new(FORM, vec![page]);
    let b = Arc::new(b);
    let r = agent
        .run(b.clone(), &Task::new("t", "apply"))
        .await
        .unwrap();
    assert!(
        matches!(r.status, RunStatus::Handover { .. }),
        "{:?}",
        r.status
    );
    assert!(llm.requests().is_empty());
}

/// The user solves the check on the fake page when handed over.
struct Solver(Arc<FakeBrowser>, AtomicU32);

#[async_trait]
impl Handover for Solver {
    async fn handover(&self, _: &dyn Browser, _: CaptchaKind, _: &str) -> bool {
        self.1.fetch_add(1, Ordering::SeqCst);
        *self.0.captcha.lock().unwrap() = false;
        true
    }
}

#[tokio::test]
async fn a_captcha_the_user_solves_lets_the_run_continue() {
    let llm = ScriptedLlm::new(&apply_script());
    let store = FlowStore::in_memory().await.unwrap();
    let b = Arc::new(apply_browser());
    *b.captcha.lock().unwrap() = true;
    let solver = Arc::new(Solver(b.clone(), AtomicU32::new(0)));
    let guard = Guard::new(Answer::new(Decision::Approve))
        .vault(Vault::from_toml(PROFILE).unwrap())
        .handover(solver.clone());
    let agent = Agent::new(router(&llm), guard, store).opts(opts());
    let r = agent.run(b.clone(), &apply_task()).await.unwrap();
    assert_eq!(r.status, RunStatus::Done);
    assert_eq!(solver.1.load(Ordering::SeqCst), 1);
    assert_eq!(*b.url.lock().unwrap(), THANKS);
}

#[tokio::test]
async fn allowlist_blocks_other_origins() {
    let llm = ScriptedLlm::new(&[
        ("plan", json!({"steps": ["Go to evil"]})),
        ("navigate", json!({"url": "https://evil.test/"})),
    ]);
    let store = FlowStore::in_memory().await.unwrap();
    let guard = Guard::new(Answer::new(Decision::Approve))
        .allowlist(OriginAllowlist::new(["jobs.test"]).unwrap());
    let agent = Agent::new(router(&llm), guard, store).opts(opts());
    let b = FakeBrowser::new(FORM, vec![form()]);
    let b = Arc::new(b);
    let r = agent.run(b.clone(), &Task::new("t", "go")).await.unwrap();
    assert!(
        matches!(r.status, RunStatus::Blocked { .. }),
        "{:?}",
        r.status
    );
    assert!(b.acts().is_empty());
}

#[tokio::test]
async fn model_verifies_only_when_there_is_no_structural_postcondition() {
    let llm = ScriptedLlm::new(&[
        ("plan", json!({"steps": ["Show tips"]})),
        ("click", json!({"ref": "e4"})),
        ("verdict", json!({"ok": true, "reason": "tips shown"})),
    ]);
    let (agent, _) = agent(&llm, Answer::new(Decision::Approve)).await;
    let b = FakeBrowser::new(FORM, vec![form()]);
    let b = Arc::new(b);
    let r = agent.run(b.clone(), &Task::new("t", "tips")).await.unwrap();
    assert_eq!(r.status, RunStatus::Done);
    assert_eq!(llm.models(), vec![TOP, CHEAP, CHEAP]);
    assert_eq!(r.steps[0].postcondition, None);
}

#[tokio::test]
async fn metrics_count_calls_tokens_and_cost() {
    let llm = ScriptedLlm::new(&apply_script());
    let (agent, _) = agent(&llm, Answer::new(Decision::Approve)).await;
    let r: RunReport = agent
        .run(Arc::new(apply_browser()), &apply_task())
        .await
        .unwrap();
    assert_eq!(r.metrics.llm_calls, 4);
    assert_eq!(r.metrics.usage.cache_read_tokens, 4000);
    assert_eq!(r.metrics.tokens(), 4 * 1110);
    let one = |m| {
        Usage {
            input_tokens: 100,
            output_tokens: 10,
            cache_read_tokens: 1000,
            cache_write_tokens: 0,
        }
        .cost(m)
        .unwrap()
    };
    let want = one(TOP) + 3.0 * one(CHEAP);
    assert!(
        (r.metrics.cost_usd - want).abs() < 1e-12,
        "{}",
        r.metrics.cost_usd
    );
}

#[tokio::test]
async fn every_action_is_audited_with_placeholders() {
    let path =
        std::env::temp_dir().join(format!("bagent-agent-audit-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let llm = ScriptedLlm::new(&apply_script());
    let store = FlowStore::in_memory().await.unwrap();
    let guard = Guard::new(Answer::new(Decision::Approve))
        .vault(Vault::from_toml(PROFILE).unwrap())
        .audit(AuditLog::open(&path).unwrap());
    let agent = Agent::new(router(&llm), guard, store).opts(opts());
    agent
        .run(Arc::new(apply_browser()), &apply_task())
        .await
        .unwrap();

    let log = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let lines: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // An attempt line before each action, its outcome after.
    assert_eq!(lines.len(), 8, "{log}");
    for pair in lines.chunks(2) {
        assert_eq!(pair[0]["attempt"], true, "{log}");
        assert!(pair[1].get("attempt").is_none(), "{log}");
        assert_eq!(pair[0]["action"], pair[1]["action"]);
    }
    assert!(!log.contains("Secretname"));
    assert!(log.contains("{{profile.name}}"));
    assert_eq!(lines[7]["decision"], "approved");
}

#[tokio::test]
async fn heal_hook_retargets_one_step_and_replay_patches_the_flow() {
    let llm = ScriptedLlm::new(&[("fill", json!({"ref": "e1", "value": "whatever"}))]);
    let (agent, store) = agent(&llm, Answer::new(Decision::Approve)).await;
    store
        .insert(&Flow {
            id: "f1".into(),
            name: "jobs apply".into(),
            version: 1,
            url_patterns: vec![format!("{FORM}*")],
            vars: vec!["email".into()],
            steps: vec![Step {
                action: Action::Fill {
                    target: Locator::role("textbox", "E-mail address").into(),
                    value: "%email%".into(),
                },
                locators: vec![],
                postcondition: None,
                irreversible: false,
                note: Some("Fill email".into()),
            }],
            created_at: 0,
            updated_at: 0,
        })
        .await
        .unwrap();
    let b = Arc::new(FakeBrowser::new(FORM, vec![form()]));
    let r = agent
        .run(
            b.clone(),
            &Task::new("jobs apply", "apply").param("email", "a@x.test"),
        )
        .await
        .unwrap();

    assert_eq!(r.status, RunStatus::Done);
    assert!(r.replayed);
    assert_eq!(r.metrics.llm_calls, 1);
    assert_eq!(llm.models(), vec![CHEAP]);
    let flow = store.get("f1").await.unwrap().unwrap();
    assert_eq!(flow.version, 2);
    // The healed step keeps the stored value placeholder, not the model's text.
    assert_eq!(
        flow.steps[0].action,
        Action::Fill {
            target: Locator::role("textbox", "Email").into(),
            value: "%email%".into()
        }
    );
}

#[tokio::test]
async fn failed_heal_attempts_are_counted_in_the_report() {
    // L18: the runs row only gets a Healed step's costs; the report has every call.
    let llm = ScriptedLlm::new(&[
        ("cannot", json!({"reason": "no such field"})),
        ("cannot", json!({"reason": "no such field"})),
        ("cannot", json!({"reason": "no such field"})),
        ("cannot", json!({"reason": "no such field"})),
    ]);
    let (agent, store) = agent(&llm, Answer::new(Decision::Approve)).await;
    store
        .insert(&Flow {
            id: "f1".into(),
            name: "jobs apply".into(),
            version: 1,
            url_patterns: vec![format!("{FORM}*")],
            vars: vec![],
            steps: vec![Step {
                action: Action::Click {
                    target: Locator::role("button", "Gone").into(),
                },
                locators: vec![],
                postcondition: None,
                irreversible: false,
                note: None,
            }],
            created_at: 0,
            updated_at: 0,
        })
        .await
        .unwrap();
    let b = Arc::new(FakeBrowser::new(FORM, vec![form()]));
    let r = agent
        .run(b, &Task::new("jobs apply", "apply"))
        .await
        .unwrap();
    assert!(
        matches!(r.status, RunStatus::Failed { .. }),
        "{:?}",
        r.status
    );
    assert_eq!(r.metrics.llm_calls, 4);
    let row = store.runs("f1").await.unwrap().pop().unwrap();
    assert_eq!(r.flow_run_id, row.id);
    assert_eq!(row.llm_calls, 0, "the runs row drops failed heal attempts");
}

#[tokio::test]
async fn heal_hook_is_usable_on_its_own() {
    let llm = ScriptedLlm::new(&[("click", json!({"ref": "e3"}))]);
    let (agent, _) = agent(&llm, Answer::new(Decision::Approve)).await;
    let heal = agent.heal_hook(&Task::new("t", "apply"));
    let req = HealRequest {
        step_index: 0,
        step: Step {
            action: Action::Click {
                target: Locator::role("button", "Send").into(),
            },
            locators: vec![],
            postcondition: None,
            irreversible: true,
            note: None,
        },
        snapshot: form(),
        failed: None,
        reason: "no locator matched".into(),
    };
    let healed = heal.heal(&req).await.unwrap().unwrap();
    assert_eq!(healed.llm_calls, 1);
    assert_eq!(healed.tokens, 1110);
    assert!(healed.step.irreversible);
    assert_eq!(
        healed.step.action.target(),
        Some(&Locator::role("button", "Submit application").into())
    );
}

#[tokio::test]
async fn a_healed_fill_checks_its_value_on_the_new_element() {
    // e2e heal on ats-v2: the stored ValueEquals named the old field, so a correct heal
    // still failed its postcondition.
    let llm = ScriptedLlm::new(&[("fill", json!({"ref": "e1", "value": "whatever"}))]);
    let (agent, _) = agent(&llm, Answer::new(Decision::Approve)).await;
    let heal = agent.heal_hook(&Task::new("t", "apply"));
    let old = Locator::role("textbox", "E-mail address");
    let req = HealRequest {
        step_index: 0,
        step: Step {
            action: Action::Fill {
                target: old.clone().into(),
                value: "%email%".into(),
            },
            locators: vec![old.clone()],
            postcondition: Some(Postcondition::ValueEquals {
                target: old,
                value: "%email%".into(),
            }),
            irreversible: false,
            note: None,
        },
        snapshot: form(),
        failed: None,
        reason: "no locator matched".into(),
    };
    let healed = heal.heal(&req).await.unwrap().unwrap();
    assert_eq!(
        healed.step.postcondition,
        Some(Postcondition::ValueEquals {
            target: Locator::role("textbox", "Email"),
            value: "%email%".into(),
        })
    );
}

#[test]
fn auto_router_picks_the_cheapest_model_that_meets_each_tier() {
    let llm = ScriptedLlm::new(&[]);
    let p: Arc<dyn LlmProvider> = llm;
    let r = Router::new(vec![
        Model::new(p.clone(), "claude-fable-5-1"),
        Model::new(p.clone(), TOP),
        Model::new(p.clone(), "claude-sonnet-5-5"),
        Model::new(p.clone(), CHEAP),
    ]);
    let name = |t| r.pick(t).map(|m| m.model.clone());
    assert_eq!(name(Tier::Cheap).as_deref(), Some(CHEAP));
    assert_eq!(name(Tier::Top).as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(name(Tier::Vision).as_deref(), Some("claude-sonnet-5-5"));

    let fixed = r.fixed(Tier::Top, Model::new(p, TOP));
    assert_eq!(fixed.pick(Tier::Top).map(|m| m.model.as_str()), Some(TOP));
}

#[test]
fn auto_router_has_no_top_tier_without_a_strong_model() {
    let p: Arc<dyn LlmProvider> = ScriptedLlm::new(&[]);
    let r = Router::new(vec![Model::new(p, CHEAP)]);
    assert!(r.pick(Tier::Cheap).is_some());
    assert!(r.pick(Tier::Top).is_none());
    assert!(r.pick(Tier::Vision).is_none());
}

#[test]
fn auto_router_never_picks_an_unknown_priced_remote_model() {
    let p: Arc<dyn LlmProvider> = ScriptedLlm::new(&[]);
    let r = Router::new(vec![
        Model::new(p.clone(), "mystery-model").with_base_url("https://openrouter.ai/api/v1"),
        Model::new(p.clone(), "other-mystery"),
        Model::new(p.clone(), CHEAP),
    ]);
    assert_eq!(r.pick(Tier::Cheap).map(|m| m.model.as_str()), Some(CHEAP));
    let only = Router::new(vec![Model::new(p, "mystery-model")]);
    assert!(only.pick(Tier::Cheap).is_none());
}

#[test]
fn auto_router_treats_local_ollama_as_free() {
    let p: Arc<dyn LlmProvider> = ScriptedLlm::new(&[]);
    for url in ["http://localhost:11434/v1", "http://127.0.0.1:11434/v1"] {
        let r = Router::new(vec![
            Model::new(p.clone(), CHEAP),
            Model::new(p.clone(), "llama3.3").with_base_url(url),
        ]);
        assert_eq!(
            r.pick(Tier::Cheap).map(|m| m.model.as_str()),
            Some("llama3.3"),
            "{url}"
        );
    }
}
