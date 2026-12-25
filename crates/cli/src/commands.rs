//! `druzhe` (and its alias `bagent`) command line: clap definitions, mapping to API commands,
//! and output.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use bagent_core::{Action, Locator, Postcondition, Ref, SnapshotOpts, Target, WaitCond};
use clap::{Parser, Subcommand};
use serde_json::Value;

use crate::api::{Command, Response, RunArgs};
use crate::config::{Config, Paths};
use crate::daemon::{self, Client};
use crate::setup::{self, BrowserKind, Host};

/// The whole program, for both binary names: the native messaging host when Chrome starts it,
/// else the command line. Returns the exit code.
pub async fn main() -> i32 {
    // Chrome starts the native messaging host with the caller's origin as argv[1].
    if let Some(origin) = std::env::args()
        .nth(1)
        .filter(|a| a.starts_with("chrome-extension://"))
    {
        return crate::bridge::main(&origin).await;
    }
    match run(Cli::parse()).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            1
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "druzhe",
    version,
    about = "Druzhe: a browser agent for your own Chrome"
)]
pub struct Cli {
    /// Print raw JSON responses.
    #[arg(long, global = true)]
    pub json: bool,
    /// None (a bare `druzhe`): see `bare_command`.
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
}

/// What a bare `druzhe` runs: from an interactive terminal the dashboard, which opens on its
/// Welcome page the first time; with piped stdin (a host app starting it) or `DRUZHE_NO_UI`
/// set, the MCP server.
pub fn bare_command(stdin_tty: bool, no_ui: bool) -> Cmd {
    if stdin_tty && !no_ui {
        Cmd::Ui {
            port: 0,
            no_open: false,
        }
    } else {
        Cmd::Mcp
    }
}

#[derive(Debug, Subcommand)]
pub enum ExtensionCmd {
    /// Reload the Druzhe extension, so a rebuilt unpacked `extension/dist` runs. Its tabs
    /// detach; the agent attaches again on its next call.
    Reload,
}

