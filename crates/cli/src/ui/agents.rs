//! `/api/agents`: the coding agents Druzhe connects to (MCP server and skill), for the Welcome
//! page and the Connection page. The work is `crate::agents`, shared with `druzhe connect`.

use super::*;
use crate::agents;
use crate::setup;

/// Written once the Welcome page has connected the agents: later visits open on the Live
/// page and never connect by themselves again.
fn onboarded_file(paths: &Paths) -> PathBuf {
    paths.data_dir.join("agents-onboarded")
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct HostsBody {
    hosts: Option<Vec<String>>,
}

impl Ui {
    fn agent_env(&self) -> std::result::Result<agents::Env, ApiError> {
        lock(&self.agent_env).clone().ok_or_else(|| {
            ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "agent setup is not available in this process".into(),
            )
        })
    }

    fn agents_view(&self, env: &agents::Env) -> Value {
        let store_url = setup::store_id()
            .ok()
            .flatten()
            .map(|id| format!("https://chromewebstore.google.com/detail/{id}"));
        json!({
            "first_run": !onboarded_file(&self.svc.paths).exists(),
            "agents": env.agents(),
            "extension": {"store_url": store_url},
        })
    }

    /// Runs connect or disconnect off the async runtime (it runs the hosts' CLIs), audits
    /// each change and answers with the outcomes and the new state.
    async fn change_agents(self: &Arc<Self>, body: &Bytes, disconnect: bool) -> ApiResult {
        let b: HostsBody = if body.is_empty() {
            HostsBody::default()
        } else {
            parse(body)?
        };
        let env = self.agent_env()?;
        if disconnect && b.hosts.as_ref().is_none_or(Vec::is_empty) {
            return Err(ApiError::bad("name the agents to disconnect in `hosts`"));
        }
        let kinds =
            agents::select(&env, b.hosts.as_deref()).map_err(|e| ApiError::bad(e.to_string()))?;
        let paths = self.svc.paths.clone();
        let ui = self.clone();
        let v = tokio::task::spawn_blocking(move || -> Result<Value> {
            let mut run = |a: &[String]| env.run(a);
            let mut v = json!({});
            let outcomes = if disconnect {
                agents::disconnect(&env, &kinds, &mut run)
            } else {
                // The extension's native host comes with it, as with `druzhe connect`.
                v["native_host"] = match crate::commands::install_native_host(
                    &env.home,
                    &paths,
                    &setup::Options::default(),
                ) {
                    Ok(_) => json!({"ok": true}),
                    Err(e) => json!({"ok": false, "error": format!("{e:#}")}),
                };
                let o = agents::connect(&env, &kinds, &mut run);
                write_private(&onboarded_file(&paths), "")?;
                o
            };
            for t in agents::audit_lines(&outcomes) {
                ui.svc.record_timing(t);
            }
            v["results"] = json!(outcomes);
            let view = ui.agents_view(&env);
            v["first_run"] = view["first_run"].clone();
            v["agents"] = view["agents"].clone();
            v["extension"] = view["extension"].clone();
            Ok(v)
        })
        .await
        .map_err(|e| anyhow::anyhow!("agent setup: {e}"))??;
        self.ingest_audit();
        // The steps are done: don't leave them showing as a running run.
        let failed = v["results"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|r| r["steps"].as_array().into_iter().flatten())
            .find_map(|s| s["error"].as_str().map(String::from));
        let status = if failed.is_some() {
            RunStatus::Failed
        } else {
            RunStatus::Done
        };
        lock(&self.runs).finish_task(agents::AUDIT_TASK, status, failed, now_ms());
        self.send_status_changes();
        Ok(Json(v))
    }
}

pub(super) async fn agents_get(State(ui): State<Arc<Ui>>) -> ApiResult {
    let env = ui.agent_env()?;
    Ok(Json(ui.agents_view(&env)))
}

pub(super) async fn agents_connect(State(ui): State<Arc<Ui>>, body: Bytes) -> ApiResult {
    ui.change_agents(&body, false).await
}

pub(super) async fn agents_disconnect(State(ui): State<Arc<Ui>>, body: Bytes) -> ApiResult {
    ui.change_agents(&body, true).await
}
