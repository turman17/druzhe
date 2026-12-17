//! Config TOML (`~/.config/browser-agent/config.toml`) and the on-disk layout. Secrets are
//! written as `env:VAR` (as in fetchira) and resolved only when used.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};

/// Where the daemon keeps its files. Built from the environment; tests build it directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

impl Paths {
    /// `BAGENT_{CONFIG,DATA,RUNTIME}_DIR` override the XDG defaults:
    /// `~/.config/browser-agent`, `~/.local/share/browser-agent`, and `$XDG_RUNTIME_DIR`
    /// (else `~/.browser-agent`) for the socket and pid file.
    pub fn from_env() -> Result<Self> {
        let home = env_dir("HOME").ok_or_else(|| anyhow!("HOME is not set"))?;
        let config_dir = env_dir("BAGENT_CONFIG_DIR").unwrap_or_else(|| {
            env_dir("XDG_CONFIG_HOME")
                .unwrap_or_else(|| home.join(".config"))
                .join("browser-agent")
        });
        let data_dir = env_dir("BAGENT_DATA_DIR").unwrap_or_else(|| {
            env_dir("XDG_DATA_HOME")
                .unwrap_or_else(|| home.join(".local/share"))
                .join("browser-agent")
        });
        let runtime_dir = env_dir("BAGENT_RUNTIME_DIR")
            .or_else(|| env_dir("XDG_RUNTIME_DIR"))
            .unwrap_or_else(|| home.join(".browser-agent"));
        Ok(Self {
            config_dir,
            data_dir,
            runtime_dir,
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn flows_db(&self) -> PathBuf {
        self.data_dir.join("flows.db")
    }

    pub fn audit_log(&self) -> PathBuf {
        self.data_dir.join("audit.jsonl")
    }

    /// One line per `druzhe run`, with its full model usage (the flow `runs` table keeps
    /// only replays, and only healed steps' costs).
    pub fn agent_runs(&self) -> PathBuf {
        self.data_dir.join("agent-runs.jsonl")
    }

    /// One line per MCP tool call: agent, session, time and output size (no arguments).
    pub fn calls_log(&self) -> PathBuf {
        self.data_dir.join("calls.jsonl")
    }

    /// How long each confirmation took the user to answer.
    pub fn answers_log(&self) -> PathBuf {
        self.data_dir.join("answers.jsonl")
    }

    /// Token usage parsed from the agents' session logs, by file and modified time.
    pub fn usage_cache(&self) -> PathBuf {
        self.data_dir.join("usage-cache.json")
    }

    /// The last check for a new Druzhe release (`updates`).
    pub fn updates(&self) -> PathBuf {
        self.data_dir.join("updates.json")
    }

    pub fn log_file(&self) -> PathBuf {
        self.data_dir.join("daemon.log")
    }

    /// The vault: profile values the agent fills by `{{profile.key}}`.
    pub fn profile(&self) -> PathBuf {
        self.config_dir.join("profile.toml")
    }

    /// Approvals of profile keys on sites they are not bound to.
    pub fn vault_grants(&self) -> PathBuf {
        self.data_dir.join("vault-grants.json")
    }

    /// What buttons were seen to do, and the user's choices for them (learned approvals).
    pub fn learned(&self) -> PathBuf {
        self.data_dir.join("effects.json")
    }

    /// The dashboard's saved flow variable defaults.
    pub fn flow_vars(&self) -> PathBuf {
        self.data_dir.join("flow-vars.json")
    }

    /// The ref generation of this CLI's last snapshot.
    pub fn snapshot_generation(&self) -> PathBuf {
        self.runtime_dir.join("cli-snapshot.generation")
    }

    /// Text of the CLI's last whole-page interactive snapshot, which an action's change
    /// summary compares against.
    pub fn snapshot_text(&self) -> PathBuf {
        self.runtime_dir.join("cli-snapshot.txt")
    }

    /// Druzhe's own folders, which uploads never read from.
    pub fn own_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.config_dir.clone(),
            self.data_dir.clone(),
            self.runtime_dir.clone(),
        ]
    }

    pub fn socket(&self) -> PathBuf {
        self.runtime_dir.join("bagent.sock")
    }

    pub fn pid_file(&self) -> PathBuf {
        self.runtime_dir.join("bagent.pid")
    }

    /// The running dashboard's port, so every process's guard keeps the agent off it.
    pub fn ui_port_file(&self) -> PathBuf {
        self.runtime_dir.join("ui.port")
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChromeMode {
    /// Direct auto-connect when Chrome exposes `DevToolsActivePort`, else the extension.
    #[default]
    Auto,
    Direct,
    Extension,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChromeConfig {
    pub mode: ChromeMode,
    /// Profile dir holding `DevToolsActivePort`; default: the usual Chrome dirs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_data_dir: Option<PathBuf>,
    /// Activity overlay (cursor, highlight, caption) in the tab while an MCP host acts.
    pub overlay: bool,
    /// The agent may use any tab, not only those it opened or was attached to, in direct mode
    /// and through the extension (whose "Any tab" switch edits this).
    pub any_tab: bool,
    /// Druzhe works out of the user's way: its tabs open in the background and never come to
    /// the front, not when it opens, switches or clicks in them. A check only the user can pass
    /// (a captcha) still brings its tab forward.
    pub background: bool,
    /// The tabs an agent's task opened close when the task ends (no request for
    /// `[daemon] task_idle_secs`, or the agent disconnects). Never the user's tabs.
    pub close_tabs_when_done: bool,
}

impl Default for ChromeConfig {
    fn default() -> Self {
        Self {
            mode: ChromeMode::default(),
            user_data_dir: None,
            overlay: true,
            any_tab: false,
            background: true,
            close_tabs_when_done: true,
        }
    }
}

/// A section that is still accepted but no longer means anything; dropped on save.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Obsolete;

impl<'de> Deserialize<'de> for Obsolete {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        serde::de::IgnoredAny::deserialize(d).map(|_| Obsolete)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GuardConfig {
    /// Default origin allowlist; empty allows every http(s) origin.
    pub allowlist: Vec<String>,
    /// How long a confirmation waits before it counts as a deny.
    pub confirm_timeout_secs: u64,
    /// Directories `upload` may read files from; empty refuses every upload.
    pub upload_dirs: Vec<PathBuf>,
}

impl GuardConfig {
    /// `upload_dirs` with a leading `~/` expanded to `$HOME` (the page canonicalizes them,
    /// which `~` would fail).
    pub fn upload_dirs(&self) -> Vec<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        self.upload_dirs
            .iter()
            .map(|d| match (d.strip_prefix("~"), &home) {
                (Ok(rest), Some(h)) => h.join(rest),
                _ => d.clone(),
            })
            .collect()
    }
}

/// `$HOME`, if set.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// The canonical folder `raw` (absolute, or `~/` under `home`) if uploads may be allowed from
/// it: an existing directory that is not the root, `home` or a folder holding `home` (that
/// would expose every file the user has), not a hidden folder under `home` (`~/.ssh`,
/// `~/.aws`) or inside one, and not inside or holding `own` (Druzhe's config, data and
/// runtime dirs).
pub fn upload_dir(raw: &Path, home: Option<&Path>, own: &[PathBuf]) -> Result<PathBuf> {
    let full = match (raw.strip_prefix("~"), home) {
        (Ok(rest), Some(h)) => h.join(rest),
        _ => raw.to_path_buf(),
    };
    if !full.is_absolute() {
        return Err(anyhow!(
            "{} must be an absolute path or start with ~/",
            raw.display()
        ));
    }
    let dir = full
        .canonicalize()
        .ok()
        .filter(|d| d.is_dir())
        .ok_or_else(|| anyhow!("{} is not an existing folder", raw.display()))?;
    let home = home.and_then(|h| h.canonicalize().ok());
    if dir.parent().is_none() || home.as_ref().is_some_and(|h| h.starts_with(&dir)) {
        return Err(anyhow!(
            "{} is too broad: pick a folder inside your home folder",
            raw.display()
        ));
    }
    let hidden = home
        .as_ref()
        .and_then(|h| dir.strip_prefix(h).ok())
        .and_then(|rest| rest.components().next())
        .is_some_and(|c| c.as_os_str().to_string_lossy().starts_with('.'));
    let ours = own
        .iter()
        .map(|o| o.canonicalize().unwrap_or_else(|_| o.clone()))
        .any(|o| dir.starts_with(&o) || o.starts_with(&dir));
    if hidden || ours {
        return Err(anyhow!(
            "{} holds settings or keys, not files to upload: pick another folder",
            raw.display()
        ));
    }
    Ok(dir)
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            allowlist: Vec::new(),
            confirm_timeout_secs: 300,
            upload_dirs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DaemonConfig {
    /// The daemon exits after this long without a request.
    pub idle_timeout_secs: u64,
    /// A task ends when its session disconnects or sends no request for this long: then it
    /// is saved as a flow and its tabs close. Long, since an agent may think or wait on the
    /// user in chat mid-task.
    pub task_idle_secs: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            idle_timeout_secs: 3600,
            task_idle_secs: 600,
        }
    }
}

impl DaemonConfig {
    pub fn task_idle(&self) -> Duration {
        Duration::from_secs(self.task_idle_secs)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsageConfig {
    /// Read token usage from the agents' own session logs (model, usage and tool names
    /// only); off, the dashboard estimates it from what Druzhe sent.
    pub read_agent_logs: bool,
}

impl Default for UsageConfig {
    fn default() -> Self {
        Self {
            read_agent_logs: true,
        }
    }
}

/// `[updates]`: new Druzhe releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdatesConfig {
    /// Ask GitHub for the latest release at most once a day; off, no request at all.
    pub check: bool,
    /// Install a new release by itself while idle, then say so.
    pub auto_install: bool,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            check: true,
            auto_install: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApprovalsConfig {
    /// Also show approvals in a native dialog (macOS/Linux) while the extension or the
    /// dashboard can answer them. Off, the dialog only appears when nothing else can.
    pub native_dialog: bool,
    /// `ask` before anything that sends data, or `off` (the user's "Don't ask me").
    pub mode: ApprovalMode,
    /// Sites (allowlist patterns) where Druzhe sends without asking; still audited.
    pub trusted_sites: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    #[default]
    Ask,
    Off,
}

/// What an agent may do through Druzhe.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Every tool.
    #[default]
    Act,
    /// Look, read and navigate; nothing that changes a page.
    Read,
    /// No tool at all.
    Off,
}

/// `[agents.<id>]`, by the ids in [`AGENTS`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    pub access: Access,
}

/// The agents Settings lists, by config id: the MCP hosts by their
/// `clientInfo.name`, then every other MCP client, then `druzhe run`.
pub const AGENTS: [(&str, &str); 7] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("gemini", "Gemini CLI"),
    ("agy", "Antigravity"),
    ("cursor", "Cursor"),
    (OTHER_AGENTS, "Other agents"),
    (STANDALONE, "Standalone runs (druzhe run)"),
];

/// The label of agent `id` in [`AGENTS`].
pub fn agent_label(id: &str) -> &str {
    AGENTS.iter().find(|a| a.0 == id).map_or(id, |a| a.1)
}

/// The row an MCP client none of [`AGENTS`] names follows.
pub const OTHER_AGENTS: &str = "other";
/// The row of `druzhe run` (standalone agent runs).
pub const STANDALONE: &str = "run";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    /// `anthropic`, `openai` (any OpenAI-compatible API), `openrouter`, `gemini`, or
    /// `script` (replays canned tool calls from `script`, for tests and demos).
    pub kind: String,
    /// `env:VAR` or a literal key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// JSON script for `kind = "script"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<PathBuf>,
}

/// Model per tier as `provider/model`, e.g. `anthropic/claude-sonnet-5-5`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tiers {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cheap: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub chrome: ChromeConfig,
    /// `[relay]` (port, extension id) from before native messaging.
    #[serde(skip_serializing)]
    pub relay: Obsolete,
    pub guard: GuardConfig,
    pub daemon: DaemonConfig,
    pub providers: BTreeMap<String, ProviderConfig>,
    pub tiers: Tiers,
    pub usage: UsageConfig,
    pub approvals: ApprovalsConfig,
    pub updates: UpdatesConfig,
    /// Per-agent access, by the ids in [`AGENTS`]; absent is `act`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, AgentConfig>,
}

