//! The permissions the dashboard's Settings edit: approval mode and trusted sites, per-agent
//! access, the allowlist, upload folders and "Any tab". Only the user changes them: the
//! dashboard API, and the extension's "Any tab" switch over the relay. No socket command or
//! MCP tool reaches this module.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::{AGENTS, Access, ApprovalMode, Config};

/// A change to the permissions; absent fields keep what is there.
#[derive(Debug, Default, Deserialize)]
pub struct Patch {
    #[serde(default)]
    pub approvals_mode: Option<ApprovalMode>,
    #[serde(default)]
    pub trusted_sites: Option<Vec<String>>,
    /// Also show approvals in a native dialog.
    #[serde(default)]
    pub native_dialog: Option<bool>,
    /// Access by agent id (see `config::AGENTS`), shaped as [`view`] lists it.
    #[serde(default)]
    pub agents: Option<Vec<AgentAccess>>,
    /// The allowlist (`guard.allowlist`).
    #[serde(default)]
    pub sites: Option<Vec<String>>,
    /// Folders `upload` may read from (absolute or `~/`).
    #[serde(default)]
    pub upload_dirs: Option<Vec<PathBuf>>,
    /// The agent may use any tab (`chrome.any_tab`).
    #[serde(default)]
    pub any_tab: Option<bool>,
    /// Druzhe's tabs stay in the background, never in front (`chrome.background`).
    #[serde(default)]
    pub background: Option<bool>,
    /// A task's tabs close when it ends (`chrome.close_tabs_when_done`).
    #[serde(default)]
    pub close_tabs_when_done: Option<bool>,
}

/// One agent's row; the view's `label` is ignored on the way in.
#[derive(Debug, Deserialize)]
pub struct AgentAccess {
    pub id: String,
    pub access: Access,
}

/// The permissions in `c`, and the profile's key names (never its values).
pub fn view(c: &Config, profile_keys: &[String]) -> Value {
    let agents: Vec<Value> = AGENTS
        .iter()
        .map(|(id, label)| json!({"id": id, "label": label, "access": c.access(id)}))
        .collect();
    json!({
        "approvals_mode": c.approvals.mode,
        "trusted_sites": c.approvals.trusted_sites,
        "native_dialog": c.approvals.native_dialog,
        "agents": agents,
        "sites": c.guard.allowlist,
        "upload_dirs": c.guard.upload_dirs,
        "any_tab": c.chrome.any_tab,
        "background": c.chrome.background,
        "close_tabs_when_done": c.chrome.close_tabs_when_done,
        "profile_keys": profile_keys,
    })
}

/// Applies `p` to `c`, all or nothing. Errors are for the user. `own` are Druzhe's own
/// folders, never upload folders.
pub fn apply(c: &mut Config, p: Patch, own: &[PathBuf]) -> Result<()> {
    if let Some(t) = &p.trusted_sites {
        bagent_guard::OriginAllowlist::new(t).context("trusted sites")?;
    }
    if let Some(s) = &p.sites {
        bagent_guard::OriginAllowlist::new(s).context("allowlist")?;
    }
    if let Some(agents) = &p.agents
        && let Some(a) = agents.iter().find(|a| !AGENTS.iter().any(|k| k.0 == a.id))
    {
        bail!("unknown agent {:?}", a.id);
    }
    if let Some(dirs) = &p.upload_dirs {
        // A folder already listed stays, even if it is gone; a new one must be a real folder
        // and never the home folder or the root.
        let home = crate::config::home();
        for d in dirs.iter().filter(|d| !c.guard.upload_dirs.contains(d)) {
            crate::config::upload_dir(d, home.as_deref(), own).context("upload folders")?;
        }
    }
    if let Some(m) = p.approvals_mode {
        c.approvals.mode = m;
    }
    if let Some(t) = p.trusted_sites {
        c.approvals.trusted_sites = t;
    }
    if let Some(on) = p.native_dialog {
        c.approvals.native_dialog = on;
    }
    if let Some(agents) = p.agents {
        for a in agents {
            c.agents.entry(a.id).or_default().access = a.access;
        }
    }
    if let Some(s) = p.sites {
        c.guard.allowlist = s;
    }
    if let Some(dirs) = p.upload_dirs {
        c.guard.upload_dirs = dirs;
    }
    if let Some(on) = p.any_tab {
        c.chrome.any_tab = on;
    }
    if let Some(on) = p.background {
        c.chrome.background = on;
    }
    if let Some(on) = p.close_tabs_when_done {
        c.chrome.close_tabs_when_done = on;
    }
    Ok(())
}

