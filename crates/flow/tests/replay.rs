//! Replay against a scripted fake `Browser`: locators, postconditions, vars, confirm, heal.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bagent_core::{
    ActOutcome, Action, Browser, Confirm, ConfirmRequest, Decision, Error, Flow, Locator,
    Postcondition, Ref, RefInfo, Snapshot, SnapshotOpts, Step, Target, WaitCond,
};
use bagent_flow::{
    FlowStore, HealHook, HealRequest, Healed, NoHeal, Outcome, ReplayError, Replayer, StoreError,
    apply_heals, resolve, substitute,
};
use bagent_guard::irreversible_reason;

/// A classifier that never flags anything, so only the stored flag gates.
fn never(_: &Step, _: Option<&Step>, _: Option<&Snapshot>) -> Option<String> {
    None
}

const PAGE: &str = "\
- heading \"Apply\" [ref=e1]
- text \"Email address\"
- textbox \"\" [ref=e2]
- textbox \"Email\" [ref=e3]
- textbox \"Phone\" [ref=e4]
- button \"Submit\" [ref=e5]
- button \"Submit application\" [ref=e6]
- link \"Submit\" [ref=e7]";

fn info(n: u32, role: &str, name: &str) -> RefInfo {
    RefInfo {
        r#ref: Ref(n),
        role: role.into(),
        name: name.into(),
        frame_id: None,
    }
}

fn page() -> Snapshot {
    Snapshot {
        url: "https://jobs.test/apply".into(),
        title: "Apply".into(),
        text: PAGE.into(),
        refs: vec![
            info(1, "heading", "Apply"),
            info(2, "textbox", ""),
            info(3, "textbox", "Email"),
            info(4, "textbox", "Phone"),
            info(5, "button", "Submit"),
            info(6, "button", "Submit application"),
            info(7, "link", "Submit"),
        ],
    }
}

/// Scripted browser: fixed snapshot, a set of css/xpath selectors that exist, postconditions
/// that fail, and actions that error. Records every action it receives.
#[derive(Default)]
struct FakeBrowser {
    snap: Snapshot,
    selectors: Vec<String>,
    failing: Vec<Postcondition>,
    broken: Vec<Action>,
    /// Actions the live guard asks about and refuses with this message (a "no", or nobody
    /// answering).
    refused: Vec<(Action, &'static str)>,
    /// Actions the live guard confirms before running (`act_confirmed` says so).
    confirmed: Vec<Action>,
    acts: Mutex<Vec<Action>>,
    /// Postcondition checks that return false before the page "catches up".
    late_checks: AtomicU32,
    /// Snapshots taken before the elements render (no refs).
    late_snaps: AtomicU32,
    checks: AtomicU32,
    snaps: AtomicU32,
}

impl FakeBrowser {
    fn new() -> Self {
        Self {
            snap: page(),
            ..Self::default()
        }
    }
    fn acts(&self) -> Vec<Action> {
        self.acts.lock().unwrap().clone()
    }
}

#[async_trait]
impl Browser for FakeBrowser {
    async fn snapshot(&self, _: &SnapshotOpts) -> bagent_core::Result<Snapshot> {
        self.snaps.fetch_add(1, Ordering::SeqCst);
        if countdown(&self.late_snaps) {
            return Ok(Snapshot {
                refs: vec![],
                ..self.snap.clone()
            });
        }
        Ok(self.snap.clone())
    }
    async fn act(&self, action: &Action) -> bagent_core::Result<ActOutcome> {
        self.acts.lock().unwrap().push(action.clone());
        if self.broken.contains(action) {
            return Err(Error::NotFound("element detached".into()));
        }
        if let Some((_, m)) = self.refused.iter().find(|(a, _)| a == action) {
            return Err(Error::Denied((*m).into()));
        }
        Ok(ActOutcome {
            effects: Default::default(),
            url: self.snap.url.clone(),
            navigated: false,
            note: None,
        })
    }
    async fn act_confirmed(&self, action: &Action) -> bagent_core::Result<(ActOutcome, bool)> {
        let out = self.act(action).await?;
        Ok((out, self.confirmed.contains(action)))
    }
    async fn read_text(&self, _: Option<&Target>) -> bagent_core::Result<String> {
        Ok(self.snap.text.clone())
    }
    async fn url(&self) -> bagent_core::Result<String> {
        Ok(self.snap.url.clone())
    }
    async fn check(&self, cond: &Postcondition) -> bagent_core::Result<bool> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        if let Postcondition::ElementPresent(l) = cond {
            let sel = l.css.as_ref().or(l.xpath.as_ref());
            return Ok(sel.is_some_and(|s| self.selectors.contains(s)));
        }
        if countdown(&self.late_checks) {
            return Ok(false);
        }
        Ok(!self.failing.contains(cond))
    }
}

struct FakeConfirm {
    decision: Decision,
    asked: Mutex<Vec<ConfirmRequest>>,
}

