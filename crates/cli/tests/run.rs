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
async fn a_run_uses_the_tiers_saved_since_start() {
    // M5: tiers changed from the dashboard apply to the next run.
    let h = Harness::start("live-tiers", fake_config(&script())).await;
    let mut c = h.svc.live_config();
    c.tiers.cheap = Some("fake/claude-sonnet-5-5".into());
    h.svc.reload_config(c);
    let (_, events) = h.run(run_args(TASK)).await;
    let fill = events
        .iter()
        .find(|e| e["kind"] == "step" && e["tier"] == "top+cheap");
    assert_eq!(fill.unwrap()["model"], "claude-opus-5-5+claude-sonnet-5-5");
}

#[tokio::test]
async fn a_configured_vision_tier_is_tried_last() {
    // M9: with [tiers] vision set, a step cheap and top cannot do goes to the vision tier,
    // which needs a screenshot of the tab (a fake page has none).
    let cannot = json!({"tool": "cannot", "args": {"reason": "no idea"}});
    let script = json!([
        {"tool": "plan", "args": {"steps": ["Find the hidden button"]}},
        cannot, cannot, cannot, cannot,
    ]);
    let mut c = fake_config(&script);
    c.tiers.vision = Some("fake/claude-opus-5-5".into());
    let h = Harness::start("vision", c).await;
    let (resp, _) = h.run(run_args(TASK)).await;
    let d = resp.data.unwrap();
    assert_eq!(d["status"], "failed", "{d}");
    assert!(d["reason"].as_str().unwrap().contains("screenshot"), "{d}");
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

#[tokio::test]
async fn every_run_is_logged_with_its_full_usage() {
    // L18: standalone runs reach the usage page with output tokens, replays included.
    let h = Harness::start("log", fake_config(&script())).await;
    let (first, _) = h.run(run_args(TASK)).await;
    let (second, _) = h.run(run_args(TASK)).await;
    let log = std::fs::read_to_string(h.paths.agent_runs()).unwrap();
    let lines: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{log}");
    assert_eq!(lines[0]["run_id"], first.data.unwrap()["run_id"]);
    assert_eq!(lines[0]["llm_calls"], 2);
    assert_eq!(lines[0]["output_tokens"], 70);
    assert!(lines[0]["flow_run_id"].is_null());
    assert_eq!(lines[1]["run_id"], second.data.unwrap()["run_id"]);
    assert_eq!(lines[1]["llm_calls"], 0);
    assert!(lines[1]["flow_run_id"].is_i64(), "{}", lines[1]);
}

#[tokio::test]
async fn a_run_that_errors_still_logs_its_usage() {
    // M7: the planner's spend reaches the usage log even when the tab dies mid-run.
    let h = Harness::start("errlog", fake_config(&script())).await;
    *h.browser.snapshots_left.lock().unwrap() = Some(1);
    let (resp, _) = h.run(run_args(TASK)).await;
    assert!(!resp.success, "{resp:?}");
    assert!(resp.error.unwrap().contains("tab crashed"));
    let log = std::fs::read_to_string(h.paths.agent_runs()).unwrap();
    let lines: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 1, "{log}");
    assert_eq!(lines[0]["status"], "error");
    assert_eq!(lines[0]["llm_calls"], 1);
    assert_eq!(lines[0]["input_tokens"], 1000);
    assert_eq!(lines[0]["output_tokens"], 50);
    assert!(lines[0]["cost_usd"].as_f64().unwrap() > 0.0, "{}", lines[0]);
}

#[tokio::test]
async fn an_agent_run_stops_when_cancelled() {
    // M14: `bagent run` registers a daemon run that the dashboard's Stop can cancel.
    let script = json!([
        {"tool": "plan", "args": {"steps": ["Submit the form", "Fill the first name"]}},
        {"tool": "click", "args": {"ref": "@Submit"}},
        {"tool": "fill", "args": {"ref": "@First Name", "value": "x"}},
    ]);
    let h = Harness::start("cancel", fake_config(&script)).await;
    h.confirm.cancel.set(h.svc.clone()).ok().unwrap();
    let (resp, _) = h.run(run_args(TASK)).await;
    let d = resp.data.unwrap();
    assert_eq!(d["status"], "cancelled", "{d}");
    let asked = h.confirm.asked.lock().unwrap().clone();
    assert_eq!(asked, [d["run_id"].as_str().map(String::from)]);
    assert_eq!(
        h.browser.filled(),
        Vec::<String>::new(),
        "no step after the cancel"
    );
    assert!(
        !h.svc.cancel_run(d["run_id"].as_str().unwrap()),
        "finished runs unregister"
    );
}