/// The error an agent gets for a tool its access does not allow.
pub fn refused(label: &str, access: Access, tool: &str) -> String {
    match access {
        Access::Off => format!(
            "Druzhe is off for {label}: the user turned it off in Druzhe's Settings \
             (Agents). Every tool is refused; ask the user to turn it back on."
        ),
        _ => format!(
            "{tool} refused: {label} is read only in Druzhe's Settings (Agents). You can \
             look, read and navigate, but not act on a page; ask the user to allow it."
        ),
    }
}

/// MCP tools a read-only agent may still call: they look, read, wait or move between pages
/// and tabs, but never act on one or run a flow.
pub const READ_TOOLS: &[&str] = &[
    "tabs",
    "tab_open",
    "tab_switch",
    "tab_close",
    "tab_rename",
    "attach",
    "navigate",
    "snapshot",
    "form",
    "read",
    "wait",
    "wait_for_user",
    "flow_list",
    "record_start",
    "record_stop",
    "web_search",
    "web_read",
];

/// Whether `access` lets an agent call `tool`.
pub fn allows(access: Access, tool: &str) -> bool {
    match access {
        Access::Act => true,
        Access::Read => READ_TOOLS.contains(&tool),
        Access::Off => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(v: Value) -> Patch {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn view_lists_every_agent_and_only_key_names() {
        let mut c = Config::default();
        c.agents.entry("codex".into()).or_default().access = Access::Read;
        let v = view(&c, &["email".into()]);
        assert_eq!(v["approvals_mode"], "ask");
        assert_eq!(v["agents"].as_array().unwrap().len(), AGENTS.len());
        assert_eq!(
            v["agents"][1],
            json!({"id": "codex", "label": "Codex", "access": "read"})
        );
        assert_eq!(v["agents"][0]["access"], "act");
        assert_eq!(v["profile_keys"], json!(["email"]));
    }

    #[test]
    fn apply_sets_only_what_is_given_and_checks_it_all_first() {
        let mut c = Config::default();
        c.guard.allowlist = vec!["keep.test".into()];
        apply(
            &mut c,
            patch(
                json!({"approvals_mode": "off", "trusted_sites": ["shop.test"],
                         "agents": [{"id": "other", "access": "off"},
                                    {"id": "run", "label": "x", "access": "read"}]}),
            ),
            &[],
        )
        .unwrap();
        assert_eq!(c.approvals.mode, ApprovalMode::Off);
        assert_eq!(c.approvals.trusted_sites, ["shop.test"]);
        assert_eq!(c.access("other"), Access::Off);
        assert_eq!(c.access("run"), Access::Read);
        assert_eq!(c.guard.allowlist, ["keep.test"]);
        let before = c.clone();
        for bad in [
            json!({"approvals_mode": "ask", "trusted_sites": ["bad/site"]}),
            json!({"approvals_mode": "ask", "sites": ["*"]}),
            json!({"approvals_mode": "ask", "agents": [{"id": "nobody", "access": "off"}]}),
            json!({"approvals_mode": "ask", "upload_dirs": ["/"]}),
        ] {
            assert!(apply(&mut c, patch(bad.clone()), &[]).is_err(), "{bad}");
            assert_eq!(c, before, "{bad} changed something");
        }
        assert!(serde_json::from_value::<Patch>(json!({"approvals_mode": "never"})).is_err());
    }

    #[test]
    fn read_only_allows_looking_not_acting() {
        for t in [
            "snapshot",
            "read",
            "tabs",
            "web_read",
            "web_search",
            "wait_for_user",
            "navigate",
        ] {
            assert!(allows(Access::Read, t), "{t}");
            assert!(!allows(Access::Off, t), "{t}");
        }
        for t in ["act", "batch", "flow_run", "flow_heal", "flow_save"] {
            assert!(!allows(Access::Read, t), "{t}");
            assert!(allows(Access::Act, t), "{t}");
        }
        assert!(refused("Codex", Access::Off, "read").contains("Druzhe's Settings (Agents)"));
        assert!(refused("Codex", Access::Read, "act").starts_with("act refused"));
    }
}