impl FakeConfirm {
    fn new(decision: Decision) -> Self {
        Self {
            decision,
            asked: Mutex::default(),
        }
    }
}

#[async_trait]
impl Confirm for FakeConfirm {
    async fn confirm(&self, req: &ConfirmRequest) -> bagent_core::Result<Decision> {
        self.asked.lock().unwrap().push(req.clone());
        Ok(self.decision)
    }
}

/// Heal hook that counts calls (each one stands for an LLM call) and returns a fixed step.
struct FakeHeal {
    step: Option<Step>,
    calls: AtomicU32,
    seen: Mutex<Vec<HealRequest>>,
}

impl FakeHeal {
    fn new(step: Option<Step>) -> Self {
        Self {
            step,
            calls: AtomicU32::new(0),
            seen: Mutex::default(),
        }
    }
}

#[async_trait]
impl HealHook for FakeHeal {
    async fn heal(&self, req: &HealRequest) -> bagent_core::Result<Option<Healed>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen.lock().unwrap().push(req.clone());
        Ok(self.step.clone().map(|step| Healed {
            step,
            llm_calls: 1,
            tokens: 1200,
            cost_usd: 0.002,
        }))
    }
}

fn click(l: Locator) -> Step {
    Step {
        action: Action::Click {
            target: l.clone().into(),
        },
        locators: vec![l],
        postcondition: None,
        irreversible: false,
        note: None,
    }
}

fn fill(l: Locator, value: &str) -> Step {
    Step {
        action: Action::Fill {
            target: l.clone().into(),
            value: value.into(),
        },
        locators: vec![l],
        postcondition: None,
        irreversible: false,
        note: None,
    }
}

fn label(s: &str) -> Locator {
    Locator {
        label: Some(s.into()),
        ..Locator::default()
    }
}

fn text_near(s: &str) -> Locator {
    Locator {
        text_near: Some(s.into()),
        ..Locator::default()
    }
}

fn xpath(s: &str) -> Locator {
    Locator {
        xpath: Some(s.into()),
        ..Locator::default()
    }
}

fn flow(steps: Vec<Step>) -> Flow {
    Flow {
        id: "f1".into(),
        name: "apply".into(),
        version: 1,
        url_patterns: vec!["https://jobs.test/*".into()],
        vars: vec!["email".into()],
        steps,
        created_at: 1_764_547_200,
        updated_at: 1_764_547_200,
    }
}

fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

async fn stored(f: &Flow) -> FlowStore {
    let store = FlowStore::in_memory().await.unwrap();
    store.insert(f).await.unwrap();
    store
}

// ---- locator scoring -------------------------------------------------------------------

async fn pick(b: &FakeBrowser, locators: Vec<Locator>) -> Option<(usize, Target)> {
    resolve(b, &b.snap, &locators)
        .await
        .unwrap()
        .map(|l| (l.index, l.target))
}

#[tokio::test]
async fn role_and_name_prefers_exact_match_over_contains_and_other_roles() {
    let b = FakeBrowser::new();
    let got = pick(&b, vec![Locator::role("button", "Submit")]).await;
    assert_eq!(got, Some((0, Ref(5).into())));
}

#[tokio::test]
async fn name_match_ignores_case_and_whitespace() {
    let b = FakeBrowser::new();
    let got = pick(&b, vec![Locator::role("button", "  submit   APPLICATION ")]).await;
    assert_eq!(got, Some((0, Ref(6).into())));
}

#[tokio::test]
async fn label_matches_accessible_name() {
    let b = FakeBrowser::new();
    assert_eq!(
        pick(&b, vec![label("Phone")]).await,
        Some((0, Ref(4).into()))
    );
}

#[tokio::test]
async fn text_near_picks_the_closest_element_below_the_text() {
    let b = FakeBrowser::new();
    let got = pick(&b, vec![text_near("Email address")]).await;
    assert_eq!(got, Some((0, Ref(2).into())));
}

#[tokio::test]
async fn ambiguous_locator_falls_back_to_the_next_one() {
    let b = FakeBrowser::new();
    // name "Submit" alone matches a button and a link equally well.
    let name_only = Locator {
        name: Some("Submit".into()),
        ..Locator::default()
    };
    let got = pick(&b, vec![name_only, label("Phone")]).await;
    assert_eq!(got, Some((1, Ref(4).into())));
}

#[tokio::test]
async fn css_and_xpath_are_checked_on_the_page() {
    let b = FakeBrowser {
        selectors: vec!["//form/button".into()],
        ..FakeBrowser::new()
    };
    let got = pick(
        &b,
        vec![
            Locator::role("button", "Send"),
            Locator::css("#missing"),
            xpath("//form/button"),
        ],
    )
    .await;
    assert_eq!(got, Some((2, xpath("//form/button").into())));
}

#[tokio::test]
async fn nothing_matches() {
    let b = FakeBrowser::new();
    let got = pick(
        &b,
        vec![Locator::role("checkbox", "Agree"), Locator::css("#x")],
    )
    .await;
    assert_eq!(got, None);
}

