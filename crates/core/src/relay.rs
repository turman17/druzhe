//! Daemon <-> extension wire protocol: JSON lines on the daemon socket, which the native
//! messaging host (`bagent` started by Chrome) relays to and from the extension's port.
//!
//! No handshake secret: Chrome checks the extension id against the host manifest, and the
//! socket is private to the user. The extension says `Hello`, the daemon answers `Welcome`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayMsg {
    /// Extension -> daemon when its port opens, and again on every `HostStatus { daemon: true }`.
    Hello {
        ext_version: String,
        /// Chrome's "Allow access to file URLs" for the extension, which file uploads need.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_access: Option<bool>,
        /// Loaded unpacked (`installType: development`): Chrome won't update it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unpacked: Option<bool>,
    },
    /// Extension -> daemon, after `Welcome` and when it changes: "Allow access to file URLs".
    FileAccess {
        allowed: bool,
    },
    /// Daemon -> extension: attach `chrome.debugger` to a tab.
    Attach {
        tab_id: i64,
    },
    /// Daemon -> extension: detach `chrome.debugger` from `tab_id` (no id: every tab).
    Detach {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<i64>,
        /// The user released the tab on the dashboard: also drop its grant (close it if the
        /// agent opened it), as the side panel's × does.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        release: bool,
    },
    /// Daemon -> extension: open `url` in a new tab in the Druzhe tab group (agent-owned) and
    /// attach to it; answered by `Opened` or `Error`.
    OpenTab {
        url: String,
        #[serde(default)]
        active: bool,
    },
    /// Extension -> daemon: the tab `OpenTab` created, attached and owned by the agent.
    Opened {
        tab_id: i64,
    },
    /// Daemon -> extension: close an agent-owned tab; a user tab is refused with `Error`.
    CloseTab {
        tab_id: i64,
    },
    /// Daemon -> extension: bring a tab to the front (screencasts only paint visible tabs).
    ActivateTab {
        tab_id: i64,
    },
    /// Daemon -> extension: reload the extension, so an unpacked one runs a rebuilt `dist`.
    /// No reply: the link drops and the extension links again once it has restarted.
    Reload,
    /// Extension -> daemon: the user switched "Any tab" in the side panel (the agent may use
    /// any tab, not only its own and the ones attached from it). The daemon saves it and
    /// answers with `Settings`.
    Policy {
        any_tab: bool,
    },
    /// Extension -> daemon: a tab is now attached, from a daemon `Attach` or the popup.
    Attached {
        tab_id: i64,
    },
    /// Extension -> daemon: the debugger detached (user closed the infobar, tab closed, or a
    /// failed `Attach`). `reason` is Chrome's detach reason or `attach_failed: ...`.
    Detached {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<i64>,
        reason: String,
    },
    /// Daemon -> extension, right after `Hello`: what is serving it (`daemon`, `ui`, `mcp`)
    /// and, for the dashboard, its URL for the popup's "Open dashboard" link.
    Welcome {
        mode: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dashboard_url: Option<String>,
    },
    /// Native host -> extension: whether a daemon is reachable on the local socket. The host
    /// keeps the Chrome port open and polls while none is (`daemon: false`).
    HostStatus {
        daemon: bool,
    },
    /// Extension -> daemon: a request (`ListTabs`, `Attach`) failed; answers it instead of
    /// leaving the daemon to time out.
    Error {
        message: String,
    },
    /// Daemon -> extension: an action waits for the user's approval. The popup shows it; the
    /// first answer from any channel (popup, dashboard, dialog, host) wins.
    ConfirmAsk {
        id: u64,
        /// Human-readable action, e.g. `click "Publish now"`.
        summary: String,
        origin: String,
        reason: String,
        /// `{{profile.x}}` keys the action would fill.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<String>,
        /// Unix ms after which the request counts as denied.
        expires_at: u64,
        /// What the held click would send (see `ConfirmRequest::sending`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sending: Option<crate::Sending>,
    },
    /// Daemon -> extension: request `id` was answered elsewhere, timed out or was withdrawn.
    ConfirmCancel {
        id: u64,
    },
    /// Extension -> daemon: the user's answer to `ConfirmAsk { id }`.
    ConfirmAnswer {
        id: u64,
        approve: bool,
        /// The user also chose to remember this for the element on this site.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remember: Option<Remember>,
    },
    /// Daemon -> extension: the user has to act in a tab (a CAPTCHA or another human check);
    /// the popup and a notification say so. Druzhe waits and continues by itself.
    Attention {
        id: u64,
        /// What needs the user, e.g. `captcha`.
        kind: String,
        tab_id: Option<i64>,
        /// The site, e.g. `www.example.com` (no path).
        site: String,
        message: String,
    },
    /// Daemon -> extension: attention `id` is over (solved, timed out or withdrawn).
    AttentionClear {
        id: u64,
    },
    /// Extension -> daemon: the user pressed the fix button of attention `id` ("Done,
    /// continue" or "Allow this site"). What it does is the daemon's to decide by the kind.
    AttentionFix {
        id: u64,
    },
    /// Extension -> daemon: the user pressed "Not now" on attention `id`: the action waiting
    /// on it fails as declined.
    AttentionDecline {
        id: u64,
    },
    /// Daemon -> extension: one step of the current task ran (for the side panel).
    RunStep {
        /// The task, e.g. `act:mcp-3` or `flow:apply`.
        task_id: String,
        /// Readable step, e.g. `click "Publish"`.
        summary: String,
        /// `ok`, `denied`, `failed` or `held` (waiting for approval).
        status: String,
        tab_id: Option<i64>,
        ts_ms: u64,
    },
    /// Daemon -> extension: the task is over (the host stopped calling, or the flow ended).
    RunRecap {
        task_id: String,
        /// One line on what was done.
        title: String,
        steps: u32,
        wall_ms: u64,
        /// Host tokens and cost when known (standalone runs, flows: 0 model calls).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
        /// Saved flow name, if the steps were saved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flow: Option<String>,
        /// Local path of a GIF of the run, if recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gif: Option<String>,
    },
    /// Daemon -> extension: label the Druzhe tab group `Druzhe · <label>` (one named tab of
    /// Druzhe's own), or plain `Druzhe` with none.
    GroupLabel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// Extension -> daemon: the user takes over a tab (`on: true`) or hands it back. While
    /// taken over, acts on that tab return "paused: the user is driving".
    Takeover {
        tab_id: i64,
        on: bool,
    },
    /// Extension -> daemon: the side panel's Stop, for the task it shows (`run_step`'s
    /// `task_id`), or every task when none is given (an older extension).
    Stop {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_id: Option<String>,
    },
    /// Extension -> daemon: ask for `Status`, for the extension's welcome page.
    StatusAsk,
    /// Daemon -> extension: the Druzhe version and the coding agents it found.
    Status {
        version: String,
        agents: Vec<AgentStatus>,
    },
    /// Daemon -> extension, on every link and every change (from the dashboard or the
    /// extension's own "Any tab"): what the extension shows and enforces. Read only: the
    /// dashboard is the one place settings are edited.
    Settings {
        /// `ask` or `off` ("Don't ask me"): the toolbar badge and banner.
        approvals_mode: String,
        /// The agent may use any tab (`[chrome] any_tab`).
        any_tab: bool,
    },
    /// Extension -> daemon: open the dashboard's Settings (the gear). Answered by `Dashboard`,
    /// serving a dashboard first if none runs.
    DashboardOpen,
    /// Daemon -> extension, on every link and change: the running and latest Druzhe versions,
    /// and how an update the user started is going.
    Update {
        current: String,
        /// The latest release, when one newer than `current` is known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        latest: Option<String>,
        /// Its release page ("What's new").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// While installing, or what happened: e.g. `Updating…`, `Updated; restarting`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        progress: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Extension -> daemon: the user pressed Update.
    UpdateRun,
    /// Daemon -> extension: the dashboard URL (with its token), or why there is none.
    Dashboard {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Daemon -> extension keepalive; MV3 service workers sleep after ~30 s idle.
    Ping,
    Pong,
    /// Daemon -> extension: ask for the tab list.
    ListTabs,
    /// Extension -> daemon: reply to `ListTabs`.
    Tabs {
        tabs: Vec<TabInfo>,
    },
    /// Daemon -> extension: a CDP command to forward to `tab_id` (no id: the tab attached
    /// last, as before multi-tab).
    Cdp {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        id: u64,
        method: String,
        #[serde(default)]
        params: Value,
    },
    /// Extension -> daemon: reply to `Cdp` with the same `id`.
    CdpResult {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<CdpError>,
    },
    /// Extension -> daemon: a CDP event from `tab_id`.
    CdpEvent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        method: String,
        #[serde(default)]
        params: Value,
    },
}

