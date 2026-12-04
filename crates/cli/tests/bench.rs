//! `druzhe bench`: learn once, replay the rest, and report what each run cost.

#[path = "run_support/mod.rs"]
mod common;

use bagent::bench::{self, BenchFile};
use common::{Harness, fake_config, temp_dir};
use serde_json::json;

const TASKS: &str = r#"
runs = 3

[[task]]
name = "form"
task = "fill the form at ${BAGENT_BENCH_TEST_HOST}/form using my profile"
"#;

#[tokio::test]
async fn first_run_learns_and_the_rest_replay() {
    let script = json!([
        {"tool": "plan", "args": {"steps": ["Fill the first name"]},
         "usage": {"input_tokens": 1000, "output_tokens": 50}},
        {"tool": "fill", "args": {"ref": "@First Name", "value": "{{profile.first_name}}"},
         "usage": {"input_tokens": 800, "output_tokens": 20}},
    ]);
    let h = Harness::start("bench", fake_config(&script)).await;
    // SAFETY: set before any thread of this test reads it; no other test uses this var.
    unsafe { std::env::set_var("BAGENT_BENCH_TEST_HOST", "https://shop.test") };
    let file = BenchFile::parse(TASKS).unwrap();
    assert_eq!(
        file.tasks[0].task,
        "fill the form at https://shop.test/form using my profile"
    );

    let mut client = h.client().await;
    let rows = bench::run(&mut client, &file, |_| {}).await.unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].mode, "learn");
    assert_eq!(rows[0].llm_calls, 2);
    assert_eq!(rows[0].input_tokens, 1800);
    assert!(rows[0].cost_usd > 0.0);
    for r in &rows[1..] {
        assert_eq!(r.mode, "replay");
        assert!(r.ok, "{r:?}");
        assert_eq!(r.llm_calls, 0);
        assert_eq!(r.cost_usd, 0.0);
    }

    // A second bench learns again instead of replaying the first one's flow.
    let rows = bench::run(&mut client, &file, |_| {}).await.unwrap();
    assert_eq!(rows[0].llm_calls, 2, "{:?}", rows[0]);

    let dir = temp_dir("benchout");
    let (md, js) = bench::write_report(&dir, "2026-12-01", &rows).unwrap();
    let text = std::fs::read_to_string(&md).unwrap();
    assert!(text.contains("| task | run | mode |"), "{text}");
    assert!(text.contains("| form | 2 | replay | yes | 0 |"), "{text}");
    assert!(
        text.contains("n/a"),
        "host-mode column without the MCP path: {text}"
    );
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&js).unwrap()).unwrap();
    assert_eq!(v["rows"].as_array().unwrap().len(), 3);
    // Never overwrite an earlier report from the same day.
    let (md2, _) = bench::write_report(&dir, "2026-12-01", &rows).unwrap();
    assert_ne!(md, md2);
}

#[test]
fn unknown_env_var_in_a_task_is_an_error() {
    let e = BenchFile::parse("[[task]]\nname = \"x\"\ntask = \"go to ${BAGENT_SURELY_UNSET_9}\"")
        .unwrap_err();
    assert!(format!("{e:#}").contains("BAGENT_SURELY_UNSET_9"));
}