// ---- %var% substitution ----------------------------------------------------------------

#[test]
fn substitutes_vars_everywhere_and_leaves_other_percents_alone() {
    let mut s = fill(Locator::role("textbox", "%field%"), "%email%");
    s.postcondition = Some(Postcondition::UrlMatches("*/a%20b?d=50%".into()));
    let got = substitute(&s, &vars(&[("field", "Email"), ("email", "me@x.test")])).unwrap();
    assert_eq!(got.locators[0].name.as_deref(), Some("Email"));
    assert_eq!(
        got.action,
        Action::Fill {
            target: Locator::role("textbox", "Email").into(),
            value: "me@x.test".into()
        }
    );
    assert_eq!(
        got.postcondition,
        Some(Postcondition::UrlMatches("*/a%20b?d=50%".into()))
    );
}

#[test]
fn substitute_reports_every_missing_var() {
    let s = fill(Locator::role("textbox", "%field%"), "%email%");
    match substitute(&s, &vars(&[])) {
        Err(ReplayError::MissingVars(v)) => assert_eq!(v, vec!["email", "field"]),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn missing_var_fails_before_any_action() {
    let b = FakeBrowser::new();
    let f = flow(vec![
        click(Locator::role("button", "Submit")),
        fill(label("Email"), "%email%"),
    ]);
    let store = stored(&f).await;
    let r = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &NoHeal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await;
    assert!(matches!(r, Err(ReplayError::MissingVars(_))), "{r:?}");
    assert!(b.acts().is_empty());
    assert!(store.runs("f1").await.unwrap().is_empty());
}

// ---- replay ---------------------------------------------------------------------------

#[tokio::test]
async fn replay_runs_every_step_with_zero_llm_calls_and_records_the_run() {
    let b = FakeBrowser::new();
    let mut s2 = fill(label("Email"), "%email%");
    s2.postcondition = Some(Postcondition::ValueEquals {
        target: label("Email"),
        value: "%email%".into(),
    });
    let f = flow(vec![
        Step {
            action: Action::Navigate {
                url: "https://jobs.test/apply".into(),
            },
            locators: vec![],
            postcondition: Some(Postcondition::UrlMatches("*/apply".into())),
            irreversible: false,
            note: None,
        },
        s2,
        Step {
            action: Action::Wait {
                cond: WaitCond::Load,
            },
            locators: vec![],
            postcondition: None,
            irreversible: false,
            note: None,
        },
    ]);
    let store = stored(&f).await;
    let heal = FakeHeal::new(None);
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &heal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[("email", "me@x.test")]))
    .await
    .unwrap();

    assert_eq!(report.outcome, Outcome::Done);
    assert_eq!(heal.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        b.acts()[1],
        Action::Fill {
            target: Ref(3).into(),
            value: "me@x.test".into()
        }
    );
    assert_eq!(b.acts().len(), 3);
    let runs = store.runs("f1").await.unwrap();
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert!(run.ok && run.error.is_none() && run.finished_at.is_some());
    assert_eq!((run.llm_calls, run.tokens, run.healed_steps), (0, 0, 0));
    assert_eq!(run.flow_version, 1);
    assert_eq!(report.run.id, run.id);
}

#[tokio::test]
async fn failed_postcondition_stops_and_returns_a_heal_request() {
    let done = Postcondition::UrlMatches("*/thanks".into());
    let b = FakeBrowser {
        failing: vec![done.clone()],
        ..FakeBrowser::new()
    };
    let mut s1 = click(Locator::role("button", "Submit application"));
    s1.postcondition = Some(done.clone());
    let f = flow(vec![fill(label("Phone"), "1"), s1, click(label("Phone"))]);
    let store = stored(&f).await;
    let heal = FakeHeal::new(None);
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &heal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();

    let Outcome::NeedsHeal(req) = &report.outcome else {
        panic!("{:?}", report.outcome);
    };
    assert_eq!(req.step_index, 1);
    assert_eq!(req.failed, Some(done));
    assert_eq!(req.snapshot, page());
    assert_eq!(req.step, f.steps[1]);
    assert_eq!(heal.calls.load(Ordering::SeqCst), 1);
    assert_eq!(heal.seen.lock().unwrap()[0].step_index, 1);
    // The step after the failure never ran.
    assert_eq!(b.acts().len(), 2);
    let run = &store.runs("f1").await.unwrap()[0];
    assert!(!run.ok);
    assert!(run.error.as_deref().is_some_and(|e| e.contains("step 1")));
}

#[tokio::test]
async fn unlocatable_step_asks_for_heal_without_acting() {
    let b = FakeBrowser::new();
    let f = flow(vec![click(Locator::role("button", "Gone"))]);
    let store = stored(&f).await;
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &NoHeal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    let Outcome::NeedsHeal(req) = &report.outcome else {
        panic!("{:?}", report.outcome);
    };
    assert_eq!((req.step_index, req.failed.clone()), (0, None));
    assert!(b.acts().is_empty());
}

