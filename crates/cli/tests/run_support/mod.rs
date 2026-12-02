//! A daemon on a temp socket with a fake page and the scripted provider, shared by the
//! `run` and `bench` tests.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bagent::api::{Command, Response, RunArgs};
use bagent::config::{Config, Paths, ProviderConfig};
use bagent::daemon::{Client, bind, serve};
use bagent::service::{Parts, Service};
use bagent_core::{
    ActOutcome, Action, Browser, Confirm, ConfirmRequest, Decision, Postcondition, Ref, RefInfo,
    Result, Snapshot, SnapshotOpts, Target,
};
use bagent_flow::FlowStore;
use bagent_guard::{AuditLog, Vault};
use serde_json::Value;

/// A form with a "First Name" textbox @e1 and a "Submit" button @e2.
#[derive(Default)]
pub struct FakePage {
    url: Mutex<String>,
    filled: Mutex<Vec<String>>,
    /// Snapshots that work before the tab "crashes"; `None`: never.
    pub snapshots_left: Mutex<Option<usize>>,
}

impl FakePage {
    pub fn filled(&self) -> Vec<String> {
        self.filled.lock().unwrap().clone()
    }
}

#[async_trait]
impl Browser for FakePage {
    async fn snapshot(&self, _: &SnapshotOpts) -> Result<Snapshot> {
        if let Some(n) = self.snapshots_left.lock().unwrap().as_mut() {
            if *n == 0 {
                return Err(bagent_core::Error::Transport("tab crashed".into()));
            }
            *n -= 1;
        }
        let info = |n, role: &str, name: &str| RefInfo {
            r#ref: Ref(n),
            role: role.into(),
            name: name.into(),
            frame_id: None,
        };
        Ok(Snapshot {
            url: self.url.lock().unwrap().clone(),
            title: "Form".into(),
            text: "- textbox \"First Name\" [ref=e1]\n- button \"Submit\" [ref=e2]".into(),
            refs: vec![
                info(1, "textbox", "First Name"),
                info(2, "button", "Submit"),
            ],
        })
    }
    async fn act(&self, a: &Action) -> Result<ActOutcome> {
        match a {
            Action::Navigate { url } => *self.url.lock().unwrap() = url.clone(),
            Action::Fill { value, .. } => self.filled.lock().unwrap().push(value.clone()),
            _ => {}
        }
        Ok(ActOutcome {
            effects: Default::default(),
            url: self.url.lock().unwrap().clone(),
            navigated: matches!(a, Action::Navigate { .. }),
            note: None,
        })
    }
    async fn read_text(&self, _: Option<&Target>) -> Result<String> {
        Ok(String::new())
    }
    async fn url(&self) -> Result<String> {
        Ok(self.url.lock().unwrap().clone())
    }
    async fn check(&self, _: &Postcondition) -> Result<bool> {
        Ok(true)
    }
}

/// Approves everything. With `cancel` set, it first stops the asking run, as the dashboard's
/// Stop would while the user looks at the confirmation; `asked` keeps the run ids it saw.
#[derive(Default)]
pub struct Approve {
    pub cancel: std::sync::OnceLock<Arc<Service>>,
    pub asked: Mutex<Vec<Option<String>>>,
}

#[async_trait]
impl Confirm for Approve {
    async fn confirm(&self, req: &ConfirmRequest) -> Result<Decision> {
        self.asked.lock().unwrap().push(req.run_id.clone());
        if let (Some(svc), Some(id)) = (self.cancel.get(), &req.run_id) {
            assert!(svc.cancel_run(id), "run {id} is not registered");
        }
        Ok(Decision::Approve)
    }
}

/// Short and unique: Unix socket paths are limited to ~104 bytes on macOS.
pub fn temp_dir(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("bg-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Config with one `script` provider named `fake` replaying `script`, opus on top and
/// haiku as the cheap tier.
pub fn fake_config(script: &Value) -> Config {
    let path = temp_dir("script").join("script.json");
    std::fs::write(&path, serde_json::to_vec(script).unwrap()).unwrap();
    let mut c = Config::default();
    c.providers.insert(
        "fake".into(),
        ProviderConfig {
            kind: "script".into(),
            api_key: None,
            base_url: None,
            script: Some(path),
        },
    );
    c.tiers.top = Some("fake/claude-opus-5-5".into());
    c.tiers.cheap = Some("fake/claude-haiku-5-5".into());
    c
}

pub struct Harness {
    pub paths: Paths,
    pub browser: Arc<FakePage>,
    pub svc: Arc<Service>,
    pub confirm: Arc<Approve>,
}

impl Harness {
    pub async fn start(name: &str, config: Config) -> Self {
        let dir = temp_dir(name);
        let paths = Paths {
            config_dir: dir.join("c"),
            data_dir: dir.join("d"),
            runtime_dir: dir.join("r"),
        };
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let profile = "first_name = \"Ada\"";
        std::fs::write(paths.config_dir.join("profile.toml"), profile).unwrap();
        let confirm = Arc::new(Approve::default());
        let svc = Service::from_parts(Parts {
            paths: paths.clone(),
            config,
            store: FlowStore::in_memory().await.unwrap(),
            audit: AuditLog::open(&paths.audit_log()).unwrap(),
            vault: Vault::from_toml(profile).unwrap(),
            confirm: confirm.clone(),
        });
        let browser = Arc::new(FakePage::default());
        svc.set_browser(browser.clone()).await;
        let svc = Arc::new(svc);
        let listener = bind(&paths.socket()).await.unwrap();
        tokio::spawn(serve(listener, svc.clone(), Duration::from_secs(60)));
        Self {
            paths,
            browser,
            svc,
            confirm,
        }
    }

    pub async fn client(&self) -> Client {
        Client::connect(&self.paths.socket()).await.unwrap()
    }

    pub async fn call(&self, cmd: Command) -> Response {
        self.client().await.call(cmd).await.unwrap()
    }

    /// The final response and the events streamed before it.
    pub async fn run(&self, args: RunArgs) -> (Response, Vec<Value>) {
        let mut events = Vec::new();
        let resp = self
            .client()
            .await
            .call_streaming(Command::Run(args), |e| events.push(e))
            .await
            .unwrap();
        (resp, events)
    }
}
