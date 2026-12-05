//! The coding agents Druzhe connects to: which are installed, whether each has the `druzhe` MCP
//! server and the Druzhe skill, and connecting or disconnecting them. `druzhe connect --yes`
//! and the dashboard's Welcome page (`/api/agents`) share this code. Registration state is
//! read from each host's own config file; changes go only through the host's own `mcp add` /
//! `mcp remove` (`setup::host_add_command`), never by editing its config.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use bagent_core::relay::{AgentStatus, RelayMsg};
use bagent_guard::ToolTiming;
use serde::Serialize;
use serde_json::Value;

use crate::setup::{self, Host, MCP_NAME, OLD_MCP_NAME};
use crate::skills;

/// The audit task the connect and disconnect steps are logged under.
pub const AUDIT_TASK: &str = "connect agents";

/// Where to look: the user's home, PATH and this binary (which hosts register).
#[derive(Debug, Clone)]
pub struct Env {
    pub home: PathBuf,
    pub path: OsString,
    pub exe: PathBuf,
    /// `CLAUDE_CONFIG_DIR`: Claude Code keeps `.claude.json` and `skills/` there instead.
    pub claude_dir: Option<PathBuf>,
    /// `CODEX_HOME`: Codex's config dir instead of `~/.codex`.
    pub codex_home: Option<PathBuf>,
}

impl Env {
    pub fn from_process() -> Result<Self> {
        let var = |k| std::env::var_os(k).filter(|v| !v.is_empty());
        Ok(Self {
            home: var("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| anyhow!("HOME is not set"))?,
            path: var("PATH").unwrap_or_default(),
            exe: std::env::current_exe()?.canonicalize()?,
            claude_dir: var("CLAUDE_CONFIG_DIR").map(PathBuf::from),
            codex_home: var("CODEX_HOME").map(PathBuf::from),
        })
    }
}

/// An agent: an MCP host app, or Cursor (skill only: its MCP config is not ours to write).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Host(Host),
    Cursor,
}

pub const KINDS: [Kind; 5] = [
    Kind::Host(Host::Claude),
    Kind::Host(Host::Codex),
    Kind::Host(Host::Gemini),
    Kind::Host(Host::Agy),
    Kind::Cursor,
];

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Kind::Host(h) => h.program(),
            Kind::Cursor => "cursor",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Host(h) => h.label(),
            Kind::Cursor => "Cursor",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        KINDS.into_iter().find(|k| k.id() == id)
    }
}

/// One agent as the dashboard shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Agent {
    pub id: &'static str,
    pub label: &'static str,
    /// Its command is on PATH (Cursor: `~/.cursor` exists).
    pub present: bool,
    /// The `druzhe` MCP server is registered; null for Cursor, which gets only the skill.
    pub mcp: Option<bool>,
    /// An entry under the old name `bagent` is still registered.
    pub old_mcp: bool,
    pub skill: Option<SkillView>,
    /// How to add it later, while it's not found.
    pub hint: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SkillView {
    pub path: String,
    pub installed: bool,
    /// A `druzhe` skill Druzhe didn't write is there.
    pub foreign: bool,
}

impl Agent {
    /// Has everything Druzhe gives it.
    pub fn connected(&self) -> bool {
        self.mcp != Some(false) && self.skill.as_ref().is_none_or(|s| s.installed)
    }
}

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

impl Env {
    fn claude_root(&self) -> PathBuf {
        self.claude_dir
            .clone()
            .unwrap_or_else(|| self.home.join(".claude"))
    }

    /// The host config file that lists its user-wide MCP servers.
    fn mcp_config(&self, host: Host) -> PathBuf {
        match host {
            Host::Claude => match &self.claude_dir {
                Some(d) => d.join(".claude.json"),
                None => self.home.join(".claude.json"),
            },
            Host::Codex => self
                .codex_home
                .clone()
                .unwrap_or_else(|| self.home.join(".codex"))
                .join("config.toml"),
            Host::Gemini => self.home.join(".gemini/settings.json"),
            Host::Agy => self.home.join(".gemini/config/mcp_config.json"),
        }
    }

    /// True when `host`'s config lists the MCP server `name`.
    pub fn registered(&self, host: Host, name: &str) -> bool {
        let file = self.mcp_config(host);
        if host == Host::Codex {
            let Some(t) = std::fs::read_to_string(&file)
                .ok()
                .and_then(|s| s.parse::<toml::Table>().ok())
            else {
                return false;
            };
            return t.get("mcp_servers").and_then(|s| s.get(name)).is_some();
        }
        read_json(&file).is_some_and(|v| v["mcpServers"].get(name).is_some())
    }