#[tokio::test]
async fn browser_error_on_act_asks_for_heal() {
    let b = FakeBrowser {
        broken: vec![Action::Click {
            target: Ref(4).into(),
        }],
        ..FakeBrowser::new()
    };
    let f = flow(vec![click(label("Phone"))]);
    let store = stored(&f).await;
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &NoHeal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    let Outcome::NeedsHeal(req) = &report.outcome else {
        panic!("{:?}", report.outcome);
    };
    // The error text can carry resolved values (e.g. a vault path); only its kind is kept.
    assert!(req.reason.starts_with("action failed"), "{}", req.reason);
    assert!(!req.reason.contains("element detached"), "{}", req.reason);
}

#[tokio::test]
async fn healed_step_runs_patches_a_new_version_and_records_cost() {
    let b = FakeBrowser::new();
    let f = flow(vec![
        click(Locator::role("button", "Old label")),
        click(label("Phone")),
    ]);
    let store = stored(&f).await;
    let fixed = click(Locator::role("button", "Submit application"));
    let heal = FakeHeal::new(Some(fixed.clone()));
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &heal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();

    assert_eq!(report.outcome, Outcome::Done);
    assert_eq!(
        b.acts(),
        vec![
            Action::Click {
                target: Ref(6).into()
            },
            Action::Click {
                target: Ref(4).into()
            },
        ]
    );
    assert_eq!(report.flow.version, 2);
    let current = store.get("f1").await.unwrap().unwrap();
    assert_eq!((current.version, &current.steps[0]), (2, &fixed));
    let old = store.get_version("f1", 1).await.unwrap().unwrap();
    assert_eq!(old.steps, f.steps);
    let run = &store.runs("f1").await.unwrap()[0];
    assert!(run.ok);
    assert_eq!((run.llm_calls, run.tokens, run.healed_steps), (1, 1200, 1));
    assert!((run.cost_usd - 0.002).abs() < 1e-9);
    assert_eq!(run.flow_version, 1);
}

#[tokio::test]
async fn healed_step_that_still_fails_is_not_saved() {
    let b = FakeBrowser::new();
    let f = flow(vec![click(Locator::role("button", "Old label"))]);
    let store = stored(&f).await;
    let heal = FakeHeal::new(Some(click(Locator::role("button", "Also gone"))));
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &heal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    assert!(matches!(report.outcome, Outcome::NeedsHeal(_)));
    assert_eq!(heal.calls.load(Ordering::SeqCst), 1);
    assert_eq!(store.get("f1").await.unwrap().unwrap().version, 1);
    let run = &store.runs("f1").await.unwrap()[0];
    assert_eq!((run.ok, run.llm_calls, run.healed_steps), (false, 1, 0));
}

#[tokio::test]
async fn a_live_approval_unanswered_or_refused_is_never_healed() {
    let step = click(Locator::role("button", "Submit"));
    let f = flow(vec![step.clone()]);
    let store = stored(&f).await;
    let heal = FakeHeal::new(Some(click(Locator::role("button", "Submit application"))));
    let live = Action::Click {
        target: Ref(5).into(),
    };
    for (msg, unanswered) in [
        (
            "approval_timeout: nobody answered within 120s; nothing ran",
            true,
        ),
        ("denied_by_user: the user said no; nothing ran", false),
    ] {
        let b = FakeBrowser {
            refused: vec![(live.clone(), msg)],
            ..FakeBrowser::new()
        };
        let r = Replayer::new(
            &b,
            &FakeConfirm::new(Decision::Approve),
            &heal,
            &store,
            &never,
        )
        .timing(TIMEOUT, TICK)
        .run(&f, &vars(&[]))
        .await;
        if unanswered {
            let Err(ReplayError::Browser(e)) = r else {
                panic!("{r:?}")
            };
            assert_eq!(e.code(), Some(bagent_core::Code::ApprovalTimeout));
        } else {
            let outcome = r.unwrap().outcome;
            assert!(
                matches!(outcome, Outcome::Denied { step_index: 0 }),
                "{outcome:?}"
            );
        }
    }
    assert_eq!(heal.calls.load(Ordering::SeqCst), 0, "nothing to heal");
}

