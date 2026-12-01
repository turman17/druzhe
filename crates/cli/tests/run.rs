//! `bagent run` through the daemon socket: a scripted provider learns the task on a fake
//! page, the second run replays the saved flow with no model calls.

#[path = "run_support/mod.rs"]
mod common;

use bagent::api::{Command, RunArgs};
use common::{Harness, fake_config};
use serde_json::{Value, json};

fn run_args(task: &str) -> RunArgs {
    RunArgs {
        task: task.into(),
        ..RunArgs::default()
    }
}

const TASK: &str = "fill the form at https://shop.test/form using my profile";

fn script() -> Value {
    json!([
        {"tool": "plan", "args": {"steps": ["Fill the first name"]},
         "usage": {"input_tokens": 1000, "output_tokens": 50}},
        {"tool": "fill", "args": {"ref": "@First Name", "value": "{{profile.first_name}}"},
         "usage": {"input_tokens": 800, "output_tokens": 20, "cache_read_tokens": 500}},
    ])
}

#[tokio::test]
async fn learns_then_replays_with_no_llm_calls() {
    let h = Harness::start("learn", fake_config(&script())).await;

    let (resp, events) = h.run(run_args(TASK)).await;
    assert!(resp.success, "{resp:?}");
    let d = resp.data.unwrap();
    assert_eq!(d["status"], "done", "{d}");
    assert_eq!(d["replayed"], false);
    assert_eq!(d["llm_calls"], 2);
    assert_eq!(d["input_tokens"], 1800);
    assert_eq!(d["cache_read_tokens"], 500);
    assert_eq!(d["flow_action"], "saved");
    assert_eq!(d["model_steps"], 1);
    assert!(d["cost_usd"].as_f64().unwrap() > 0.0, "{d}");
    let fill = events
        .iter()
        .find(|e| e["kind"] == "step" && e["action"].as_str().unwrap().starts_with("fill"))
        .unwrap_or_else(|| panic!("no fill step in {events:?}"));
    // The planner call (top) and the executor call (cheap) both led to this action.
    assert_eq!(fill["tier"], "top+cheap");
    assert_eq!(fill["model"], "claude-opus-5-5+claude-haiku-5-5");
    assert!(fill["tokens"].as_u64().unwrap() > 0);
    assert!(
        !serde_json::to_string(&events).unwrap().contains("Ada"),
        "resolved profile values must not be streamed: {events:?}"
    );
    assert_eq!(h.browser.filled(), ["Ada"]);

    let (resp, _) = h.run(run_args(TASK)).await;
    let d = resp.data.unwrap();
    assert_eq!(d["status"], "done", "{d}");
    assert_eq!(d["replayed"], true);
    assert_eq!(d["llm_calls"], 0);
    assert_eq!(d["model_steps"], 0);
    assert!(d["replay_steps"].as_u64().unwrap() >= 1, "{d}");
    assert_eq!(d["flow_action"], "replayed");
    assert_eq!(h.browser.filled(), ["Ada", "Ada"]);
}

#[tokio::test]
async fn named_flow_and_cli_tier_override() {
    let h = Harness::start("named", fake_config(&script())).await;
    let mut a = run_args(TASK);
    a.flow = Some("my-form".into());
    a.tier_cheap = Some("fake/claude-sonnet-5-5".into());
    let (resp, events) = h.run(a).await;
    let d = resp.data.unwrap();
    assert_eq!(d["flow"], "my-form", "{d}");
    let fill = events
        .iter()
        .find(|e| e["kind"] == "step" && e["tier"] == "top+cheap");
    assert_eq!(fill.unwrap()["model"], "claude-opus-5-5+claude-sonnet-5-5");
}

#[tokio::test]
async fn missing_provider_is_a_clear_error() {
    let h = Harness::start("noprov", bagent::config::Config::default()).await;
    let (resp, _) = h.run(run_args(TASK)).await;
    assert!(!resp.success);
    let e = resp.error.unwrap();
    assert!(e.contains("no model provider"), "{e}");
}

#[tokio::test]
async fn denied_allowlist_reports_blocked() {
    let h = Harness::start("blocked", fake_config(&script())).await;
    let mut a = run_args(TASK);
    a.allow = vec!["https://elsewhere.test".into()];
    let (resp, _) = h.run(a).await;
    let d = resp.data.unwrap();
    assert_eq!(d["status"], "blocked", "{d}");
    assert_eq!(h.browser.filled(), Vec::<String>::new());
}

#[tokio::test]
async fn unpair_without_relay_errors() {
    let h = Harness::start("unpair", bagent::config::Config::default()).await;
    let r = h.call(Command::Unpair).await;
    assert!(!r.success);
    assert!(r.error.unwrap().contains("relay"));
}