    fn present(&self, kind: Kind) -> bool {
        match kind {
            Kind::Host(h) => setup::on_path(h.program(), &self.path),
            Kind::Cursor => self.home.join(".cursor").is_dir(),
        }
    }

    /// The folder `kind`'s skill goes in. Codex and Gemini share `~/.agents/skills`; Gemini
    /// uses `~/.gemini/skills` only while `.agents` isn't in use. Antigravity gets none.
    pub fn skill_dir(&self, kind: Kind) -> Option<PathBuf> {
        let agents = self.home.join(".agents");
        let parent = match kind {
            Kind::Host(Host::Claude) => self.claude_root(),
            Kind::Host(Host::Codex) => agents,
            Kind::Host(Host::Gemini) => {
                if agents.exists() || self.present(Kind::Host(Host::Codex)) {
                    agents
                } else {
                    self.home.join(".gemini")
                }
            }
            Kind::Host(Host::Agy) => return None,
            Kind::Cursor => self.home.join(".cursor"),
        };
        Some(skills::dir(&parent))
    }

    pub fn agent(&self, kind: Kind) -> Agent {
        let (mcp, old_mcp) = match kind {
            Kind::Host(h) => (
                Some(self.registered(h, MCP_NAME)),
                self.registered(h, OLD_MCP_NAME),
            ),
            Kind::Cursor => (None, false),
        };
        let skill = self.skill_dir(kind).map(|d| {
            let s = skills::state(&d);
            SkillView {
                path: d.to_string_lossy().into_owned(),
                installed: matches!(s, skills::State::Current | skills::State::Stale),
                foreign: s == skills::State::Foreign,
            }
        });
        Agent {
            id: kind.id(),
            label: kind.label(),
            present: self.present(kind),
            mcp,
            old_mcp,
            skill,
            hint: match kind {
                Kind::Host(h) => format!(
                    "install {} so `{}` is on your PATH, then connect again",
                    h.label(),
                    h.program()
                ),
                Kind::Cursor => "open Cursor once, then connect again".into(),
            },
        }
    }

    pub fn agents(&self) -> Vec<Agent> {
        KINDS.iter().map(|&k| self.agent(k)).collect()
    }

    /// The agents as the extension's welcome page shows them (`RelayMsg::Status`).
    pub fn status(&self) -> Vec<AgentStatus> {
        self.agents()
            .into_iter()
            .map(|a| AgentStatus {
                name: a.label.into(),
                present: a.present,
                mcp: a.mcp,
                skill: a.skill.map(|s| s.installed),
            })
            .collect()
    }
}

/// `RelayMsg::Status` for this process: its version and the agents `Env::from_process` finds.
pub fn relay_status() -> RelayMsg {
    let agents = match Env::from_process() {
        Ok(env) => env.status(),
        Err(e) => {
            tracing::warn!("agent status unavailable: {e:#}");
            Vec::new()
        }
    };
    RelayMsg::Status {
        version: env!("CARGO_PKG_VERSION").into(),
        agents,
    }
}

/// One change made (or tried) for an agent.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Step {
    /// e.g. `mcp add`, `skill install`.
    pub what: String,
    /// The command it ran, or the folder it wrote.
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What connect or disconnect did for one agent.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Outcome {
    pub id: &'static str,
    pub label: &'static str,
    /// `added`, `kept`, `removed`, `absent`, `failed`, or null (Cursor, or not found).
    pub mcp: Option<&'static str>,
    /// `installed`, `updated`, `kept`, `removed`, `shared` (another agent still uses it),
    /// `absent`, `failed`, or null.
    pub skill: Option<&'static str>,
    /// Not on this machine: nothing was done.
    pub not_found: bool,
    pub steps: Vec<Step>,
}

impl Outcome {
    pub fn ok(&self) -> bool {
        !self.not_found && self.steps.iter().all(|s| s.error.is_none())
    }
}

/// Runs a host command; Err carries why it failed.
pub type Runner<'a> = dyn FnMut(&[String]) -> Result<()> + 'a;