#[tokio::test]
async fn apply_heals_patches_from_host_mode() {
    let f = flow(vec![click(label("Phone")), click(label("Email"))]);
    let store = stored(&f).await;
    let fixed = click(Locator::css("#phone"));
    let patched = apply_heals(&store, "f1", 1, vec![(0, fixed.clone())], &never)
        .await
        .unwrap();
    assert_eq!(patched.version, 2);
    assert_eq!(patched.steps, vec![fixed, f.steps[1].clone()]);
    assert!(
        apply_heals(&store, "f1", 2, vec![(5, f.steps[0].clone())], &never)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn host_heal_cannot_drop_the_irreversible_flag() {
    let f = flow(vec![click(label("Phone")), submit()]);
    let store = stored(&f).await;
    // The host sends the step back without the flag.
    let fixed = click(Locator::css("#send"));
    let patched = apply_heals(&store, "f1", 1, vec![(1, fixed)], &never)
        .await
        .unwrap();
    assert!(patched.steps[1].irreversible);
}

#[tokio::test]
async fn host_heal_is_reclassified() {
    let f = flow(vec![click(label("Phone")), click(label("Email"))]);
    let store = stored(&f).await;
    let fixed = click(Locator::role("button", "Submit application"));
    let patched = apply_heals(&store, "f1", 1, vec![(1, fixed)], &irreversible_reason)
        .await
        .unwrap();
    assert!(patched.steps[1].irreversible);
}

#[tokio::test]
async fn host_heal_against_a_stale_version_is_rejected() {
    let f = flow(vec![click(label("Phone")), click(label("Email"))]);
    let store = stored(&f).await;
    // An edit lands while the run that produced the heal was going.
    store
        .patch_if("f1", 1, vec![click(label("Email")), click(label("Phone"))])
        .await
        .unwrap();
    let r = apply_heals(
        &store,
        "f1",
        1,
        vec![(0, click(Locator::css("#p")))],
        &never,
    )
    .await;
    assert!(
        matches!(
            r,
            Err(ReplayError::Store(StoreError::VersionConflict { .. }))
        ),
        "{r:?}"
    );
    assert_eq!(store.get("f1").await.unwrap().unwrap().version, 2);
}

// ---- irreversible steps ---------------------------------------------------------------

fn submit() -> Step {
    Step {
        irreversible: true,
        note: Some("final submit".into()),
        ..click(Locator::role("button", "Submit application"))
    }
}

#[tokio::test]
async fn irreversible_step_asks_confirm_before_acting() {
    let b = FakeBrowser::new();
    let f = flow(vec![submit()]);
    let store = stored(&f).await;
    let confirm = FakeConfirm::new(Decision::Approve);
    let report = Replayer::new(&b, &confirm, &NoHeal, &store, &never)
        .timing(TIMEOUT, TICK)
        .run(&f, &vars(&[]))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Done);
    let asked = confirm.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].origin, "https://jobs.test");
    assert!(
        asked[0].summary.contains("Submit application"),
        "{}",
        asked[0].summary
    );
    assert_eq!(asked[0].reason, "final submit");
    assert_eq!(b.acts().len(), 1);
}

#[tokio::test]
async fn deny_aborts_without_acting() {
    let b = FakeBrowser::new();
    let f = flow(vec![click(label("Phone")), submit(), click(label("Email"))]);
    let store = stored(&f).await;
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Deny),
        &NoHeal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    assert_eq!(report.outcome, Outcome::Denied { step_index: 1 });
    assert_eq!(b.acts().len(), 1);
    let run = &store.runs("f1").await.unwrap()[0];
    assert!(!run.ok);
}

#[tokio::test]
async fn healed_step_keeps_the_irreversible_flag() {
    let b = FakeBrowser::new();
    let mut broken = submit();
    broken.locators = vec![Locator::role("button", "Old")];
    let f = flow(vec![broken]);
    let store = stored(&f).await;
    // The hook "forgets" the flag; replay must still confirm and must keep it in the patch.
    let heal = FakeHeal::new(Some(click(Locator::role("button", "Submit application"))));
    let confirm = FakeConfirm::new(Decision::Deny);
    let report = Replayer::new(&b, &confirm, &heal, &store, &never)
        .timing(TIMEOUT, TICK)
        .run(&f, &vars(&[]))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Denied { step_index: 0 });
    assert!(b.acts().is_empty());
    assert_eq!(confirm.asked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn approved_heal_is_saved_with_the_irreversible_flag() {
    let b = FakeBrowser::new();
    let mut broken = submit();
    broken.locators = vec![Locator::role("button", "Old")];
    let f = flow(vec![broken]);
    let store = stored(&f).await;
    let heal = FakeHeal::new(Some(click(Locator::role("button", "Submit application"))));
    let confirm = FakeConfirm::new(Decision::Approve);
    let report = Replayer::new(&b, &confirm, &heal, &store, &never)
        .timing(TIMEOUT, TICK)
        .run(&f, &vars(&[]))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Done);
    let v2 = store.get_version("f1", 2).await.unwrap().unwrap();
    assert!(v2.steps[0].irreversible);
}

#[tokio::test]
async fn classifier_gates_a_step_stored_without_the_flag() {
    let b = FakeBrowser::new();
    // e.g. an imported flow: a submit button with `irreversible: false`.
    let f = flow(vec![click(Locator::role("button", "Submit application"))]);
    let store = stored(&f).await;
    let confirm = FakeConfirm::new(Decision::Deny);
    let report = Replayer::new(&b, &confirm, &NoHeal, &store, &irreversible_reason)
        .timing(TIMEOUT, TICK)
        .run(&f, &vars(&[]))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Denied { step_index: 0 });
    assert!(b.acts().is_empty());
    let asked = confirm.asked.lock().unwrap().clone();
    assert!(
        asked[0].reason.contains("Submit application"),
        "{}",
        asked[0].reason
    );
}

