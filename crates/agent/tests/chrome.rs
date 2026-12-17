//! The agent on a real Chrome against the H1 fixture ATS form, with a scripted LLM that
//! picks elements by name from the snapshot it is sent. Run via `scripts/e2e.sh`, or:
//! `CHROME_PATH=... FIXTURE_BASE_URL=http://127.0.0.1:<port> cargo test -p bagent-agent --test chrome -- --ignored`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bagent_agent::{Agent, Guard, Model, Router, RunStatus, Task};
use bagent_cdp::{CdpTransport, Chrome, WsTransport, find_chrome, wait_for_event};
use bagent_core::{Browser, Confirm, ConfirmRequest, Decision, Locator, Postcondition};
use bagent_flow::FlowStore;
use bagent_guard::{OriginAllowlist, Vault};
use bagent_llm::{
    ChatRequest, ChatResponse, EventStream, LlmProvider, Part, StopReason, StreamEvent, ToolCall,
    Usage,
};
use bagent_page::CdpBrowser;
use futures_util::StreamExt;
use serde_json::{Value, json};

/// Replies in order. A `"ref": "@Name"` argument becomes the ref of the first snapshot line
/// that mentions `"Name`, so the script survives ref renumbering.
struct ByName {
    replies: Mutex<VecDeque<(&'static str, Value)>>,
    calls: AtomicU32,
}

impl ByName {
    fn new(replies: Vec<(&'static str, Value)>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            calls: AtomicU32::new(0),
        })
    }
}

fn ref_for(page: &str, name: &str) -> String {
    let line = page
        .lines()
        .find(|l| l.contains(&format!("\"{name}")) && l.contains("ref=e"))
        .unwrap_or_else(|| panic!("no element {name:?} in:\n{page}"));
    let at = line.find("ref=e").unwrap() + 4;
    line[at..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect()
}

#[async_trait]
impl LlmProvider for ByName {
    async fn stream(&self, req: &ChatRequest) -> bagent_llm::Result<EventStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let page = format!("{:?}", req.messages.last().unwrap().content)
            .replace("\\\"", "\"")
            .replace("\\n", "\n");
        let (name, mut args) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("script ran out; last prompt:\n{page}"));
        if let Some(n) = args["ref"].as_str().and_then(|r| r.strip_prefix('@')) {
            args["ref"] = json!(ref_for(&page, n));
        }
        let resp = ChatResponse {
            content: vec![Part::ToolCall(ToolCall {
                id: "c".into(),
                name: name.into(),
                arguments: args,
                signature: None,
            })],
            stop: StopReason::ToolUse,
            usage: Usage::default(),
        };
        Ok(futures_util::stream::iter([Ok(StreamEvent::Done(resp))]).boxed())
    }
}

struct Answer(Decision);

#[async_trait]
impl Confirm for Answer {
    async fn confirm(&self, _: &ConfirmRequest) -> bagent_core::Result<Decision> {
        Ok(self.0)
    }
}

async fn chrome() -> (Chrome, Arc<CdpBrowser>) {
    let bin = find_chrome().expect("no Chrome found; set CHROME_PATH");
    let chrome = Chrome::launch(&bin, true).await.unwrap();
    let t: Arc<dyn CdpTransport> = Arc::new(WsTransport::connect(chrome.ws_url()).await.unwrap());
    let mut events = t.events();
    t.send(
        None,
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}),
    )
    .await
    .unwrap();
    let attached = wait_for_event(&mut events, Duration::from_secs(15), |e| {
        e.method == "Target.attachedToTarget" && e.params["targetInfo"]["type"] == "page"
    })
    .await
    .unwrap();
    let session = attached.params["sessionId"].as_str().unwrap().to_string();
    let b = CdpBrowser::attach(t, Some(&session)).await.unwrap();
    chrome.cover_if_asked().await.unwrap();
    (chrome, Arc::new(b))
}

fn agent(llm: &Arc<ByName>, decision: Decision, store: &FlowStore, base: &str) -> Agent {
    let p: Arc<dyn LlmProvider> = llm.clone();
    let router = Router::new(vec![
        Model::new(p.clone(), "claude-haiku-5-5"),
        Model::new(p, "claude-opus-5-5"),
    ]);
    let host = base.split("://").nth(1).unwrap().split('/').next().unwrap();
    let guard = Guard::new(Arc::new(Answer(decision)))
        .allowlist(OriginAllowlist::new([format!("http://{host}")]).unwrap())
        .vault(
            Vault::from_toml(&format!(
                r#"last_name = {{ value = "Lovelace", origins = ["http://{host}"] }}"#
            ))
            .unwrap(),
        );
    Agent::new(router, guard, store.clone())
}

#[tokio::test]
#[ignore = "needs Chrome and the fixture server (scripts/e2e.sh)"]
async fn records_on_the_ats_form_then_replays_without_llm_and_gates_submit() {
    let base = std::env::var("FIXTURE_BASE_URL").expect("FIXTURE_BASE_URL");
    let form = format!("{base}/ats/");
    let (_chrome, b) = chrome().await;
    let store = FlowStore::in_memory().await.unwrap();
    let task = Task::new("ats names", "Fill in my name and email")
        .start_url(&form)
        .param("first", "Ada")
        .param("email", "ada@x.test");

    let llm = ByName::new(vec![
        (
            "plan",
            json!({"steps": ["Fill first name", "Fill last name", "Fill email"]}),
        ),
        ("fill", json!({"ref": "@First Name", "value": "Ada"})),
        (
            "fill",
            json!({"ref": "@Last Name", "value": "{{profile.last_name}}"}),
        ),
        ("fill", json!({"ref": "@Email", "value": "%email%"})),
    ]);
    let r = agent(&llm, Decision::Approve, &store, &base)
        .run(b.clone(), &task)
        .await
        .unwrap();
    assert_eq!(r.status, RunStatus::Done, "{:#?}", r.steps);
    assert_eq!(llm.calls.load(Ordering::SeqCst), 4);
    let last = Postcondition::ValueEquals {
        target: Locator::css("#last_name"),
        value: "Lovelace".into(),
    };
    assert!(
        b.check(&last).await.unwrap(),
        "vault value typed into the page"
    );

    // Same task again on a fresh page: the saved flow replays with no model calls.
    let llm = ByName::new(vec![]);
    let r = agent(&llm, Decision::Approve, &store, &base)
        .run(b.clone(), &task.clone().param("first", "Grace"))
        .await
        .unwrap();
    assert_eq!(r.status, RunStatus::Done);
    assert!(r.replayed);
    assert_eq!(r.metrics.llm_calls, 0);
    let first = Postcondition::ValueEquals {
        target: Locator::css("#first_name"),
        value: "Grace".into(),
    };
    assert!(b.check(&first).await.unwrap());

    // Submitting with required fields still empty (location, resume, ...) is refused before
    // anyone is asked, and nothing is clicked: the agent must ask the user for them instead.
    let llm = ByName::new(vec![
        ("plan", json!({"steps": ["Submit the application"]})),
        ("click", json!({"ref": "@Submit Application"})),
    ]);
    let r = agent(&llm, Decision::Deny, &store, &base)
        .run(
            b.clone(),
            &Task::new("ats submit", "Submit").start_url(&form),
        )
        .await
        .unwrap();
    assert!(
        matches!(&r.status, RunStatus::Blocked { reason } if reason.contains("required fields")),
        "{:?}",
        r.status
    );
    assert_eq!(b.url().await.unwrap(), form);
}