/// The agents named by `ids` (unknown ids are errors), or every present one.
pub fn select(env: &Env, ids: Option<&[String]>) -> Result<Vec<Kind>> {
    match ids {
        Some(ids) => ids
            .iter()
            .map(|id| Kind::parse(id).ok_or_else(|| anyhow!("unknown agent {id:?}")))
            .collect(),
        None => Ok(KINDS.into_iter().filter(|&k| env.present(k)).collect()),
    }
}

fn run_step(run: &mut Runner, what: &str, argv: Vec<String>) -> Step {
    Step {
        what: what.into(),
        detail: setup::shell_line(&argv),
        error: run(&argv).err().map(|e| format!("{e:#}")),
    }
}

/// Gives each of `kinds` the MCP server and the skill. Idempotent: a registration under
/// `druzhe` and a current skill are left as they are; an entry under the old name `bagent`
/// is removed once `druzhe` is in.
pub fn connect(env: &Env, kinds: &[Kind], run: &mut Runner) -> Vec<Outcome> {
    kinds
        .iter()
        .map(|&kind| {
            let mut o = Outcome {
                id: kind.id(),
                label: kind.label(),
                mcp: None,
                skill: None,
                not_found: !env.present(kind),
                steps: Vec::new(),
            };
            if o.not_found {
                return o;
            }
            if let Kind::Host(h) = kind {
                o.mcp = Some(if env.registered(h, MCP_NAME) {
                    "kept"
                } else {
                    let s = run_step(
                        run,
                        "mcp add",
                        setup::host_add_command(h, &env.exe, MCP_NAME),
                    );
                    let failed = s.error.is_some();
                    o.steps.push(s);
                    if failed { "failed" } else { "added" }
                });
                if o.mcp != Some("failed") && env.registered(h, OLD_MCP_NAME) {
                    o.steps.push(run_step(
                        run,
                        "mcp remove old name",
                        setup::host_remove_command(h, OLD_MCP_NAME),
                    ));
                }
            }
            if let Some(dir) = env.skill_dir(kind) {
                let detail = dir.to_string_lossy().into_owned();
                let (skill, error) = match skills::install(&dir) {
                    Ok(skills::State::Current) => ("kept", None),
                    Ok(skills::State::Stale) => ("updated", None),
                    Ok(_) => ("installed", None),
                    Err(e) => ("failed", Some(format!("{e:#}"))),
                };
                o.skill = Some(skill);
                if skill != "kept" {
                    o.steps.push(Step {
                        what: "skill install".into(),
                        detail,
                        error,
                    });
                }
                // Gemini moved to the shared `.agents` copy: drop its own old one.
                let own = skills::dir(&env.home.join(".gemini"));
                if kind == Kind::Host(Host::Gemini)
                    && dir != own
                    && let Ok(true) = skills::remove(&own)
                {
                    o.steps.push(Step {
                        what: "skill remove duplicate".into(),
                        detail: own.to_string_lossy().into_owned(),
                        error: None,
                    });
                }
            }
            o
        })
        .collect()
}

/// Removes the MCP server and the skill from each of `kinds`. A skill folder another agent
/// still uses (Codex and Gemini share `.agents`) stays.
pub fn disconnect(env: &Env, kinds: &[Kind], run: &mut Runner) -> Vec<Outcome> {
    kinds
        .iter()
        .map(|&kind| {
            let mut o = Outcome {
                id: kind.id(),
                label: kind.label(),
                mcp: None,
                skill: None,
                not_found: false,
                steps: Vec::new(),
            };
            if let Kind::Host(h) = kind {
                o.mcp = Some(if env.registered(h, MCP_NAME) {
                    let s = run_step(run, "mcp remove", setup::host_remove_command(h, MCP_NAME));
                    let failed = s.error.is_some();
                    o.steps.push(s);
                    if failed { "failed" } else { "removed" }
                } else {
                    "absent"
                });
            }
            if let Some(dir) = env.skill_dir(kind) {
                let shared = KINDS.iter().any(|&other| {
                    !kinds.contains(&other)
                        && env.skill_dir(other).as_ref() == Some(&dir)
                        && env.agent(other).mcp == Some(true)
                });
                o.skill = Some(if shared {
                    "shared"
                } else {
                    match skills::remove(&dir) {
                        Ok(true) => {
                            o.steps.push(Step {
                                what: "skill remove".into(),
                                detail: dir.to_string_lossy().into_owned(),
                                error: None,
                            });
                            "removed"
                        }
                        Ok(false) => "absent",
                        Err(e) => {
                            o.steps.push(Step {
                                what: "skill remove".into(),
                                detail: dir.to_string_lossy().into_owned(),
                                error: Some(format!("{e:#}")),
                            });
                            "failed"
                        }
                    }
                });
            }
            o
        })
        .collect()
}