/// A user's standing choice for one element on one site: skip the question, or always ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Remember {
    Allow,
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabInfo {
    pub id: i64,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub active: bool,
    /// `agent` (opened by `OpenTab`), `user` (attached from the popup), or none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// The extension lets the agent attach to it (own, user-attached, or any tab allowed).
    #[serde(default)]
    pub allowed: bool,
    /// It is in the Druzhe tab group.
    #[serde(default)]
    pub group: bool,
}

/// One coding agent as `Status` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStatus {
    /// Display name, e.g. `Claude Code`.
    pub name: String,
    /// The agent is installed.
    pub present: bool,
    /// The `druzhe` MCP server is registered; none for an agent that gets only the skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<bool>,
    /// The Druzhe skill is installed; none for an agent that gets no skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpError {
    pub code: i64,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The extension's fixture (its parser tests run on it) is the shared contract: every
    /// line must parse here too.
    #[test]
    fn every_extension_fixture_message_parses() {
        let all: Vec<Value> =
            serde_json::from_str(include_str!("../../../extension/test/fixtures/relay.json"))
                .unwrap();
        for m in all {
            serde_json::from_value::<RelayMsg>(m.clone()).unwrap_or_else(|e| panic!("{m}: {e}"));
        }
    }

    fn rt(msg: RelayMsg, wire: Value) {
        assert_eq!(serde_json::to_value(&msg).unwrap(), wire);
        assert_eq!(serde_json::from_value::<RelayMsg>(wire).unwrap(), msg);
    }

    #[test]
    fn the_extension_has_no_way_to_change_settings_or_profile_values() {
        for t in [
            "settings_get",
            "settings_put",
            "profile_show",
            "profile_value",
            "profile_put",
            "profile_delete",
        ] {
            let m = json!({"type": t, "key": "email", "value": "x", "settings": {}});
            assert!(serde_json::from_value::<RelayMsg>(m).is_err(), "{t} parses");
        }
    }

    #[test]
    fn messages_round_trip() {
        rt(
            RelayMsg::Hello {
                ext_version: "0.1.0".into(),
                file_access: None,
                unpacked: None,
            },
            json!({"type": "hello", "ext_version": "0.1.0"}),
        );
        rt(
            RelayMsg::Hello {
                ext_version: "0.4.0".into(),
                file_access: Some(false),
                unpacked: None,
            },
            json!({"type": "hello", "ext_version": "0.4.0", "file_access": false}),
        );
        rt(
            RelayMsg::FileAccess { allowed: true },
            json!({"type": "file_access", "allowed": true}),
        );
        rt(
            RelayMsg::AttentionFix { id: 9 },
            json!({"type": "attention_fix", "id": 9}),
        );
        rt(
            RelayMsg::AttentionDecline { id: 9 },
            json!({"type": "attention_decline", "id": 9}),
        );
        rt(
            RelayMsg::Attach { tab_id: 7 },
            json!({"type": "attach", "tab_id": 7}),
        );
        rt(
            RelayMsg::Detach {
                tab_id: None,
                release: false,
            },
            json!({"type": "detach"}),
        );
        rt(
            RelayMsg::Detach {
                tab_id: Some(7),
                release: false,
            },
            json!({"type": "detach", "tab_id": 7}),
        );
        rt(
            RelayMsg::Detach {
                tab_id: Some(7),
                release: true,
            },
            json!({"type": "detach", "tab_id": 7, "release": true}),
        );
        rt(
            RelayMsg::OpenTab {
                url: "https://x.test/".into(),
                active: true,
            },
            json!({"type": "open_tab", "url": "https://x.test/", "active": true}),
        );
        rt(
            RelayMsg::Opened { tab_id: 8 },
            json!({"type": "opened", "tab_id": 8}),
        );
        rt(
            RelayMsg::CloseTab { tab_id: 8 },
            json!({"type": "close_tab", "tab_id": 8}),
        );
        rt(
            RelayMsg::ActivateTab { tab_id: 8 },
            json!({"type": "activate_tab", "tab_id": 8}),
        );
        rt(RelayMsg::StatusAsk, json!({"type": "status_ask"}));
        rt(RelayMsg::Reload, json!({"type": "reload"}));
        rt(
            RelayMsg::Settings {
                approvals_mode: "off".into(),
                any_tab: true,
            },
            json!({"type": "settings", "approvals_mode": "off", "any_tab": true}),
        );
        rt(RelayMsg::DashboardOpen, json!({"type": "dashboard_open"}));
        rt(
            RelayMsg::Update {
                current: "0.1.0".into(),
                latest: Some("0.1.2".into()),
                url: Some("https://github.com/turman17/druzhe/releases/tag/v0.1.2".into()),
                progress: None,
                error: None,
            },
            json!({"type": "update", "current": "0.1.0", "latest": "0.1.2",
                   "url": "https://github.com/turman17/druzhe/releases/tag/v0.1.2"}),
        );
        rt(RelayMsg::UpdateRun, json!({"type": "update_run"}));
        rt(
            RelayMsg::Hello {
                ext_version: "0.1.0".into(),
                file_access: None,
                unpacked: Some(true),
            },
            json!({"type": "hello", "ext_version": "0.1.0", "unpacked": true}),
        );
        rt(
            RelayMsg::Dashboard {
                url: Some("http://127.0.0.1:3100/#token=t".into()),
                error: None,
            },
            json!({"type": "dashboard", "url": "http://127.0.0.1:3100/#token=t"}),
        );
        rt(
            RelayMsg::Dashboard {
                url: None,
                error: Some("bind: denied".into()),
            },
            json!({"type": "dashboard", "error": "bind: denied"}),
        );
        rt(
            RelayMsg::Status {
                version: "0.3.0".into(),
                agents: vec![
                    AgentStatus {
                        name: "Claude Code".into(),
                        present: true,
                        mcp: Some(true),
                        skill: Some(false),
                    },
                    AgentStatus {
                        name: "Cursor".into(),
                        present: false,
                        mcp: None,
                        skill: Some(false),
                    },
                ],
            },
            json!({"type": "status", "version": "0.3.0", "agents": [
                {"name": "Claude Code", "present": true, "mcp": true, "skill": false},
                {"name": "Cursor", "present": false, "skill": false},
            ]}),
        );
        rt(
            RelayMsg::Policy { any_tab: false },
            json!({"type": "policy", "any_tab": false}),
        );
        rt(
            RelayMsg::Attached { tab_id: 7 },
            json!({"type": "attached", "tab_id": 7}),
        );
        rt(
            RelayMsg::Detached {
                tab_id: Some(7),
                reason: "canceled_by_user".into(),
            },
            json!({"type": "detached", "tab_id": 7, "reason": "canceled_by_user"}),
        );
        rt(
            RelayMsg::Welcome {
                mode: "ui".into(),
                dashboard_url: Some("http://127.0.0.1:3100/#token=t".into()),
            },
            json!({"type": "welcome", "mode": "ui",
                   "dashboard_url": "http://127.0.0.1:3100/#token=t"}),
        );
        rt(
            RelayMsg::Welcome {
                mode: "daemon".into(),
                dashboard_url: None,
            },
            json!({"type": "welcome", "mode": "daemon"}),
        );
        rt(
            RelayMsg::HostStatus { daemon: false },
            json!({"type": "host_status", "daemon": false}),
        );
        rt(
            RelayMsg::Error {
                message: "tabs: boom".into(),
            },
            json!({"type": "error", "message": "tabs: boom"}),
        );
        rt(
            RelayMsg::ConfirmAsk {
                id: 3,
                summary: "click \"Publish now\"".into(),
                origin: "https://x.test".into(),
                reason: "publishes".into(),
                keys: vec!["{{profile.email}}".into()],
                expires_at: 1_796_000_000_000,
                sending: None,
            },
            json!({"type": "confirm_ask", "id": 3, "summary": "click \"Publish now\"",
                   "origin": "https://x.test", "reason": "publishes",
                   "keys": ["{{profile.email}}"], "expires_at": 1_796_000_000_000u64}),
        );
        rt(
            RelayMsg::ConfirmCancel { id: 3 },
            json!({"type": "confirm_cancel", "id": 3}),
        );
        rt(
            RelayMsg::ConfirmAnswer {
                id: 3,
                approve: true,
                remember: None,
            },
            json!({"type": "confirm_answer", "id": 3, "approve": true}),
        );
        rt(
            RelayMsg::ConfirmAnswer {
                id: 4,
                approve: true,
                remember: Some(Remember::Allow),
            },
            json!({"type": "confirm_answer", "id": 4, "approve": true, "remember": "allow"}),
        );
        rt(
            RelayMsg::Attention {
                id: 9,
                kind: "captcha".into(),
                tab_id: Some(7),
                site: "x.test".into(),
                message: "Solve the check on x.test".into(),
            },
            json!({"type": "attention", "id": 9, "kind": "captcha", "tab_id": 7,
                   "site": "x.test", "message": "Solve the check on x.test"}),
        );
        rt(
            RelayMsg::AttentionClear { id: 9 },
            json!({"type": "attention_clear", "id": 9}),
        );
        rt(RelayMsg::Ping, json!({"type": "ping"}));
        rt(RelayMsg::Pong, json!({"type": "pong"}));
        rt(RelayMsg::ListTabs, json!({"type": "list_tabs"}));
        rt(
            RelayMsg::Tabs {
                tabs: vec![TabInfo {
                    id: 7,
                    url: "https://x.test/".into(),
                    title: "X".into(),
                    active: true,
                    owner: Some("agent".into()),
                    allowed: true,
                    group: true,
                }],
            },
            json!({"type": "tabs", "tabs": [
                {"id": 7, "url": "https://x.test/", "title": "X", "active": true,
                 "owner": "agent", "allowed": true, "group": true}
            ]}),
        );
        rt(
            RelayMsg::Cdp {
                tab_id: None,
                session_id: None,
                id: 1,
                method: "Runtime.evaluate".into(),
                params: json!({"expression": "1+1"}),
            },
            json!({"type": "cdp", "id": 1, "method": "Runtime.evaluate",
                   "params": {"expression": "1+1"}}),
        );
        rt(
            RelayMsg::CdpResult {
                id: 1,
                result: Some(json!({"result": {"value": 2}})),
                error: None,
            },
            json!({"type": "cdp_result", "id": 1, "result": {"result": {"value": 2}}}),
        );
        rt(
            RelayMsg::CdpResult {
                id: 2,
                result: None,
                error: Some(CdpError {
                    code: -32000,
                    message: "nope".into(),
                }),
            },
            json!({"type": "cdp_result", "id": 2,
                   "error": {"code": -32000, "message": "nope"}}),
        );
        rt(
            RelayMsg::CdpEvent {
                tab_id: Some(7),
                session_id: Some("S".into()),
                method: "Page.loadEventFired".into(),
                params: json!({"timestamp": 1.5}),
            },
            json!({"type": "cdp_event", "tab_id": 7, "session_id": "S",
                   "method": "Page.loadEventFired", "params": {"timestamp": 1.5}}),
        );
    }

    #[test]
    fn cdp_params_default_to_null() {
        let m: RelayMsg =
            serde_json::from_value(json!({"type": "cdp", "id": 3, "method": "Page.enable"}))
                .unwrap();
        assert!(matches!(
            m,
            RelayMsg::Cdp {
                params: Value::Null,
                ..
            }
        ));
    }

    #[test]
    fn old_pairing_messages_are_gone() {
        for t in ["challenge", "auth", "pair", "paired"] {
            assert!(
                serde_json::from_value::<RelayMsg>(json!({"type": t})).is_err(),
                "{t}"
            );
        }
    }

    #[test]
    fn unknown_type_is_error() {
        assert!(serde_json::from_value::<RelayMsg>(json!({"type": "bogus"})).is_err());
    }
}
