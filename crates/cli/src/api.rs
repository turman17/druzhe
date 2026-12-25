//! JSON-lines API over the daemon socket, shaped like agent-browser's:
//! `{"id", "action", ...}` in, `{"id", "success", "data", "error"}` out, one object per line.

use std::collections::BTreeMap;
use std::path::PathBuf;

use bagent_core::{Action, SnapshotOpts, Step, Target};
use bagent_guard::ToolTiming;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub id: String,
    #[serde(flatten)]
    pub cmd: Command,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Command {
    Status,
    Shutdown,
    /// Reloads the Druzhe extension, then waits for it to link again (`connected`).
    ExtensionReload,
    /// Connects to Chrome (if not yet) and attaches to a tab. With no source, follows
    /// `chrome.mode` from the config.
    Attach {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ws_url: Option<String>,
        /// `--remote-debugging-port` of a Chrome on 127.0.0.1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_data_dir: Option<PathBuf>,
        #[serde(default)]
        extension: bool,
        /// Tab id, or its index in `tabs`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
    },
    Tabs,
    /// Opens `url` in an agent-owned tab and makes it current: an idle Druzhe tab of the same
    /// site, else (or with `new` or `keep`) a new one. `keep`: it stays open after the task
    /// and is never reused.
    TabOpen {
        url: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        new: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        keep: bool,
    },
    /// Makes a tab (id or name) current, attaching it if allowed, and brings it to the front.
    TabSwitch {
        tab_id: String,
    },
    /// Closes a tab (id or name; empty: the current tab) the agent opened.
    TabClose {
        #[serde(default)]
        tab_id: String,
    },
    /// Names a tab Druzhe uses (id or name); no `name` clears it.
    TabRename {
        tab_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Snapshot {
        #[serde(default)]
        opts: SnapshotOpts,
    },
    Act {
        step: Action,
        /// Origin allowlist for this action; empty uses the config default.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allow: Vec<String>,
        /// `generation` of the snapshot the step's ref came from; a ref from an older snapshot (any
        /// client's snapshot or a navigation renumbers refs) is refused.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<u64>,
    },
    Read {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Target>,
    },
    FlowList,
    FlowShow {
        name: String,
    },
    FlowExport {
        name: String,
    },
    FlowImport {
        json: String,
    },
    FlowDelete {
        name: String,
    },
    FlowRun {
        name: String,
        #[serde(default)]
        vars: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allow: Vec<String>,
    },
    /// Learned approvals: what buttons were seen to do, and the user's choices.
    LearnedList,
    /// Forgets one remembered button by its key (from `LearnedList`).
    LearnedForget {
        key: String,
    },
    /// Runs a task with the standalone agent. Streams `{"id", "event"}` lines before the
    /// final response.
    Run(RunArgs),
    /// Native messaging host only: after the ok response, the connection carries `RelayMsg`
    /// JSON lines between the daemon and the extension until either side closes.
    ExtensionLink,
    /// `druzhe ui` while agents' `druzhe mcp` sessions use the daemon: the daemon serves the
    /// dashboard on `port` (0: any free one) and returns its `url`.
    UiStart {
        #[serde(default)]
        port: u16,
    },
    /// `druzhe mcp` only: opens its session. The connection stays open for the session's life:
    /// the daemon streams the confirmations of this session's actions as events, the client
    /// answers them on it (`{"answer", "approve"}` lines), and closing it ends the session.
    /// A daemon of another `version` refuses, or shuts down to be replaced when no session
    /// and no request uses it (`{"replace": true}`).
    Session {
        version: String,
        /// The host's `clientInfo.name`, e.g. `claude-code`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<String>,
    },
    /// A snapshot as the MCP host keeps it (`{"snapshot", "generation"}`), not yet fenced.
    SnapshotRaw {
        #[serde(default)]
        opts: SnapshotOpts,
    },
    /// The page URL and its visible text (or of `target`), not yet fenced.
    ReadRaw {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Target>,
    },
    /// The id of the current tab, without connecting.
    CurrentTab,
    /// Turns the activity overlay on attached tabs on or off.
    Overlay {
        on: bool,
    },
    /// Hands the current tab to the user for a human check; `{"solved"}`.
    WaitForUser {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        timeout_s: u64,
    },
    /// How long a host tool that ran no action took.
    Timing(ToolTiming),
    /// Checks `url` against the allowlist and our own services.
    CheckUrl {
        url: String,
    },
    /// Saves recorded steps as flow `name`; `overwrite` replaces the flow at `version`.
    FlowSave {
        name: String,
        steps: Vec<Step>,
        url_patterns: Vec<String>,
        #[serde(default)]
        vars: Vec<String>,
        #[serde(default)]
        overwrite: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u32>,
    },
    /// Saves a host task that ended well as a new flow: none when a flow has the same
    /// actions, else `name`, or `name (2)`, ... when that is taken.
    FlowAutoSave {
        name: String,
        steps: Vec<Step>,
        url_patterns: Vec<String>,
        #[serde(default)]
        vars: Vec<String>,
    },
    /// Replaces step `index` of flow `name`, if it is still at `version`.
    FlowHeal {
        name: String,
        index: usize,
        version: u32,
        step: Box<Step>,
    },
    /// Records the attached tab to `<name>.gif` until `record_stop` from the same session.
    RecordStart {
        name: String,
    },
    RecordStop,
}

/// `druzhe run`: the task and its overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunArgs {
    pub task: String,
    /// Flow name to replay or save under; default: derived from the task text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// `provider/model`, overriding `[tiers]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_top: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_cheap: Option<String>,
    #[serde(default)]
    pub no_overlay: bool,
    /// Record the run as a GIF under `data_dir/recordings`.
    #[serde(default)]
    pub record: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    #[serde(default)]
    pub id: String,
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The stable code `error` starts with (`stale_ref`, `covered`, `stopped`, ...), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl Response {
    pub fn ok(id: impl Into<String>, data: Value) -> Self {
        Self {
            id: id.into(),
            success: true,
            data: Some(data),
            error: None,
            code: None,
        }
    }

    pub fn err(id: impl Into<String>, error: impl Into<String>) -> Self {
        let error = error.into();
        Self {
            id: id.into(),
            success: false,
            data: None,
            code: bagent_core::Code::of(&error).map(|c| c.as_str().to_string()),
            error: Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::Ref;
    use serde_json::json;

    #[test]
    fn an_error_response_carries_its_code() {
        let v = serde_json::to_value(Response::err("1", crate::activity::STOPPED)).unwrap();
        assert_eq!(v["code"], "stopped");
        let v = serde_json::to_value(Response::err("1", "stale_ref: unknown ref @e9")).unwrap();
        assert_eq!(v["code"], "stale_ref");
        let v = serde_json::to_value(Response::err("1", "no current tab")).unwrap();
        assert!(v.get("code").is_none(), "{v}");
        assert_eq!(
            Response::err("1", crate::activity::PAUSED).code.as_deref(),
            Some("paused")
        );
    }

    #[test]
    fn request_wire_format() {
        let r: Request = serde_json::from_value(json!({
            "id": "1", "action": "act",
            "step": {"action": "click", "target": {"ref": "e3"}}
        }))
        .unwrap();
        assert_eq!(
            r.cmd,
            Command::Act {
                step: Action::Click {
                    target: Ref(3).into()
                },
                allow: vec![],
                generation: None,
            }
        );
        let back = serde_json::to_value(&r).unwrap();
        assert_eq!(back["action"], "act");
        assert_eq!(back["step"]["action"], "click");
    }

    #[test]
    fn defaults_fill_optional_fields() {
        let r: Request = serde_json::from_value(json!({"action": "snapshot"})).unwrap();
        assert_eq!(r.id, "");
        assert_eq!(
            r.cmd,
            Command::Snapshot {
                opts: SnapshotOpts::default()
            }
        );
        let r: Request =
            serde_json::from_value(json!({"action": "flow_run", "name": "x"})).unwrap();
        assert!(matches!(r.cmd, Command::FlowRun { vars, .. } if vars.is_empty()));
    }

    #[test]
    fn response_wire_format() {
        assert_eq!(
            serde_json::to_value(Response::ok("7", json!({"a": 1}))).unwrap(),
            json!({"id": "7", "success": true, "data": {"a": 1}})
        );
        assert_eq!(
            serde_json::to_value(Response::err("7", "boom")).unwrap(),
            json!({"id": "7", "success": false, "error": "boom"})
        );
    }

    #[test]
    fn run_wire_format() {
        let r: Request =
            serde_json::from_value(json!({"action": "run", "task": "do it", "flow": "f"})).unwrap();
        let Command::Run(a) = &r.cmd else { panic!() };
        assert_eq!((a.task.as_str(), a.flow.as_deref()), ("do it", Some("f")));
        assert!(!a.no_overlay);
        assert!(!a.record);
        assert_eq!(serde_json::to_value(&r).unwrap()["action"], "run");
        let rec: Request =
            serde_json::from_value(json!({"action": "run", "task": "t", "record": true})).unwrap();
        assert!(matches!(rec.cmd, Command::Run(a) if a.record));
    }

    #[test]
    fn tab_wire_format() {
        let r: Request =
            serde_json::from_value(json!({"action": "tab_switch", "tab_id": "7"})).unwrap();
        assert_eq!(r.cmd, Command::TabSwitch { tab_id: "7".into() });
        let r: Request =
            serde_json::from_value(json!({"action": "tab_open", "url": "https://a.test/"}))
                .unwrap();
        assert!(matches!(r.cmd, Command::TabOpen { .. }));
        let r: Request =
            serde_json::from_value(json!({"action": "tab_close", "tab_id": "7"})).unwrap();
        assert!(matches!(r.cmd, Command::TabClose { .. }));
    }

    #[test]
    fn ui_start_wire_format() {
        let r: Request =
            serde_json::from_value(json!({"action": "ui_start", "port": 3100})).unwrap();
        assert_eq!(r.cmd, Command::UiStart { port: 3100 });
    }

    #[test]
    fn unknown_action_is_error() {
        assert!(serde_json::from_value::<Request>(json!({"action": "nope"})).is_err());
    }
}