impl Env {
    /// Runs a host command found on this env's PATH, with its HOME and PATH and no stdin,
    /// failing with its stderr.
    pub fn run(&self, argv: &[String]) -> Result<()> {
        let program = std::env::split_paths(&self.path)
            .find(|d| setup::on_path(&argv[0], d.as_os_str()))
            .map(|d| d.join(&argv[0]))
            .ok_or_else(|| anyhow!("{} is not on PATH", argv[0]))?;
        let out = output_retrying_busy(|| {
            std::process::Command::new(&program)
                .args(&argv[1..])
                .env("HOME", &self.home)
                .env("PATH", &self.path)
                .stdin(std::process::Stdio::null())
                .output()
        })
        .map_err(|e| anyhow!("run {}: {e}", argv[0]))?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        Err(anyhow!(
            "`{}` failed ({}){}",
            setup::shell_line(argv),
            out.status,
            if err.is_empty() {
                String::new()
            } else {
                format!(": {err}")
            }
        ))
    }
}

/// The audit lines for what `outcomes` changed, one per step.
pub fn audit_lines(outcomes: &[Outcome]) -> Vec<ToolTiming> {
    let ts_ms = crate::now_ms();
    outcomes
        .iter()
        .flat_map(|o| {
            o.steps.iter().map(move |s| ToolTiming {
                ts_ms,
                task_id: AUDIT_TASK.into(),
                tool: format!("{} {}: {}", o.id, s.what, s.detail),
                duration_ms: 0,
                error: s.error.clone(),
            })
        })
        .collect()
}