#[derive(Debug, Subcommand)]
pub enum TabCmd {
    /// Open a URL in an agent-owned tab and make it current: an idle Druzhe tab of the same
    /// site, else a new one.
    Open {
        url: String,
        /// Always open a new tab.
        #[arg(long)]
        new: bool,
        /// Name the tab, to switch to it by name.
        #[arg(long)]
        name: Option<String>,
        /// Keep the tab open after the task (it is never closed for you, nor reused).
        #[arg(long)]
        keep: bool,
    },
    /// Make a tab (id or name) current, attaching it if allowed, and bring it to the front.
    Switch { tab_id: String },
    /// Close a tab (id or name; the current tab if none) the agent opened.
    Close { tab_id: Option<String> },
    /// Name a tab (id or name); no name clears it.
    Rename {
        tab_id: String,
        name: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Run the daemon in the foreground (other commands start it on demand).
    Daemon,
    /// MCP server on stdio for Claude, Codex, Gemini and other hosts (holds the Chrome
    /// connection and serves the daemon socket while it runs).
    Mcp,
    /// Run the daemon in the foreground with the web dashboard; prints its URL.
    Ui {
        /// Port on 127.0.0.1; 0 picks a free one.
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Print the URL without opening a browser.
        #[arg(long)]
        no_open: bool,
    },
    /// Daemon and connection status.
    Status,
    /// Stop the daemon.
    Stop,
    /// Manage the Druzhe extension.
    Extension {
        #[command(subcommand)]
        cmd: ExtensionCmd,
    },
    /// Connect to Chrome and attach to a tab; lists tabs.
    Attach {
        /// Browser WebSocket URL.
        #[arg(long)]
        ws: Option<String>,
        /// `--remote-debugging-port` of a Chrome on 127.0.0.1.
        #[arg(long)]
        port: Option<u16>,
        /// Chrome profile dir with `DevToolsActivePort`.
        #[arg(long)]
        user_data_dir: Option<PathBuf>,
        /// Use the extension.
        #[arg(long)]
        extension: bool,
        /// Tab id or index from `druzhe tabs`.
        #[arg(long)]
        tab: Option<String>,
    },
    /// List tabs: owner (agent or user), whether the agent may use it, and the current one.
    Tabs,
    /// Open, switch to or close a tab.
    Tab {
        #[command(subcommand)]
        cmd: TabCmd,
    },
    /// Set up in one go: the native host for the Druzhe extension, then the MCP server and
    /// the Druzhe skill in each installed agent (Claude Code, Codex, Gemini CLI, Antigravity;
    /// Cursor gets the skill), asking for each.
    Connect {
        /// Print what it would do and change nothing.
        #[arg(long, conflicts_with = "yes")]
        print: bool,
        /// Connect every installed agent without asking, as the dashboard's Welcome page does.
        #[arg(long, short)]
        yes: bool,
    },
    /// Register bagent with Chrome so the Druzhe extension can reach it (native messaging).
    Setup {
        /// Only this browser; default: every one installed.
        #[arg(long, value_enum)]
        browser: Option<BrowserKind>,
        /// A custom Chrome profile dir (e.g. Chrome for Testing); writes only there.
        #[arg(long)]
        user_data_dir: Option<PathBuf>,
        /// Remove what setup wrote.
        #[arg(long)]
        uninstall: bool,
        /// Instead, register Druzhe as the MCP server `druzhe` in this host app (its own
        /// `mcp add`).
        #[arg(long, value_enum, conflicts_with = "uninstall")]
        host: Option<Host>,
        /// With --host: print the command instead of running it.
        #[arg(long, requires = "host")]
        print: bool,
    },
    /// Accessibility snapshot with `@eN` refs.
    Snapshot {
        /// Interactive elements only.
        #[arg(short, long)]
        interactive: bool,
        #[arg(short, long)]
        compact: bool,
        /// CSS selector to scope to.
        #[arg(short, long)]
        selector: Option<String>,
        #[arg(short, long)]
        depth: Option<u32>,
    },
    /// Run one action, e.g. `druzhe act click @e3`.
    Act {
        /// Origin allowlist for this action (comma-separated); default from config.
        #[arg(long, global = true, value_delimiter = ',')]
        allow: Vec<String>,
        #[command(subcommand)]
        verb: ActVerb,
    },
    /// Visible text of the page, or of a ref / CSS selector.
    Read { target: Option<String> },
    /// Form fields with `@eN` refs: label, kind, required, value, options, checked state.
    Form {
        /// CSS selector to scope to, e.g. a `<form>`.
        #[arg(short, long)]
        selector: Option<String>,
    },
    /// Saved flows.
    Flow {
        #[command(subcommand)]
        cmd: FlowCmd,
    },
    /// Buttons Druzhe learned about: what they did, and your choices.
    Learned {
        #[command(subcommand)]
        cmd: LearnedCmd,
    },
    /// Config file.
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Do a task with the standalone agent (your API keys); replays a saved flow when one fits.
    Run(RunOpts),
    /// Update Druzhe to the latest release, the way it was installed.
    Update {
        /// Only print the running and latest versions.
        #[arg(long)]
        check: bool,
        /// Don't ask before installing.
        #[arg(long, short)]
        yes: bool,
    },
    /// Run each task in a TOML file N times (learn, then replay) and write a cost report.
    Bench {
        file: PathBuf,
        /// Report directory.
        #[arg(long, default_value = "docs/bench")]
        out: PathBuf,
    },
}

#[derive(Debug, clap::Args)]
pub struct RunOpts {
    pub task: String,
    /// Flow to replay, or to save the run as.
    #[arg(long)]
    pub flow: Option<String>,
    /// `key=value`, repeatable.
    #[arg(long = "var", value_parser = parse_var)]
    pub vars: Vec<(String, String)>,
    /// Allowed origin, repeatable; default from config.
    #[arg(long, value_delimiter = ',')]
    pub allow: Vec<String>,
    /// `provider/model` for the top tier.
    #[arg(long)]
    pub tier_top: Option<String>,
    /// `provider/model` for the cheap tier.
    #[arg(long)]
    pub tier_cheap: Option<String>,
    /// Hide the activity overlay in the page.
    #[arg(long)]
    pub no_overlay: bool,
    /// Record the run as a GIF under the data dir's `recordings/`.
    #[arg(long)]
    pub record: bool,
}

impl RunOpts {
    pub fn args(&self) -> RunArgs {
        RunArgs {
            task: self.task.clone(),
            flow: self.flow.clone(),
            vars: self.vars.iter().cloned().collect(),
            allow: self.allow.clone(),
            tier_top: self.tier_top.clone(),
            tier_cheap: self.tier_cheap.clone(),
            no_overlay: self.no_overlay,
            record: self.record,
        }
    }
}

/// Targets are refs (`@e3`) or CSS selectors.
#[derive(Debug, Subcommand)]
pub enum ActVerb {
    Click {
        target: String,
    },
    Fill {
        target: String,
        value: String,
    },
    Type {
        target: String,
        text: String,
    },
    Select {
        target: String,
        #[arg(required = true)]
        values: Vec<String>,
    },
    Check {
        target: String,
        /// Uncheck instead.
        #[arg(long)]
        off: bool,
    },
    Upload {
        target: String,
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    Press {
        key: String,
    },
    Scroll {
        target: Option<String>,
        #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
        dx: i32,
        #[arg(long, default_value_t = 400, allow_hyphen_values = true)]
        dy: i32,
    },
    Navigate {
        url: String,
    },
    /// Milliseconds, `load`, `idle`, `text=Some text` or `url=*/pattern*`.
    Wait {
        what: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum FlowCmd {
    List,
    Show {
        name: String,
    },
    /// Print a flow as JSON, or write it to `-o`.
    Export {
        name: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Import a flow from a JSON file (`-` for stdin).
    Import {
        file: PathBuf,
    },
    Delete {
        name: String,
    },
    /// Replay a flow with no LLM calls.
    Run {
        name: String,
        /// `key=value`, repeatable.
        #[arg(long = "var", value_parser = parse_var)]
        vars: Vec<(String, String)>,
        #[arg(long, value_delimiter = ',')]
        allow: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum LearnedCmd {
    /// Site, button, what it did last, and your choice.
    List,
    /// Forget one button (its key from `list`): it is asked about again.
    Forget { key: String },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCmd {
    Path,
    Show,
}

fn parse_var(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .ok_or_else(|| format!("expected key=value, got {s:?}"))
}

/// `@e3` (a ref), `text=Some text` (the innermost element showing it, e.g. a paragraph in an
/// editor, which has no ref), `xpath=…` or `//…`, else a CSS selector.
pub fn parse_target(s: &str) -> Target {
    if let Ok(r) = s.parse::<Ref>() {
        return Target::Ref(r);
    }
    let xpath = |x: String| {
        Target::Locator(Locator {
            xpath: Some(x),
            ..Locator::default()
        })
    };
    if let Some(t) = s.strip_prefix("text=") {
        return xpath(format!(
            "//*[contains(normalize-space(.), {0}) and not(*[contains(normalize-space(.), {0})])]",
            xpath_string(t)
        ));
    }
    if let Some(x) = s.strip_prefix("xpath=") {
        return xpath(x.into());
    }
    if s.starts_with("//") {
        return xpath(s.into());
    }
    Target::Locator(Locator::css(s))
}

/// `s` as an XPath string literal (XPath 1.0 has no escapes: quotes are joined with concat).
fn xpath_string(s: &str) -> String {
    if !s.contains('\'') {
        return format!("'{s}'");
    }
    if !s.contains('"') {
        return format!("\"{s}\"");
    }
    let parts: Vec<String> = s.split('\'').map(|p| format!("'{p}'")).collect();
    format!("concat({})", parts.join(", \"'\", "))
}

fn parse_wait(s: &str) -> Result<WaitCond> {
    if let Some(text) = s.strip_prefix("text=") {
        return Ok(WaitCond::Until(Postcondition::TextContains {
            target: None,
            text: text.into(),
        }));
    }
    if let Some(url) = s.strip_prefix("url=") {
        return Ok(WaitCond::Until(Postcondition::UrlMatches(url.into())));
    }
    match s {
        "load" => Ok(WaitCond::Load),
        "idle" => Ok(WaitCond::Idle),
        ms => ms.parse().map(WaitCond::Ms).map_err(|_| {
            anyhow!("wait takes milliseconds, `load`, `idle`, `text=…` or `url=…`, got {ms:?}")
        }),
    }
}

/// Upload paths are resolved here because the daemon has its own working directory.
fn absolute(p: &std::path::Path) -> Result<String> {
    let abs = std::fs::canonicalize(p).with_context(|| format!("{}", p.display()))?;
    Ok(abs.to_string_lossy().into_owned())
}

impl ActVerb {
    pub fn to_action(&self) -> Result<Action> {
        let t = |s: &String| parse_target(s);
        Ok(match self {
            ActVerb::Click { target } => Action::Click { target: t(target) },
            ActVerb::Fill { target, value } => Action::Fill {
                target: t(target),
                value: value.clone(),
            },
            ActVerb::Type { target, text } => Action::Type {
                target: t(target),
                text: text.clone(),
            },
            ActVerb::Select { target, values } => Action::Select {
                target: t(target),
                values: values.clone(),
            },
            ActVerb::Check { target, off } => Action::Check {
                target: t(target),
                checked: !off,
            },
            ActVerb::Upload { target, paths } => Action::Upload {
                target: t(target),
                paths: paths.iter().map(|p| absolute(p)).collect::<Result<_>>()?,
            },
            ActVerb::Press { key } => Action::Press { key: key.clone() },
            ActVerb::Scroll { target, dx, dy } => Action::Scroll {
                target: target.as_ref().map(t),
                dx: *dx,
                dy: *dy,
            },
            ActVerb::Navigate { url } => Action::Navigate { url: url.clone() },
            ActVerb::Wait { what } => Action::Wait {
                cond: parse_wait(what)?,
            },
        })
    }
}

impl Cmd {
    /// The API command for commands that go to the daemon.
    pub fn to_command(&self) -> Result<Option<Command>> {
        Ok(Some(match self {
            Cmd::Daemon
            | Cmd::Mcp
            | Cmd::Ui { .. }
            | Cmd::Config { .. }
            | Cmd::Setup { .. }
            | Cmd::Connect { .. }
            | Cmd::Run(_)
            | Cmd::Update { .. }
            | Cmd::Bench { .. } => {
                return Ok(None);
            }
            Cmd::Status => Command::Status,
            Cmd::Stop => Command::Shutdown,
            Cmd::Extension {
                cmd: ExtensionCmd::Reload,
            } => Command::ExtensionReload,
            Cmd::Attach {
                ws,
                port,
                user_data_dir,
                extension,
                tab,
            } => Command::Attach {
                ws_url: ws.clone(),
                port: *port,
                user_data_dir: user_data_dir.clone(),
                extension: *extension,
                tab: tab.clone(),
            },
            Cmd::Tabs => Command::Tabs,
            Cmd::Tab { cmd } => match cmd {
                TabCmd::Open {
                    url,
                    new,
                    name,
                    keep,
                } => Command::TabOpen {
                    url: url.clone(),
                    new: *new,
                    name: name.clone(),
                    keep: *keep,
                },
                TabCmd::Switch { tab_id } => Command::TabSwitch {
                    tab_id: tab_id.clone(),
                },
                TabCmd::Close { tab_id } => Command::TabClose {
                    tab_id: tab_id.clone().unwrap_or_default(),
                },
                TabCmd::Rename { tab_id, name } => Command::TabRename {
                    tab_id: tab_id.clone(),
                    name: name.clone(),
                },
            },
            Cmd::Snapshot {
                interactive,
                compact,
                selector,
                depth,
            } => Command::Snapshot {
                opts: SnapshotOpts {
                    interactive: *interactive,
                    compact: *compact,
                    scope: selector.clone(),
                    depth: *depth,
                    form: false,
                },
            },
            Cmd::Form { selector } => Command::Snapshot {
                opts: SnapshotOpts {
                    form: true,
                    scope: selector.clone(),
                    ..SnapshotOpts::default()
                },
            },
            Cmd::Act { allow, verb } => Command::Act {
                step: verb.to_action()?,
                allow: allow.clone(),
                generation: None,
            },
            Cmd::Read { target } => Command::Read {
                target: target.as_deref().map(parse_target),
            },
            Cmd::Learned { cmd } => match cmd {
                LearnedCmd::List => Command::LearnedList,
                LearnedCmd::Forget { key } => Command::LearnedForget { key: key.clone() },
            },
            Cmd::Flow { cmd } => match cmd {
                FlowCmd::List => Command::FlowList,
                FlowCmd::Show { name } => Command::FlowShow { name: name.clone() },
                FlowCmd::Export { name, .. } => Command::FlowExport { name: name.clone() },
                FlowCmd::Import { file } => Command::FlowImport {
                    json: read_input(file)?,
                },
                FlowCmd::Delete { name } => Command::FlowDelete { name: name.clone() },
                FlowCmd::Run { name, vars, allow } => Command::FlowRun {
                    name: name.clone(),
                    vars: vars.iter().cloned().collect::<BTreeMap<_, _>>(),
                    allow: allow.clone(),
                },
            },
        }))
    }
}

fn read_input(file: &std::path::Path) -> Result<String> {
    if file.as_os_str() == "-" {
        return Ok(std::io::read_to_string(std::io::stdin())?);
    }
    std::fs::read_to_string(file).with_context(|| format!("read {}", file.display()))
}

/// Runs the CLI; returns the process exit code.
pub async fn run(cli: Cli) -> Result<i32> {
    let paths = Paths::from_env()?;
    let cmd = cli.cmd.unwrap_or_else(|| {
        use std::io::IsTerminal;
        let no_ui = std::env::var_os("DRUZHE_NO_UI").is_some_and(|v| !v.is_empty());
        bare_command(std::io::stdin().is_terminal(), no_ui)
    });
    match &cmd {
        Cmd::Daemon => {
            let config = Config::load(&paths.config_file())?;
            daemon::run(paths, config).await?;
            return Ok(0);
        }
        Cmd::Mcp => {
            let config = Config::load(&paths.config_file())?;
            crate::mcp::run(paths, config).await?;
            return Ok(0);
        }
        Cmd::Ui { port, no_open } => {
            let config = Config::load(&paths.config_file())?;
            crate::ui::run(paths, config, *port, !*no_open).await?;
            return Ok(0);
        }
        Cmd::Config { cmd } => {
            match cmd {
                ConfigCmd::Path => println!("{}", paths.config_file().display()),
                ConfigCmd::Show => {
                    print!("{}", Config::load(&paths.config_file())?.redacted_toml()?)
                }
            }
            return Ok(0);
        }
        Cmd::Stop => {
            let Ok(mut c) = Client::connect(&paths.socket()).await else {
                println!("daemon not running");
                return Ok(0);
            };
            c.call(Command::Shutdown).await?;
            println!("daemon stopping");
            return Ok(0);
        }
        Cmd::Connect { print, yes } => return connect(&paths, *print, *yes),
        Cmd::Update { check, yes } => return crate::updates::cli(&paths, *check, *yes).await,
        Cmd::Setup {
            host: Some(host),
            print,
            ..
        } => return register_host(*host, *print),
        Cmd::Setup {
            browser,
            user_data_dir,
            uninstall,
            ..
        } => {
            let opts = setup::Options {
                browser: *browser,
                user_data_dir: user_data_dir.clone(),
            };
            return run_setup(&paths, &opts, *uninstall);
        }
        Cmd::Run(o) => return crate::run::cli(&paths, o.args(), cli.json).await,
        Cmd::Bench { file, out } => return crate::bench::cli(&paths, file, out, cli.json).await,
        _ => {}
    }
    let mut api_cmd = cmd
        .to_command()?
        .ok_or_else(|| anyhow!("not a daemon command"))?;
    // Refs come from this CLI's last snapshot; the daemon refuses them once anyone snapshots
    // again (or the page navigates).
    let seen = paths.snapshot_generation();
    if let Command::Act {
        step, generation, ..
    } = &mut api_cmd
        && matches!(step.target(), Some(Target::Ref(_)))
    {
        *generation = std::fs::read_to_string(&seen)
            .ok()
            .and_then(|s| s.trim().parse().ok());
    }
    let mut client = Client::connect_or_spawn(&paths).await?;
    let reveals = matches!(&api_cmd, Command::Act { step, .. } if reveals(step));
    let resp = client.call(api_cmd).await?;
    // A form listing gives refs too.
    if let (Cmd::Snapshot { .. } | Cmd::Form { .. }, Some(d)) = (&cmd, resp.data.as_ref()) {
        remember_snapshot(
            &paths,
            d,
            matches!(
                cmd,
                Cmd::Snapshot {
                    interactive: true,
                    compact: false,
                    selector: None,
                    depth: None
                }
            ),
        )?;
    }
    let code = print_response(&cmd, &resp, cli.json)?;
    if reveals && resp.success && !cli.json {
        print_change(&paths, &mut client).await;
    }
    Ok(code)
}

/// Actions that can open or close parts of the page (a menu, a panel, suggestions).
fn reveals(step: &Action) -> bool {
    matches!(
        step,
        Action::Click { .. }
            | Action::Type { .. }
            | Action::Select { .. }
            | Action::Check { .. }
            | Action::Press { .. }
    )
}

/// Saves a snapshot's generation (its refs stay valid until the next one) and, for a
/// whole-page interactive one, its text for the next action's change summary.
fn remember_snapshot(paths: &Paths, d: &Value, whole: bool) -> Result<()> {
    if let Some(g) = d["generation"].as_u64() {
        std::fs::write(paths.snapshot_generation(), format!("{g}\n"))?;
    }
    match d["text"].as_str().filter(|_| whole) {
        Some(t) => std::fs::write(paths.snapshot_text(), t)?,
        None => {
            let _ = std::fs::remove_file(paths.snapshot_text());
        }
    }
    Ok(())
}

/// A fenced snapshot without its fence, whose boundary differs every time.
fn unfenced(text: &str) -> String {
    text.lines()
        .filter(|l| !l.starts_with("<<<") && !l.starts_with("The text between these markers"))
        .map(|l| format!("{l}\n"))
        .collect()
}

/// After an action that can open things: snapshots again and prints what changed against the last
/// interactive snapshot (what an unnamed button opened, or that a click changed nothing).
/// Best effort; silent without a saved snapshot.
async fn print_change(paths: &Paths, client: &mut Client) {
    let Ok(before) = std::fs::read_to_string(paths.snapshot_text()) else {
        return;
    };
    let opts = SnapshotOpts {
        interactive: true,
        ..SnapshotOpts::default()
    };
    let Ok(resp) = client.call(Command::Snapshot { opts }).await else {
        return;
    };
    let Some(d) = resp.data.as_ref().filter(|_| resp.success) else {
        return;
    };
    if remember_snapshot(paths, d, true).is_err() {
        return;
    }
    let after = d["text"].as_str().unwrap_or_default();
    let diff = bagent_page::diff_snapshots(&unfenced(&before), &unfenced(after));
    if !diff.changed() {
        println!("no visible change");
    } else if diff.summary.is_empty() {
        println!(
            "changed: {} lines (snapshot to see them)",
            diff.additions + diff.removals
        );
    } else {
        // Control names come from the page: fenced like the snapshot itself.
        let url = d["url"].as_str().unwrap_or_default();
        let line = format!("changed: {}", diff.summary);
        println!("{}", bagent_guard::wrap_untrusted(url, &line));
    }
}

/// Runs (or prints) the host's own command that adds `<exe> mcp` as `druzhe` for the user.
fn register_host(host: Host, print: bool) -> Result<i32> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let argv = setup::host_add_command(host, &exe, setup::MCP_NAME);
    let line = setup::shell_line(&argv);
    if print {
        println!("{line}");
        return Ok(0);
    }
    println!("running: {line}");
    let status = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .status()
        .with_context(|| format!("run {} (is it installed and on PATH?)", argv[0]))?;
    if status.success() {
        println!("{}", setup::old_name_note(host));
    }
    Ok(status.code().unwrap_or(1))
}

fn run_setup(paths: &Paths, opts: &setup::Options, uninstall: bool) -> Result<i32> {
    let home = std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?;
    let home = std::path::Path::new(&home);
    if uninstall {
        let removed = setup::uninstall(home, &paths.data_dir, opts)?;
        if removed.is_empty() {
            println!("nothing to remove");
        }
        for p in removed {
            println!("removed {}", p.display());
        }
        return Ok(0);
    }
    for p in install_native_host(home, paths, opts)? {
        println!("wrote {}", p.display());
    }
    println!(
        "\nNext: load the Druzhe extension in Chrome (chrome://extensions, Developer mode, \
         Load unpacked: extension/dist), then run `druzhe ui`. Its popup shows Connected."
    );
    Ok(0)
}

/// Writes the native host wrapper and manifests for the running binary.
pub(crate) fn install_native_host(
    home: &std::path::Path,
    paths: &Paths,
    opts: &setup::Options,
) -> Result<Vec<PathBuf>> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let mut exports = setup::EXPORTED_VARS
        .iter()
        .filter_map(|k| {
            let v = std::env::var_os(k).filter(|v| !v.is_empty())?;
            let v = std::path::absolute(v).ok()?;
            Some((k.to_string(), v.to_string_lossy().into_owned()))
        })
        .collect::<Vec<_>>();
    if let Some(id) = setup::store_id()? {
        exports.push((setup::STORE_ID_VAR.to_string(), id));
    }
    setup::install(home, &paths.data_dir, &exe, &exports, opts)
}

/// `druzhe connect`: the native host, then each installed agent: after a y/N, or all of
/// them with `--yes` (the Welcome page's path, `agents::connect`).
fn connect(paths: &Paths, print: bool, yes: bool) -> Result<i32> {
    let env = crate::agents::Env::from_process()?;
    println!("Native messaging host (lets the Druzhe extension reach this binary):");
    if print {
        println!(
            "{} setup",
            setup::shell_line(&[env.exe.to_string_lossy().into_owned()])
        );
    } else {
        match install_native_host(&env.home, paths, &setup::Options::default()) {
            Ok(written) => written
                .iter()
                .for_each(|p| println!("  wrote {}", p.display())),
            // The hosts can still use Druzhe with its own Chrome.
            Err(e) => println!("  not installed: {e:#}"),
        }
    }
    println!("\nMCP server and Druzhe skill, per agent:");
    let mut outcomes = Vec::new();
    if yes {
        let kinds: Vec<_> = crate::agents::KINDS.into_iter().collect();
        outcomes = crate::agents::connect(&env, &kinds, &mut |a: &[String]| env.run(a));
    } else {
        let hosts: Vec<_> = setup::HOSTS
            .iter()
            .map(|&h| (h, setup::on_path(h.program(), &env.path)))
            .collect();
        setup::connect_hosts(
            &hosts,
            &env.exe,
            print,
            std::io::stdin().lock(),
            std::io::stdout(),
            |argv| {
                // A yes connects that host the same way `--yes` does, skill included.
                let kind = crate::agents::Kind::parse(&argv[0])
                    .ok_or_else(|| anyhow!("unknown host {}", argv[0]))?;
                let o = crate::agents::connect(&env, &[kind], &mut |a: &[String]| env.run(a));
                let ok = o.iter().all(crate::agents::Outcome::ok);
                outcomes.extend(o);
                Ok(ok)
            },
        )?;
    }
    record_agent_steps(paths, &outcomes);
    let mut code = 0;
    for o in &outcomes {
        if o.not_found {
            println!("{}: not installed, skipped", o.label);
            continue;
        }
        let part = |name: &str, v: Option<&str>| v.map(|v| format!("{name} {v}"));
        let parts: Vec<_> = [part("MCP", o.mcp), part("skill", o.skill)]
            .into_iter()
            .flatten()
            .collect();
        println!("{}: {}", o.label, parts.join(", "));
        for s in &o.steps {
            match &s.error {
                Some(e) => {
                    println!("  {} failed: {e}", s.what);
                    code = 1;
                }
                None => println!("  {}: {}", s.what, s.detail),
            }
        }
    }
    if !print {
        match setup::store_url().ok().flatten() {
            Some(url) => println!("\nNext: add the Druzhe extension to Chrome:\n  {url}"),
            None => println!("\nNext: load the Druzhe extension in Chrome."),
        }
        println!("Then ask your agent to use Druzhe (or run `druzhe ui` for the dashboard).");
    }
    Ok(code)
}

/// Notes each change to the agents' configs in the audit log. Best effort.
pub(crate) fn record_agent_steps(paths: &Paths, outcomes: &[crate::agents::Outcome]) {
    let lines = crate::agents::audit_lines(outcomes);
    if lines.is_empty() {
        return;
    }
    let r = bagent_guard::AuditLog::open(&paths.audit_log())
        .and_then(|log| lines.iter().try_for_each(|t| log.record_timing(t)));
    if let Err(e) = r {
        eprintln!("audit log not written: {e:#}");
    }
}

fn ok_data(resp: &Response) -> Result<Value> {
    if resp.success {
        Ok(resp.data.clone().unwrap_or(Value::Null))
    } else {
        bail!("{}", resp.error.as_deref().unwrap_or("request failed"))
    }
}

/// One line per tab: `*` marks the current one, then its owner and whether the agent may
/// use it.
fn print_tabs(tabs: &Value, current: Option<&str>) {
    for t in tabs.as_array().into_iter().flatten() {
        println!("{}", tab_line(t, current));
    }
}

fn tab_line(t: &Value, current: Option<&str>) -> String {
    let id = t["id"].as_str().unwrap_or_default();
    let mark = if Some(id) == current || t["current"] == true {
        '*'
    } else {
        ' '
    };
    let owner = t["owner"].as_str().unwrap_or("-");
    let allowed = if t["allowed"] == true { "allowed" } else { "-" };
    format!(
        "{mark} {id}  {owner:<5} {allowed:<7}  {}  {}",
        t["title"].as_str().unwrap_or_default(),
        t["url"].as_str().unwrap_or_default()
    )
}

/// One line per remembered button: its key, then what it did and the user's choice.
fn print_learned(list: &Value) {
    let rows = list.as_array().map(Vec::as_slice).unwrap_or_default();
    if rows.is_empty() {
        println!("nothing learned yet");
    }
    for l in rows {
        let did = match (l["kind"].as_str(), l["last"].as_str()) {
            (Some("commits"), Some(last)) => format!("sent {last}"),
            (Some("ui_only"), _) => "only changes the page".into(),
            _ => "not seen yet".into(),
        };
        let choice = match l["user"].as_str() {
            Some("allow") => "always allow",
            Some("ask") => "always ask",
            _ => "learned",
        };
        println!(
            "{}\n    {did}; seen {}x; {choice}",
            l["key"].as_str().unwrap_or_default(),
            l["seen"]
        );
    }
}

fn print_response(cmd: &Cmd, resp: &Response, json: bool) -> Result<i32> {
    if json {
        println!("{}", serde_json::to_string(resp)?);
        return Ok(if resp.success { 0 } else { 1 });
    }
    let d = ok_data(resp)?;
    match cmd {
        Cmd::Snapshot { .. } | Cmd::Form { .. } | Cmd::Read { .. } => {
            if let Some(h) = d["hint"].as_str() {
                eprintln!("warning: {h}");
            }
            println!("{}", d["text"].as_str().unwrap_or_default());
        }
        Cmd::Attach { .. } => {
            println!("attached via {}", d["transport"].as_str().unwrap_or("?"));
            print_tabs(&d["tabs"], d["tab"]["id"].as_str());
        }
        Cmd::Tabs => print_tabs(&d["tabs"], None),
        Cmd::Extension {
            cmd: ExtensionCmd::Reload,
        } => {
            if d["connected"] == true {
                println!("extension reloaded and connected");
            } else {
                println!("extension reloaded; it has not linked again yet");
                return Ok(1);
            }
        }
        Cmd::Tab {
            cmd: TabCmd::Open { .. } | TabCmd::Switch { .. },
        } => println!(
            "current tab {}  {}",
            d["tab"]["id"].as_str().unwrap_or("?"),
            d["tab"]["url"].as_str().unwrap_or_default()
        ),
        Cmd::Tab {
            cmd: TabCmd::Close { .. },
        } => println!("closed tab {}", d["closed"].as_str().unwrap_or("?")),
        Cmd::Flow { cmd: FlowCmd::List } => {
            for f in d["flows"].as_array().into_iter().flatten() {
                println!(
                    "{}  v{}  {} steps  vars: {}",
                    f["name"].as_str().unwrap_or_default(),
                    f["version"],
                    f["steps"],
                    f["vars"]
                );
            }
        }
        Cmd::Learned {
            cmd: LearnedCmd::List,
        } => print_learned(&d["learned"]),
        Cmd::Learned {
            cmd: LearnedCmd::Forget { key },
        } => println!("forgot {key}"),
        Cmd::Flow {
            cmd: FlowCmd::Export { out, .. },
        } => {
            let json = d["json"].as_str().unwrap_or_default();
            match out {
                Some(p) => std::fs::write(p, json).with_context(|| format!("{}", p.display()))?,
                None => println!("{json}"),
            }
        }
        Cmd::Flow {
            cmd: FlowCmd::Run { .. },
        } => {
            println!("{}", serde_json::to_string_pretty(&d)?);
            return Ok(if d["ok"] == true { 0 } else { 1 });
        }
        _ => println!("{}", serde_json::to_string_pretty(&d)?),
    }
    Ok(0)
}

#[cfg(test)]
mod tests {

    #[test]
    fn wait_takes_text_and_url() {
        assert!(matches!(
            parse_wait("text=Start Draft").unwrap(),
            WaitCond::Until(Postcondition::TextContains { text, .. }) if text == "Start Draft"
        ));
        assert!(matches!(
            parse_wait("url=*/mobile/*").unwrap(),
            WaitCond::Until(Postcondition::UrlMatches(u)) if u == "*/mobile/*"
        ));
        assert!(parse_wait("soon").is_err());
    }

    #[test]
    fn text_and_xpath_targets_become_xpath_locators() {
        let xp = |s: &str| match parse_target(s) {
            Target::Locator(l) => l.xpath.unwrap_or_default(),
            t => panic!("{t:?}"),
        };
        assert_eq!(
            xp("text=[IMAGE HERE: a.png]"),
            "//*[contains(normalize-space(.), '[IMAGE HERE: a.png]') and \
             not(*[contains(normalize-space(.), '[IMAGE HERE: a.png]')])]"
        );
        assert_eq!(xp("//p[2]"), "//p[2]");
        assert_eq!(xp("xpath=(//p)[2]"), "(//p)[2]");
        assert_eq!(xpath_string("it's"), "\"it's\"");
        assert_eq!(xpath_string("it's \"x\""), "concat('it', \"'\", 's \"x\"')");
        assert!(
            matches!(parse_target("#id"), Target::Locator(l) if l.css.as_deref() == Some("#id"))
        );
    }

    #[test]
    fn unfenced_drops_the_random_fence() {
        let a = bagent_guard::wrap_untrusted("https://a.test/", "- button \"Go\" [ref=e1]");
        let b = bagent_guard::wrap_untrusted("https://a.test/", "- button \"Go\" [ref=e1]");
        assert_ne!(a, b);
        assert_eq!(unfenced(&a), unfenced(&b));
        assert_eq!(unfenced(&a), "- button \"Go\" [ref=e1]\n");
    }

    #[test]
    fn only_actions_that_can_open_things_get_a_change_summary() {
        let Command::Act { step, .. } = cmd(&["act", "click", "@e3"]) else {
            panic!()
        };
        assert!(reveals(&step));
        let Command::Act { step, .. } = cmd(&["act", "press", "/"]) else {
            panic!()
        };
        assert!(reveals(&step));
        let Command::Act { step, .. } = cmd(&["act", "wait", "250"]) else {
            panic!()
        };
        assert!(!reveals(&step));
    }

    use super::*;

    #[test]
    fn a_bare_command_opens_the_dashboard_only_from_a_terminal() {
        assert!(Cli::try_parse_from(["druzhe"]).unwrap().cmd.is_none());
        assert!(matches!(
            bare_command(true, false),
            Cmd::Ui {
                port: 0,
                no_open: false
            }
        ));
        assert!(matches!(bare_command(false, false), Cmd::Mcp));
        assert!(matches!(bare_command(true, true), Cmd::Mcp), "DRUZHE_NO_UI");
        let Cmd::Connect { yes, print } = parse(&["connect", "--yes"]) else {
            panic!()
        };
        assert!(yes && !print);
        assert!(Cli::try_parse_from(["druzhe", "connect", "-y", "--print"]).is_err());
    }

    fn parse(args: &[&str]) -> Cmd {
        let mut v = vec!["bagent"];
        v.extend_from_slice(args);
        Cli::try_parse_from(v).unwrap().cmd.unwrap()
    }

    fn cmd(args: &[&str]) -> Command {
        parse(args).to_command().unwrap().unwrap()
    }

    #[test]
    fn act_click_ref() {
        assert_eq!(
            cmd(&["act", "click", "@e3"]),
            Command::Act {
                step: Action::Click {
                    target: Ref(3).into()
                },
                allow: vec![],
                generation: None,
            }
        );
    }

    #[test]
    fn act_targets_fall_back_to_css() {
        let Command::Act { step, allow, .. } =
            cmd(&["act", "fill", "#email", "a@b.c", "--allow", "x.test,y.test"])
        else {
            panic!()
        };
        assert_eq!(
            step,
            Action::Fill {
                target: Locator::css("#email").into(),
                value: "a@b.c".into()
            }
        );
        assert_eq!(allow, ["x.test", "y.test"]);
    }

    #[test]
    fn act_scroll_and_wait() {
        assert_eq!(
            cmd(&["act", "scroll", "--dy", "-200"]),
            Command::Act {
                step: Action::Scroll {
                    target: None,
                    dx: 0,
                    dy: -200
                },
                allow: vec![],
                generation: None,
            }
        );
        let Command::Act { step, .. } = cmd(&["act", "wait", "250"]) else {
            panic!()
        };
        assert_eq!(
            step,
            Action::Wait {
                cond: WaitCond::Ms(250)
            }
        );
        assert!(parse(&["act", "wait", "soon"]).to_command().is_err());
    }

    #[test]
    fn act_upload_paths_are_absolute() {
        let Command::Act { step, .. } = cmd(&["act", "upload", "@e1", "Cargo.toml"]) else {
            panic!()
        };
        let Action::Upload { paths, .. } = step else {
            panic!()
        };
        assert!(paths[0].starts_with('/') && paths[0].ends_with("Cargo.toml"));
    }

    #[test]
    fn flow_run_vars() {
        let c = cmd(&["flow", "run", "apply", "--var", "q=a=b", "--var", "n=1"]);
        let Command::FlowRun { name, vars, .. } = c else {
            panic!()
        };
        assert_eq!(name, "apply");
        assert_eq!(vars["q"], "a=b");
        assert_eq!(vars["n"], "1");
        assert!(Cli::try_parse_from(["bagent", "flow", "run", "x", "--var", "nokey"]).is_err());
    }

    #[test]
    fn snapshot_flags() {
        assert_eq!(
            cmd(&["snapshot", "-i", "-s", "form", "-d", "3"]),
            Command::Snapshot {
                opts: SnapshotOpts {
                    interactive: true,
                    compact: false,
                    scope: Some("form".into()),
                    depth: Some(3),
                    form: false,
                }
            }
        );
    }

    #[test]
    fn form_is_a_form_snapshot() {
        assert_eq!(
            cmd(&["form", "-s", "#apply"]),
            Command::Snapshot {
                opts: SnapshotOpts {
                    form: true,
                    scope: Some("#apply".into()),
                    ..SnapshotOpts::default()
                }
            }
        );
    }

    #[test]
    fn setup_host_parses() {
        let Cmd::Setup { host, print, .. } = parse(&["setup", "--host", "codex", "--print"]) else {
            panic!()
        };
        assert_eq!((host, print), (Some(Host::Codex), true));
        let mut v = vec!["bagent", "setup", "--print"];
        assert!(Cli::try_parse_from(&v).is_err(), "--print needs --host");
        v = vec!["bagent", "setup", "--host", "claude", "--uninstall"];
        assert!(Cli::try_parse_from(&v).is_err());
    }

    #[test]
    fn tab_subcommands() {
        assert_eq!(
            cmd(&["tab", "open", "https://a.test/"]),
            Command::TabOpen {
                url: "https://a.test/".into(),
                new: false,
                name: None,
                keep: false,
            }
        );
        assert_eq!(
            cmd(&[
                "tab",
                "open",
                "https://a.test/",
                "--new",
                "--name",
                "mail",
                "--keep"
            ]),
            Command::TabOpen {
                url: "https://a.test/".into(),
                new: true,
                name: Some("mail".into()),
                keep: true,
            }
        );
        assert_eq!(
            cmd(&["tab", "close"]),
            Command::TabClose {
                tab_id: String::new()
            }
        );
        assert_eq!(
            cmd(&["tab", "rename", "7", "mail"]),
            Command::TabRename {
                tab_id: "7".into(),
                name: Some("mail".into()),
            }
        );
        assert_eq!(
            cmd(&["tab", "switch", "7"]),
            Command::TabSwitch { tab_id: "7".into() }
        );
        assert_eq!(
            cmd(&["tab", "close", "7"]),
            Command::TabClose { tab_id: "7".into() }
        );
        assert_eq!(cmd(&["extension", "reload"]), Command::ExtensionReload);
    }

    #[test]
    fn tabs_show_owner_and_current() {
        let t = serde_json::json!({"id": "7", "title": "T", "url": "https://a.test/",
                                   "owner": "agent", "allowed": true, "current": true});
        assert_eq!(tab_line(&t, None), "* 7  agent allowed  T  https://a.test/");
        let t = serde_json::json!({"id": "8", "title": "U", "url": "https://u.test/",
                                   "allowed": false, "current": false});
        assert_eq!(tab_line(&t, None), "  8  -     -        U  https://u.test/");
    }

    #[test]
    fn read_target() {
        assert_eq!(
            cmd(&["read", "@e2"]),
            Command::Read {
                target: Some(Ref(2).into())
            }
        );
        assert_eq!(cmd(&["read"]), Command::Read { target: None });
    }

    #[test]
    fn local_commands_skip_the_daemon() {
        assert!(parse(&["config", "path"]).to_command().unwrap().is_none());
        assert!(parse(&["daemon"]).to_command().unwrap().is_none());
    }

    #[test]
    fn run_flags() {
        let Cmd::Run(opts) = parse(&[
            "run",
            "fill the form",
            "--flow",
            "f",
            "--var",
            "k=v",
            "--allow",
            "a.test",
            "--allow",
            "b.test",
            "--tier-top",
            "anthropic/claude-opus-5-5",
            "--no-overlay",
            "--record",
        ]) else {
            panic!()
        };
        assert!(opts.record);
        let args = opts.args();
        assert_eq!(args.task, "fill the form");
        assert_eq!(args.flow.as_deref(), Some("f"));
        assert_eq!(args.vars["k"], "v");
        assert_eq!(args.allow, ["a.test", "b.test"]);
        assert_eq!(args.tier_top.as_deref(), Some("anthropic/claude-opus-5-5"));
        assert!(args.no_overlay);
        assert!(parse(&["run", "x"]).to_command().unwrap().is_none());
    }

    #[test]
    fn bench_and_setup() {
        let Cmd::Bench { file, out } = parse(&["bench", "tasks.toml"]) else {
            panic!()
        };
        assert_eq!((file, out), ("tasks.toml".into(), "docs/bench".into()));
        let Cmd::Setup {
            browser,
            user_data_dir,
            uninstall,
            ..
        } = parse(&[
            "setup",
            "--browser",
            "chrome-for-testing",
            "--user-data-dir",
            "/p",
        ])
        else {
            panic!()
        };
        assert_eq!(browser, Some(BrowserKind::ChromeForTesting));
        assert_eq!(user_data_dir, Some("/p".into()));
        assert!(!uninstall);
        assert!(
            parse(&["setup", "--uninstall"])
                .to_command()
                .unwrap()
                .is_none()
        );
        assert!(Cli::try_parse_from(["bagent", "pair"]).is_err());
        assert!(Cli::try_parse_from(["bagent", "unpair"]).is_err());
    }

    #[test]
    fn cli_definition_is_valid() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