#[tokio::test]
async fn classifier_sees_the_previous_step_for_enter() {
    let b = FakeBrowser::new();
    let enter = Step {
        action: Action::Press {
            key: "Enter".into(),
        },
        locators: vec![],
        postcondition: None,
        irreversible: false,
        note: None,
    };
    let f = flow(vec![
        fill(Locator::role("textbox", "Email"), "a@b.test"),
        enter,
    ]);
    let store = stored(&f).await;
    let confirm = FakeConfirm::new(Decision::Deny);
    let report = Replayer::new(&b, &confirm, &NoHeal, &store, &irreversible_reason)
        .timing(TIMEOUT, TICK)
        .run(&f, &vars(&[]))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Denied { step_index: 1 });
    assert_eq!(b.acts().len(), 1);
}

#[tokio::test]
async fn heal_of_a_classified_step_is_saved_irreversible() {
    let b = FakeBrowser::new();
    let mut s = click(Locator::role("button", "Old"));
    s.locators = vec![Locator::role("button", "Old")];
    let f = flow(vec![s]);
    let store = stored(&f).await;
    let heal = FakeHeal::new(Some(click(Locator::role("button", "Submit application"))));
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &heal,
        &store,
        &irreversible_reason,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    assert_eq!(report.outcome, Outcome::Done);
    assert!(report.flow.steps[0].irreversible);
}

#[tokio::test]
async fn irreversible_step_that_acted_is_never_healed_and_rerun() {
    let done = Postcondition::UrlMatches("*/thanks".into());
    let b = FakeBrowser {
        failing: vec![done.clone()],
        ..FakeBrowser::new()
    };
    let mut s = submit();
    s.postcondition = Some(done.clone());
    let f = flow(vec![s]);
    let store = stored(&f).await;
    let heal = FakeHeal::new(Some(submit()));
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &heal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    let Outcome::NeedsHeal(req) = &report.outcome else {
        panic!("{:?}", report.outcome);
    };
    assert_eq!(req.failed, Some(done));
    assert_eq!(heal.calls.load(Ordering::SeqCst), 0);
    assert_eq!(b.acts().len(), 1, "the submit ran once");
}

#[tokio::test]
async fn var_values_with_vault_placeholders_are_rejected() {
    let b = FakeBrowser::new();
    let f = flow(vec![fill(label("Email"), "%email%")]);
    let store = stored(&f).await;
    let r = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &NoHeal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[("email", "{{profile.password}}")]))
    .await;
    assert!(
        matches!(r, Err(ReplayError::UnsafeVars(ref v)) if v == &["email"]),
        "{r:?}"
    );
    assert!(b.acts().is_empty());
}

/// Decrements `n` if it is above zero; true while the fake page is still "loading".
fn countdown(n: &AtomicU32) -> bool {
    n.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| v.checked_sub(1))
        .is_ok()
}

const TIMEOUT: Duration = Duration::from_millis(40);
const TICK: Duration = Duration::from_millis(2);

// ---- polling ----------------------------------------------------------------------------

fn checked(s: Step) -> Step {
    Step {
        postcondition: Some(Postcondition::UrlMatches("*/apply".into())),
        ..s
    }
}

#[tokio::test]
async fn postcondition_is_polled_until_it_holds() {
    let b = FakeBrowser {
        late_checks: AtomicU32::new(3),
        ..FakeBrowser::new()
    };
    let f = flow(vec![checked(click(label("Phone")))]);
    let store = stored(&f).await;
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &NoHeal,
        &store,
        &never,
    )
    .timing(Duration::from_secs(5), TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    assert_eq!(report.outcome, Outcome::Done);
    assert_eq!(b.checks.load(Ordering::SeqCst), 4);
    assert_eq!(b.acts().len(), 1);
}

#[tokio::test]
async fn postcondition_that_never_holds_times_out_into_heal() {
    let cond = Postcondition::UrlMatches("*/apply".into());
    let b = FakeBrowser {
        failing: vec![cond.clone()],
        ..FakeBrowser::new()
    };
    let f = flow(vec![checked(click(label("Phone")))]);
    let store = stored(&f).await;
    let started = Instant::now();
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &NoHeal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    assert!(started.elapsed() >= TIMEOUT);
    let Outcome::NeedsHeal(req) = &report.outcome else {
        panic!("{:?}", report.outcome);
    };
    assert_eq!(req.failed, Some(cond));
    assert!(b.checks.load(Ordering::SeqCst) > 1);
    assert_eq!(
        b.acts().len(),
        1,
        "the action is not repeated while polling"
    );
}

#[tokio::test]
async fn locate_retries_until_the_element_renders() {
    let b = FakeBrowser {
        late_snaps: AtomicU32::new(2),
        ..FakeBrowser::new()
    };
    let f = flow(vec![click(label("Phone"))]);
    let store = stored(&f).await;
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &NoHeal,
        &store,
        &never,
    )
    .timing(Duration::from_secs(5), TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    assert_eq!(report.outcome, Outcome::Done);
    assert_eq!(b.snaps.load(Ordering::SeqCst), 3);
    assert_eq!(
        b.acts(),
        vec![Action::Click {
            target: Ref(4).into()
        }]
    );
}