/// Runs `spawn`, retrying briefly while Linux reports the program as busy (ETXTBSY): a binary
/// that was just written, e.g. by an installer, can stay open for writing in another process
/// for a moment.
fn output_retrying_busy(
    mut spawn: impl FnMut() -> std::io::Result<std::process::Output>,
) -> std::io::Result<std::process::Output> {
    const ETXTBSY: i32 = 26;
    let mut tries = 0;
    loop {
        match spawn() {
            Err(e) if e.raw_os_error() == Some(ETXTBSY) && tries < 10 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            r => return r,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testkit::temp_dir;
    use std::os::unix::fs::PermissionsExt;

    /// Stub host CLIs in `<home>/bin`: `mcp add`/`mcp remove` edit the config file the real
    /// host keeps, so state is read back the same way. Never the real CLIs or configs.
    pub fn fake_home(name: &str, hosts: &[Host]) -> Env {
        let home = temp_dir(name);
        let bin = home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for &h in hosts {
            let script = stub_script(h);
            let p = bin.join(h.program());
            std::fs::write(&p, script).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Env {
            path: std::env::join_paths([&bin, Path::new("/usr/bin"), Path::new("/bin")]).unwrap(),
            exe: PathBuf::from("/opt/druzhe/bin/druzhe"),
            claude_dir: None,
            codex_home: None,
            home,
        }
    }

    /// A stub for `h` that records its argv in `$HOME/calls.log` and keeps one server name
    /// per line in a list it renders into the host's config format.
    pub fn stub_script(h: Host) -> String {
        let (file, render) = match h {
            Host::Codex => (
                "$HOME/.codex/config.toml",
                r#"while read n; do printf '[mcp_servers.%s]\ncommand = "x"\n' "$n"; done"#,
            ),
            _ => (
                match h {
                    Host::Claude => "$HOME/.claude.json",
                    Host::Gemini => "$HOME/.gemini/settings.json",
                    _ => "$HOME/.gemini/config/mcp_config.json",
                },
                r#"printf '{"mcpServers":{'; sep=; while read n; do printf '%s"%s":{}' "$sep" "$n"; sep=,; done; printf '}}'"#,
            ),
        };
        let prog = h.program();
        format!(
            r#"#!/bin/sh
echo "{prog} $*" >> "$HOME/calls.log"
list="$HOME/.stub-{prog}"; file="{file}"
touch "$list"
[ "$1" = mcp ] || exit 0
case "$2" in
  add) shift 2; while [ "${{1#-}}" != "$1" ] || [ "$1" = user ]; do shift; done; echo "$1" >> "$list";;
  remove) eval "n=\${{$#}}"; grep -vx "$n" "$list" > "$list.t"; mv "$list.t" "$list";;
  *) exit 0;;
esac
mkdir -p "$(dirname "$file")"
{{ {render}; }} < "$list" > "$file"
"#
        )
    }

    fn calls(env: &Env) -> String {
        std::fs::read_to_string(env.home.join("calls.log")).unwrap_or_default()
    }

    fn mcp_of(env: &Env) -> Vec<(&'static str, Option<bool>)> {
        env.agents().iter().map(|a| (a.id, a.mcp)).collect()
    }

    #[test]
    fn status_reports_each_agent_by_name() {
        let env = fake_home("agents-status", &[Host::Claude]);
        connect(&env, &[Kind::Host(Host::Claude)], &mut |a: &[String]| {
            env.run(a)
        });
        let status = env.status();
        assert_eq!(
            status[0],
            AgentStatus {
                name: "Claude Code".into(),
                present: true,
                mcp: Some(true),
                skill: Some(true),
            }
        );
        let codex = &status[1];
        assert!(!codex.present);
        assert_eq!(codex.mcp, Some(false));
        let agy = status
            .iter()
            .find(|a| a.name == Kind::Host(Host::Agy).label())
            .unwrap();
        assert_eq!(agy.skill, None, "Antigravity gets no skill");
        let cursor = status.last().unwrap();
        assert_eq!((cursor.name.as_str(), cursor.mcp), ("Cursor", None));
    }

    #[test]
    fn connects_present_agents_once_and_disconnects_them() {
        let env = fake_home("agents-connect", &[Host::Claude, Host::Codex, Host::Gemini]);
        let before = env.agents();
        assert!(before.iter().all(|a| !a.connected()));
        let kinds = select(&env, None).unwrap();
        assert_eq!(
            kinds,
            [
                Kind::Host(Host::Claude),
                Kind::Host(Host::Codex),
                Kind::Host(Host::Gemini)
            ]
        );
        let done = connect(&env, &kinds, &mut |a: &[String]| env.run(a));
        assert!(done.iter().all(Outcome::ok), "{done:#?}");
        assert_eq!(done[0].mcp, Some("added"));
        assert_eq!(done[0].skill, Some("installed"));
        assert_eq!(
            done[0].steps[0].detail,
            "claude mcp add --scope user druzhe -- /opt/druzhe/bin/druzhe mcp"
        );
        // Codex and Gemini share `.agents`: one copy, installed by Codex.
        assert_eq!(done[2].skill, Some("kept"));
        assert!(env.home.join(".claude/skills/druzhe/SKILL.md").is_file());
        assert!(
            env.home
                .join(".agents/skills/druzhe/references.md")
                .is_file()
        );
        assert!(!env.home.join(".gemini/skills").exists());
        assert_eq!(
            mcp_of(&env),
            [
                ("claude", Some(true)),
                ("codex", Some(true)),
                ("gemini", Some(true)),
                ("agy", Some(false)),
                ("cursor", None)
            ]
        );
        let agents = env.agents();
        assert!(agents[..3].iter().all(Agent::connected), "{agents:#?}");
        assert!(!agents[3].present);

        // Again: nothing to run.
        let n = calls(&env).lines().count();
        let again = connect(&env, &kinds, &mut |a: &[String]| env.run(a));
        assert!(
            again
                .iter()
                .all(|o| o.mcp == Some("kept") && o.steps.is_empty()),
            "{again:#?}"
        );
        assert_eq!(calls(&env).lines().count(), n);
        assert!(audit_lines(&again).is_empty());
        assert_eq!(audit_lines(&done).len(), 5, "3 mcp adds, 2 skill installs");

        // Disconnecting Gemini keeps the `.agents` skill Codex still uses.
        let gone = disconnect(&env, &[Kind::Host(Host::Gemini)], &mut |a: &[String]| {
            env.run(a)
        });
        assert_eq!(
            (gone[0].mcp, gone[0].skill),
            (Some("removed"), Some("shared"))
        );
        assert!(env.home.join(".agents/skills/druzhe").is_dir());
        let gone = disconnect(
            &env,
            &[Kind::Host(Host::Claude), Kind::Host(Host::Codex)],
            &mut |a: &[String]| env.run(a),
        );
        assert!(
            gone.iter()
                .all(|o| o.mcp == Some("removed") && o.skill == Some("removed"))
        );
        assert!(!env.home.join(".claude/skills/druzhe").exists());
        assert!(!env.home.join(".agents/skills/druzhe").exists());
        assert!(calls(&env).contains("codex mcp remove druzhe\n"));
        assert!(mcp_of(&env)[..3].iter().all(|(_, m)| *m == Some(false)));
    }

    #[test]
    fn an_old_bagent_entry_is_renamed_and_a_foreign_skill_kept() {
        let env = fake_home("agents-old", &[Host::Gemini]);
        env.run(&setup::host_add_command(
            Host::Gemini,
            &env.exe,
            OLD_MCP_NAME,
        ))
        .unwrap();
        assert!(env.agent(Kind::Host(Host::Gemini)).old_mcp);
        // No Codex and no `.agents`: Gemini's own folder, holding someone else's skill.
        let own = env.home.join(".gemini/skills/druzhe");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("SKILL.md"), "not ours").unwrap();
        let skill = env.agent(Kind::Host(Host::Gemini)).skill.unwrap();
        assert!(skill.foreign && !skill.installed);

        let done = connect(&env, &[Kind::Host(Host::Gemini)], &mut |a: &[String]| {
            env.run(a)
        });
        let o = &done[0];
        assert_eq!((o.mcp, o.skill), (Some("added"), Some("failed")));
        assert!(
            o.steps[1]
                .detail
                .ends_with("gemini mcp remove --scope user bagent")
        );
        assert!(o.steps[2].error.as_deref().unwrap().contains("left alone"));
        assert_eq!(
            std::fs::read_to_string(own.join("SKILL.md")).unwrap(),
            "not ours"
        );
        let a = env.agent(Kind::Host(Host::Gemini));
        assert_eq!((a.mcp, a.old_mcp), (Some(true), false));
        assert_eq!(
            audit_lines(&done)
                .iter()
                .filter(|t| t.error.is_some())
                .count(),
            1
        );
    }

    #[test]
    fn a_busy_program_is_retried_until_it_runs() {
        let mut calls = 0;
        let out = output_retrying_busy(|| {
            calls += 1;
            if calls < 3 {
                return Err(std::io::Error::from_raw_os_error(26));
            }
            std::process::Command::new("true").output()
        });
        assert!(out.unwrap().status.success());
        assert_eq!(calls, 3);
        let mut calls = 0;
        let err = output_retrying_busy(|| {
            calls += 1;
            Err(std::io::Error::from_raw_os_error(2))
        });
        assert!(err.is_err() && calls == 1, "other errors are not retried");
    }

    #[test]
    fn a_failing_host_is_reported_and_absent_ones_skipped() {
        let env = fake_home("agents-fail", &[]);
        let bin = env.home.join("bin/claude");
        std::fs::write(&bin, "#!/bin/sh\necho 'no auth' >&2\nexit 3\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let done = connect(
            &env,
            &select(&env, Some(&["claude".into(), "codex".into()])).unwrap(),
            &mut |a: &[String]| env.run(a),
        );
        assert_eq!(done[0].mcp, Some("failed"));
        let err = done[0].steps[0].error.as_deref().unwrap();
        assert!(err.contains("no auth"), "{err}");
        assert!(done[1].not_found && !done[1].ok());
        assert!(select(&env, Some(&["nope".into()])).is_err());
    }

    #[test]
    fn cursor_gets_only_the_skill_and_env_dirs_are_honoured() {
        let mut env = fake_home("agents-cursor", &[Host::Codex]);
        std::fs::create_dir_all(env.home.join(".cursor")).unwrap();
        env.codex_home = Some(env.home.join("codex-home"));
        env.claude_dir = Some(env.home.join("claude-cfg"));
        assert_eq!(
            env.skill_dir(Kind::Host(Host::Claude)).unwrap(),
            env.home.join("claude-cfg/skills/druzhe")
        );
        assert_eq!(
            env.mcp_config(Host::Codex),
            env.home.join("codex-home/config.toml")
        );
        let done = connect(&env, &[Kind::Cursor], &mut |_: &[String]| -> Result<()> {
            panic!("no host command")
        });
        assert_eq!((done[0].mcp, done[0].skill), (None, Some("installed")));
        assert!(env.agent(Kind::Cursor).connected());
        // Codex is on PATH, so Gemini would share `.agents`.
        assert_eq!(
            env.skill_dir(Kind::Host(Host::Gemini)),
            env.skill_dir(Kind::Host(Host::Codex))
        );
    }
}
