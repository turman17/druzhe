//! `druzhe flow run` heals a broken step with a model when tiers are configured; the MCP
//! host's replay never does (the host is the brain).

#[path = "run_support/mod.rs"]
mod common;

use bagent::api::{Command, Request};
use bagent::service::HOST_ID_PREFIX;
use bagent_core::{Action, Flow, Locator, Step};
use common::{Harness, fake_config};
use serde_json::json;

/// One fill whose stored label ("Given Name") the page renamed to "First Name".
fn stale_flow() -> String {
    let target = Locator::role("textbox", "Given Name");
    let f = Flow {
        id: "id-form".into(),
        name: "form".into(),
        version: 1,
        url_patterns: vec!["https://shop.test/*".into()],
        vars: vec![],
        steps: vec![
            Step {
                action: Action::Navigate {
                    url: "https://shop.test/form".into(),
                },
                locators: vec![],
                postcondition: None,
                irreversible: false,
                note: None,
            },
            Step {
                action: Action::Fill {
                    target: target.clone().into(),
                    value: "{{profile.first_name}}".into(),
                },
                locators: vec![target],
                postcondition: None,
                irreversible: false,
                note: Some("fill the first name".into()),
            },
        ],
        created_at: 1,
        updated_at: 1,
    };
    serde_json::to_string(&f).unwrap()
}

fn script() -> serde_json::Value {
    json!([{"tool": "fill", "args": {"ref": "@First Name", "value": "x"}}])
}

async fn harness(name: &str) -> Harness {
    let h = Harness::start(name, fake_config(&script())).await;
    let r = h.call(Command::FlowImport { json: stale_flow() }).await;
    assert!(r.success, "{r:?}");
    h
}

fn run() -> Command {
    Command::FlowRun {
        name: "form".into(),
        vars: Default::default(),
        allow: vec![],
    }
}

#[tokio::test]
async fn flow_run_heals_with_the_configured_tiers() {
    // M9: `druzhe flow run` replayed with NoHeal, so the CLI never healed a step.
    let h = harness("heal").await;
    let r = h.call(run()).await;
    let d = r.data.unwrap_or_else(|| panic!("{:?}", r.error));
    assert_eq!(d["outcome"], "done", "{d}");
    assert_eq!(d["llm_calls"], 1, "{d}");
    assert_eq!(d["version"], 2, "the heal is saved: {d}");
    // The heal moved the target; the stored value (a placeholder) is what was filled.
    assert_eq!(h.browser.filled(), ["Ada"]);
}

#[tokio::test]
async fn the_mcp_hosts_flow_run_comes_back_to_the_host_to_heal() {
    let h = harness("host").await;
    let r = h
        .svc
        .handle(Request {
            id: format!("{HOST_ID_PREFIX}1"),
            cmd: run(),
        })
        .await;
    let d = r.data.unwrap_or_else(|| panic!("{:?}", r.error));
    assert_eq!(d["outcome"], "needs_heal", "{d}");
    assert_eq!(d["llm_calls"], 0);
    assert!(h.browser.filled().is_empty());
}