#[tokio::test]
async fn locate_that_never_finds_times_out_into_heal() {
    let b = FakeBrowser::new();
    let f = flow(vec![click(Locator::role("button", "Gone"))]);
    let store = stored(&f).await;
    let started = Instant::now();
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &NoHeal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    assert!(started.elapsed() >= TIMEOUT);
    assert!(matches!(report.outcome, Outcome::NeedsHeal(_)));
    // Several locate attempts plus the snapshot for the heal request.
    assert!(b.snaps.load(Ordering::SeqCst) > 2);
    assert!(b.acts().is_empty());
}

#[tokio::test]
async fn an_approved_step_whose_action_errors_is_never_healed_and_rerun() {
    // M4: the click went out, then settling timed out; heal re-ran the submit.
    let live = Action::Click {
        target: Ref(6).into(),
    };
    let b = FakeBrowser {
        broken: vec![live],
        ..FakeBrowser::new()
    };
    let f = flow(vec![submit()]);
    let store = stored(&f).await;
    let heal = FakeHeal::new(Some(submit()));
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &heal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    let Outcome::NeedsHeal(req) = &report.outcome else {
        panic!("{:?}", report.outcome);
    };
    assert!(req.reason.contains("may have run"), "{}", req.reason);
    assert_eq!(heal.calls.load(Ordering::SeqCst), 0);
    assert_eq!(b.acts().len(), 1, "the submit ran once");
}

#[tokio::test]
async fn a_step_only_the_live_guard_confirmed_is_never_healed_and_rerun() {
    // M4: the replayer's classifier passed "Continue"; the guard asked (submit button in a
    // checkout form); the postcondition then failed and heal re-ran it.
    let done = Postcondition::UrlMatches("*/thanks".into());
    let b = FakeBrowser {
        failing: vec![done.clone()],
        confirmed: vec![Action::Click {
            target: Ref(5).into(),
        }],
        ..FakeBrowser::new()
    };
    let mut s = click(Locator::role("button", "Submit"));
    s.postcondition = Some(done);
    let f = flow(vec![s.clone()]);
    let store = stored(&f).await;
    let heal = FakeHeal::new(Some(s));
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &heal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[]))
    .await
    .unwrap();
    assert!(matches!(report.outcome, Outcome::NeedsHeal(_)));
    assert_eq!(heal.calls.load(Ordering::SeqCst), 0);
    assert_eq!(b.acts().len(), 1);
}

#[tokio::test]
async fn concatenated_vars_cannot_form_a_vault_placeholder() {
    // L10: each value passed the `{{` check, but "%a%%b%" became {{profile.password}}.
    let b = FakeBrowser::new();
    let f = flow(vec![fill(label("Email"), "%a%%b%")]);
    let store = stored(&f).await;
    let run = |v| {
        let (b, store) = (&b, &store);
        let f = f.clone();
        async move {
            Replayer::new(
                b,
                &FakeConfirm::new(Decision::Approve),
                &NoHeal,
                store,
                &never,
            )
            .timing(TIMEOUT, TICK)
            .run(&f, &v)
            .await
        }
    };
    let r = run(vars(&[("a", "{"), ("b", "{profile.password}}")])).await;
    assert!(
        matches!(&r, Err(ReplayError::UnsafeVars(v)) if v == &["a", "b"]),
        "{r:?}"
    );
    let r = run(vars(&[("a", "{{profile."), ("b", "password}}")])).await;
    assert!(matches!(r, Err(ReplayError::UnsafeVars(_))), "{r:?}");
    assert!(b.acts().is_empty());
    // A stored placeholder next to a var is fine.
    let f = flow(vec![fill(label("Email"), "{{profile.email}} %a%")]);
    let store = stored(&f).await;
    let r = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &NoHeal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &vars(&[("a", "x")]))
    .await
    .unwrap();
    assert_eq!(r.outcome, Outcome::Done);
}

// ---- multi-tab ---------------------------------------------------------------------------

/// Tabs by flow alias, each with its own URL. Tab actions open, switch and close them; every
/// other action lands in the current tab, which snapshots, URLs and checks also read.
struct FakeTabs {
    tabs: Mutex<HashMap<String, String>>,
    current: Mutex<Option<String>>,
    acts: Mutex<Vec<(String, Action)>>,
}

impl FakeTabs {
    fn new(alias: &str, url: &str) -> Self {
        Self {
            tabs: Mutex::new(HashMap::from([(alias.into(), url.into())])),
            current: Mutex::new(Some(alias.into())),
            acts: Mutex::default(),
        }
    }
    fn here(&self) -> bagent_core::Result<(String, String)> {
        let cur = self.current.lock().unwrap().clone();
        let cur = cur.ok_or_else(|| Error::Other("no current tab".into()))?;
        let url = self.tabs.lock().unwrap()[&cur].clone();
        Ok((cur, url))
    }
}

