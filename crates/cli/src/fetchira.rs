//! MCP client for fetchira (`fetchira serve` over stdio), behind the `web_search` and
//! `web_read` tools. Started on first use; a missing binary only disables those tools.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::transport::TokioChildProcess;
use rmcp::{RoleClient, ServiceExt};
use serde_json::Value;
use tokio::sync::Mutex;

pub struct Fetchira {
    program: String,
    client: Mutex<Option<RunningService<RoleClient, ()>>>,
}

impl Fetchira {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            client: Mutex::new(None),
        }
    }

    /// `$BAGENT_FETCHIRA`, else `fetchira` from `PATH`.
    pub fn from_env() -> Self {
        Self::new(std::env::var("BAGENT_FETCHIRA").unwrap_or_else(|_| "fetchira".into()))
    }

    /// Calls a fetchira tool and returns its text content.
    pub async fn call(&self, tool: &str, args: Value) -> Result<String> {
        let Value::Object(args) = args else {
            bail!("fetchira args must be an object");
        };
        let mut guard = self.client.lock().await;
        let client = match guard.take() {
            Some(c) => c,
            None => self.start().await?,
        };
        let params = CallToolRequestParams::new(tool.to_string()).with_arguments(args);
        // A failed call drops the client, so a crashed fetchira is restarted next time.
        let res = client.call_tool(params).await.context("fetchira")?;
        *guard = Some(client);
        let text: Vec<&str> = res
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
            .collect();
        let text = text.join("\n");
        if res.is_error == Some(true) {
            bail!("fetchira {tool}: {text}");
        }
        Ok(text)
    }

    async fn start(&self) -> Result<RunningService<RoleClient, ()>> {
        // Looked up first so a missing binary never forks: a child that fails to exec still
        // holds the parent's fds (sockets included) until it exits.
        let Some(program) = find_program(&self.program) else {
            bail!(
                "web_search and web_read are disabled: fetchira is not installed \
                 (`{}` not found on PATH). Install fetchira and restart bagent.",
                self.program
            );
        };
        let mut cmd = tokio::process::Command::new(program);
        cmd.arg("serve");
        let child = TokioChildProcess::new(cmd).context("start fetchira")?;
        ().serve(child).await.context("fetchira handshake")
    }
}

/// `program` itself when it is a path, else the first match on `PATH`.
fn find_program(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let p = PathBuf::from(program);
        return p.is_file().then_some(p);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn missing_binary_gives_a_clear_message() {
        let f = Fetchira::new("bagent-no-such-fetchira");
        let e = f.call("search", json!({"query": "x"})).await.unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("fetchira is not installed"), "{msg}");
    }
}