impl Config {
    /// Reads `path`; a missing file means defaults.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(s) => Self::parse(&s).with_context(|| format!("config {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(toml::from_str(s)?)
    }

    /// What agent `id` (see [`AGENTS`]) may do.
    pub fn access(&self, id: &str) -> Access {
        self.agents.get(id).map(|a| a.access).unwrap_or_default()
    }

    /// TOML for `druzhe config show`, with literal API keys replaced by `***`.
    pub fn redacted_toml(&self) -> Result<String> {
        let mut c = self.clone();
        for p in c.providers.values_mut() {
            if let Some(k) = &mut p.api_key
                && !k.starts_with("env:")
            {
                *k = "***".into();
            }
        }
        Ok(toml::to_string_pretty(&c)?)
    }
}

/// Resolves `env:VAR` to the variable's value; anything else is the literal secret.
pub fn resolve_secret(value: &str) -> Result<String> {
    match value.strip_prefix("env:") {
        Some(var) => std::env::var(var).map_err(|_| anyhow!("env var {var} is not set")),
        None => Ok(value.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
        [chrome]
        mode = "extension"

        [relay]
        port = 50000

        [guard]
        allowlist = ["example.com"]
        upload_dirs = ["/home/me/cv"]

        [providers.anthropic]
        kind = "anthropic"
        api_key = "env:ANTHROPIC_API_KEY"

        [providers.local]
        kind = "openai"
        api_key = "sk-literal"
        base_url = "http://localhost:11434/v1"

        [tiers]
        top = "anthropic/claude-opus-5-5"
    "#;

    #[test]
    fn empty_config_is_defaults() {
        let c = Config::parse("").unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(c.daemon.idle_timeout_secs, 3600);
        assert_eq!(c.daemon.task_idle(), Duration::from_secs(600));
        assert_eq!(c.chrome.mode, ChromeMode::Auto);
        assert!(c.chrome.overlay, "overlay is on by default");
        assert!(!c.chrome.any_tab, "only the agent's own tabs by default");
        assert!(
            Config::parse("[chrome]\nany_tab = true")
                .unwrap()
                .chrome
                .any_tab
        );
        assert!(c.chrome.background, "out of the user's way by default");
        assert!(
            c.chrome.close_tabs_when_done,
            "a task's tabs close by default"
        );
        assert!(
            !Config::parse("[chrome]\nclose_tabs_when_done = false")
                .unwrap()
                .chrome
                .close_tabs_when_done
        );
        assert!(
            !Config::parse("[chrome]\nbackground = false")
                .unwrap()
                .chrome
                .background
        );
    }

    #[test]
    fn overlay_can_be_turned_off() {
        assert!(
            !Config::parse("[chrome]\noverlay = false")
                .unwrap()
                .chrome
                .overlay
        );
    }

    #[test]
    fn parses_sections() {
        let c = Config::parse(SAMPLE).unwrap();
        assert_eq!(c.chrome.mode, ChromeMode::Extension);
        assert_eq!(c.guard.allowlist, ["example.com"]);
        assert_eq!(c.guard.upload_dirs, [PathBuf::from("/home/me/cv")]);
        assert_eq!(c.providers["local"].kind, "openai");
        assert_eq!(c.tiers.top.as_deref(), Some("anthropic/claude-opus-5-5"));
    }

    #[test]
    fn upload_dirs_expand_home() {
        let c =
            Config::parse("[guard]\nupload_dirs = [\"~/cv\", \"/srv/x\", \"~other/y\"]").unwrap();
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert_eq!(
            c.guard.upload_dirs(),
            [
                home.join("cv"),
                PathBuf::from("/srv/x"),
                PathBuf::from("~other/y")
            ]
        );
    }

    #[test]
    fn an_upload_dir_is_an_existing_folder_below_home() {
        let home = std::env::temp_dir().join(format!("bagent-updir-{}", std::process::id()));
        let cv = home.join("cv");
        std::fs::create_dir_all(&cv).unwrap();
        std::fs::write(home.join("f.txt"), "x").unwrap();
        let h = Some(home.as_path());
        let cv_real = cv.canonicalize().unwrap();
        assert_eq!(upload_dir(Path::new("~/cv"), h, &[]).unwrap(), cv_real);
        assert_eq!(upload_dir(&cv, h, &[]).unwrap(), cv_real);
        for bad in ["cv", "~/nope", "~/f.txt", "~", "/", "~/.."] {
            assert!(upload_dir(Path::new(bad), h, &[]).is_err(), "{bad}");
        }
        assert!(upload_dir(&home, h, &[]).is_err());
        // Hidden folders under home (and inside them), and Druzhe's own dirs (and inside).
        for hidden in [".ssh", ".aws/creds", ".config/druzhe"] {
            std::fs::create_dir_all(home.join(hidden)).unwrap();
            let e = upload_dir(&home.join(hidden), h, &[]).unwrap_err();
            assert!(e.to_string().contains("settings or keys"), "{hidden}: {e}");
        }
        let data = home.join("data");
        std::fs::create_dir_all(data.join("flows")).unwrap();
        let own = [data.clone()];
        for d in [data.clone(), data.join("flows")] {
            assert!(upload_dir(&d, h, &own).is_err(), "{}", d.display());
        }
        assert!(upload_dir(&cv, h, &own).is_ok());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn approvals_ask_and_every_agent_acts_by_default() {
        let c = Config::default();
        assert_eq!(c.approvals.mode, ApprovalMode::Ask);
        assert!(c.approvals.trusted_sites.is_empty());
        assert_eq!(c.access("claude"), Access::Act);
        let c = Config::parse(
            "[approvals]\nmode = \"off\"\ntrusted_sites = [\"shop.test\"]\n\
             [agents.codex]\naccess = \"read\"\n[agents.other]\naccess = \"off\"\n",
        )
        .unwrap();
        assert_eq!(c.approvals.mode, ApprovalMode::Off);
        assert_eq!(c.approvals.trusted_sites, ["shop.test"]);
        assert_eq!(c.access("codex"), Access::Read);
        assert_eq!(c.access("other"), Access::Off);
        assert_eq!(c.access("claude"), Access::Act);
        let back = Config::parse(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        assert!(Config::parse("[agents.codex]\naccess = \"maybe\"").is_err());
    }

    #[test]
    fn unknown_keys_are_errors() {
        assert!(Config::parse("[chrome]\nmdoe = \"direct\"").is_err());
    }

    #[test]
    fn missing_file_is_defaults() {
        let c = Config::load(Path::new("/nonexistent/bagent/config.toml")).unwrap();
        assert_eq!(c, Config::default());
    }

    #[test]
    fn show_redacts_literal_keys_only() {
        let out = Config::parse(SAMPLE).unwrap().redacted_toml().unwrap();
        assert!(!out.contains("sk-literal"), "{out}");
        assert!(out.contains("***"));
        assert!(out.contains("env:ANTHROPIC_API_KEY"));
        assert!(!out.contains("[relay]"), "{out}");
        assert_eq!(
            Config::parse(&out).unwrap().guard.allowlist,
            ["example.com"]
        );
    }

    #[test]
    fn resolves_env_secrets() {
        assert_eq!(resolve_secret("literal").unwrap(), "literal");
        assert_eq!(
            resolve_secret("env:HOME").unwrap(),
            std::env::var("HOME").unwrap()
        );
        assert!(resolve_secret("env:BAGENT_TEST_SURELY_UNSET_VAR").is_err());
    }

    #[test]
    fn paths_layout() {
        let p = Paths {
            config_dir: "/c".into(),
            data_dir: "/d".into(),
            runtime_dir: "/r".into(),
        };
        assert_eq!(p.config_file(), Path::new("/c/config.toml"));
        assert_eq!(p.flows_db(), Path::new("/d/flows.db"));
        assert_eq!(p.audit_log(), Path::new("/d/audit.jsonl"));
        assert_eq!(p.socket(), Path::new("/r/bagent.sock"));
    }
}