#[async_trait]
impl Browser for FakeTabs {
    async fn snapshot(&self, _: &SnapshotOpts) -> bagent_core::Result<Snapshot> {
        let (_, url) = self.here()?;
        Ok(Snapshot { url, ..page() })
    }
    async fn act(&self, action: &Action) -> bagent_core::Result<ActOutcome> {
        let missing = |t: &str| Error::Other(format!("no tab {t}"));
        match action {
            Action::OpenTab { url, tab } => {
                self.tabs.lock().unwrap().insert(tab.clone(), url.clone());
                *self.current.lock().unwrap() = Some(tab.clone());
            }
            Action::SwitchTab { tab } => {
                if !self.tabs.lock().unwrap().contains_key(tab) {
                    return Err(missing(tab));
                }
                *self.current.lock().unwrap() = Some(tab.clone());
            }
            Action::CloseTab { tab } => {
                self.tabs
                    .lock()
                    .unwrap()
                    .remove(tab)
                    .ok_or_else(|| missing(tab))?;
                let mut cur = self.current.lock().unwrap();
                if cur.as_deref() == Some(tab) {
                    *cur = None;
                }
            }
            a => {
                let (cur, _) = self.here()?;
                if let Action::Navigate { url } = a {
                    self.tabs.lock().unwrap().insert(cur.clone(), url.clone());
                }
                self.acts.lock().unwrap().push((cur, a.clone()));
            }
        }
        Ok(ActOutcome {
            effects: Default::default(),
            url: self.here().map(|h| h.1).unwrap_or_default(),
            navigated: true,
            note: None,
        })
    }
    async fn read_text(&self, _: Option<&Target>) -> bagent_core::Result<String> {
        Ok(PAGE.into())
    }
    async fn url(&self) -> bagent_core::Result<String> {
        Ok(self.here()?.1)
    }
    async fn check(&self, cond: &Postcondition) -> bagent_core::Result<bool> {
        let (_, url) = self.here()?;
        Ok(match cond {
            Postcondition::UrlMatches(p) => url.contains(p.trim_matches('*')),
            _ => true,
        })
    }
}

fn tab_step(action: Action, url_has: Option<&str>) -> Step {
    Step {
        action,
        locators: vec![],
        postcondition: url_has.map(|u| Postcondition::UrlMatches(format!("*{u}*"))),
        irreversible: false,
        note: None,
    }
}

#[tokio::test]
async fn multi_tab_flow_opens_acts_switches_acts_and_closes() {
    let b = FakeTabs::new("t1", "https://jobs.test/apply");
    let f = flow(vec![
        tab_step(
            Action::OpenTab {
                url: "https://mail.test/inbox".into(),
                tab: "t2".into(),
            },
            Some("mail.test"),
        ),
        fill(label("Email"), "in t2"),
        // Postconditions are checked on the tab the step leaves current.
        tab_step(Action::SwitchTab { tab: "t1".into() }, Some("jobs.test")),
        fill(label("Email"), "in t1"),
        tab_step(Action::CloseTab { tab: "t2".into() }, None),
    ]);
    let store = stored(&f).await;
    let confirm = FakeConfirm::new(Decision::Deny);
    let report = Replayer::new(&b, &confirm, &NoHeal, &store, &irreversible_reason)
        .timing(TIMEOUT, TICK)
        .run(&f, &HashMap::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, Outcome::Done, "{:?}", report.run.error);
    let fill_in = |tab: &str, value: &str| {
        (
            tab.to_string(),
            Action::Fill {
                target: Ref(3).into(),
                value: value.into(),
            },
        )
    };
    assert_eq!(
        *b.acts.lock().unwrap(),
        vec![fill_in("t2", "in t2"), fill_in("t1", "in t1")]
    );
    assert_eq!(
        b.tabs.lock().unwrap().keys().collect::<Vec<_>>(),
        vec!["t1"]
    );
    // Tab changes are never irreversible: nothing asked.
    assert!(confirm.asked.lock().unwrap().is_empty());
    assert_eq!(report.run.llm_calls, 0);
}

#[tokio::test]
async fn switching_to_a_tab_the_flow_never_opened_needs_heal() {
    let b = FakeTabs::new("t1", "https://jobs.test/apply");
    let f = flow(vec![tab_step(Action::SwitchTab { tab: "t9".into() }, None)]);
    let store = stored(&f).await;
    let report = Replayer::new(
        &b,
        &FakeConfirm::new(Decision::Approve),
        &NoHeal,
        &store,
        &never,
    )
    .timing(TIMEOUT, TICK)
    .run(&f, &HashMap::new())
    .await
    .unwrap();
    assert!(
        matches!(&report.outcome, Outcome::NeedsHeal(r) if r.step_index == 0),
        "{:?}",
        report.outcome
    );
}
