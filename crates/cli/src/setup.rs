//! `druzhe setup`: registers `bagent` as Chrome's native messaging host for the extension.
//! It writes a wrapper script into the data dir and `com.druzhe.bridge.json` (pointing at it)
//! into each browser's `NativeMessagingHosts` dir. macOS and Linux only. `druzhe connect`
//! does that and registers the MCP server with each installed host app, asking for each.

use std::io::{BufRead, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::json;

/// The native host name the extension connects to.
pub const HOST_NAME: &str = "com.druzhe.bridge";
/// The extension's id, pinned by the `"key"` in its manifest.
pub const EXTENSION_ID: &str = "llhfaccpifdocjgmhfhknfocfcjblnch";
/// Environment the wrapper passes on, so an isolated setup (e2e, demos) stays isolated.
pub const EXPORTED_VARS: [&str; 3] = ["BAGENT_CONFIG_DIR", "BAGENT_DATA_DIR", "BAGENT_RUNTIME_DIR"];

/// Names the Chrome Web Store build's id, which differs from the unpacked one (the store signs
/// with its own key). Read at run time, else at build time, else `STORE_ID`. The wrapper passes
/// it on, so the bridge accepts what setup allowed.
pub const STORE_ID_VAR: &str = "DRUZHE_STORE_EXTENSION_ID";

/// The id the Chrome Web Store assigned to the published extension.
pub const STORE_ID: &str = "oemdeijodppippofjpfebpjdbomgocln";

/// The extension's Chrome Web Store page, where "Add to Chrome" installs it.
pub fn store_url() -> Result<Option<String>> {
    Ok(store_id()?.map(|id| format!("https://chromewebstore.google.com/detail/{id}")))
}

/// The Web Store build's id: the override if set, else the published one.
pub fn store_id() -> Result<Option<String>> {
    let id = std::env::var(STORE_ID_VAR)
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| option_env!("DRUZHE_STORE_EXTENSION_ID").map(String::from))
        .or_else(|| Some(STORE_ID.to_string()));
    match id {
        Some(id) if !is_extension_id(&id) => {
            bail!("{STORE_ID_VAR}={id:?} is not an extension id (32 letters a-p)")
        }
        id => Ok(id),
    }
}

fn is_extension_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

/// `chrome-extension://<id>/` for the unpacked build and, when known, the store build, as
/// Chrome passes it to the host and lists it in the manifest.
pub fn origins(store: Option<&str>) -> Vec<String> {
    std::iter::once(EXTENSION_ID)
        .chain(store)
        .map(|id| format!("chrome-extension://{id}/"))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum BrowserKind {
    Chrome,
    ChromeForTesting,
    Chromium,
    Brave,
}

const BROWSERS: [BrowserKind; 4] = [
    BrowserKind::Chrome,
    BrowserKind::ChromeForTesting,
    BrowserKind::Chromium,
    BrowserKind::Brave,
];

impl BrowserKind {
    /// The browser's base config dir under `home`; its `NativeMessagingHosts` lives inside.
    fn base_dir(self, home: &Path) -> PathBuf {
        if cfg!(target_os = "macos") {
            let support = home.join("Library/Application Support");
            support.join(match self {
                Self::Chrome => "Google/Chrome",
                Self::ChromeForTesting => "Google/Chrome for Testing",
                Self::Chromium => "Chromium",
                Self::Brave => "BraveSoftware/Brave-Browser",
            })
        } else {
            home.join(".config").join(match self {
                Self::Chrome => "google-chrome",
                Self::ChromeForTesting => "google-chrome-for-testing",
                Self::Chromium => "chromium",
                Self::Brave => "BraveSoftware/Brave-Browser",
            })
        }
    }
}

/// An MCP host app that `setup --host` and `connect` register the MCP server with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Host {
    Claude,
    Codex,
    Gemini,
    /// Google Antigravity's CLI.
    Agy,
}

pub const HOSTS: [Host; 4] = [Host::Claude, Host::Codex, Host::Gemini, Host::Agy];

/// The MCP server name `druzhe connect` and `setup --host` register.
pub const MCP_NAME: &str = "druzhe";
/// The name `setup --host` registered before; an entry under it would list the server twice.
pub const OLD_MCP_NAME: &str = "bagent";

impl Host {
    /// Its command on PATH.
    pub fn program(self) -> &'static str {
        match self {
            Host::Claude => "claude",
            Host::Codex => "codex",
            Host::Gemini => "gemini",
            Host::Agy => "agy",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Host::Claude => "Claude Code",
            Host::Codex => "Codex",
            Host::Gemini => "Gemini CLI",
            Host::Agy => "Antigravity (agy)",
        }
    }
}

/// The host's own command that adds `<exe> mcp` as the user-wide MCP server `name`.
pub fn host_add_command(host: Host, exe: &Path, name: &str) -> Vec<String> {
    let exe = exe.to_string_lossy();
    let argv: &[&str] = match host {
        Host::Claude => &[
            "claude", "mcp", "add", "--scope", "user", name, "--", &exe, "mcp",
        ],
        // Codex and agy keep one user-wide config.
        Host::Codex => &["codex", "mcp", "add", name, "--", &exe, "mcp"],
        Host::Gemini => &["gemini", "mcp", "add", "--scope", "user", name, &exe, "mcp"],
        Host::Agy => &["agy", "mcp", "add", name, "--", &exe, "mcp"],
    };
    argv.iter().map(|s| s.to_string()).collect()
}

/// The host's own command that removes the user-wide MCP server `name`.
pub fn host_remove_command(host: Host, name: &str) -> Vec<String> {
    let argv: &[&str] = match host {
        Host::Claude => &["claude", "mcp", "remove", "--scope", "user", name],
        Host::Codex => &["codex", "mcp", "remove", name],
        Host::Gemini => &["gemini", "mcp", "remove", "--scope", "user", name],
        Host::Agy => &["agy", "mcp", "remove", name],
    };
    argv.iter().map(|s| s.to_string()).collect()
}

/// Tells the user how to drop an entry under the old name. Their config is theirs: it is
/// never edited for them.
pub fn old_name_note(host: Host) -> String {
    format!(
        "If {} still lists `{OLD_MCP_NAME}` (registered by an older setup), remove it so Druzhe \
         is not listed twice:\n  {}",
        host.label(),
        shell_line(&host_remove_command(host, OLD_MCP_NAME))
    )
}

/// True when `program` is an executable file in one of `path`'s dirs.
pub fn on_path(program: &str, path: &std::ffi::OsStr) -> bool {
    std::env::split_paths(path).any(|d| {
        std::fs::metadata(d.join(program))
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// What `connect` did with one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registered {
    NotInstalled,
    Printed,
    Skipped,
    Done,
    Failed(String),
}

/// Registers the MCP server with each of `installed` hosts, asking `y/N` on `out` and reading
/// the answer from `input` for each (only `y`/`yes` registers; end of input skips). With
/// `print`, writes each command and runs nothing. `run` runs a command, true on success.
pub fn connect_hosts<R: BufRead, W: Write>(
    installed: &[(Host, bool)],
    exe: &Path,
    print: bool,
    mut input: R,
    mut out: W,
    mut run: impl FnMut(&[String]) -> Result<bool>,
) -> Result<Vec<(Host, Registered)>> {
    let mut done = Vec::new();
    for &(host, present) in installed {
        let argv = host_add_command(host, exe, MCP_NAME);
        let line = shell_line(&argv);
        let r = if !present {
            writeln!(out, "{}: not installed, skipped", host.label())?;
            Registered::NotInstalled
        } else if print {
            writeln!(out, "{line}")?;
            Registered::Printed
        } else {
            write!(
                out,
                "Register Druzhe with {}?\n  {line}\n[y/N] ",
                host.label()
            )?;
            out.flush()?;
            let mut answer = String::new();
            input.read_line(&mut answer)?;
            if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                writeln!(out, "skipped")?;
                Registered::Skipped
            } else {
                match run(&argv) {
                    Ok(true) => Registered::Done,
                    Ok(false) => Registered::Failed(format!("`{line}` failed")),
                    Err(e) => Registered::Failed(format!("{e:#}")),
                }
            }
        };
        done.push((host, r));
    }
    Ok(done)
}

/// `argv` as one line to paste into a shell.
pub fn shell_line(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            let plain = a
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./=:@".contains(c));
            if plain { a.clone() } else { sh_quote(a) }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Only this browser; default: every one installed.
    pub browser: Option<BrowserKind>,
    /// A custom profile (Chrome for Testing in e2e): `<dir>/NativeMessagingHosts` only.
    pub user_data_dir: Option<PathBuf>,
}

fn wrapper_path(data_dir: &Path) -> PathBuf {
    data_dir.join("native-host.sh")
}

/// The `NativeMessagingHosts` dirs to write: the `--user-data-dir` one, else those of the
/// chosen or installed browsers.
fn host_dirs(home: &Path, opts: &Options) -> Result<Vec<PathBuf>> {
    if let Some(dir) = &opts.user_data_dir {
        return Ok(vec![dir.join("NativeMessagingHosts")]);
    }
    if let Some(b) = opts.browser {
        let base = b.base_dir(home);
        if !base.is_dir() {
            bail!(
                "{b:?} not found at {}; start it once, or pass --user-data-dir",
                base.display()
            );
        }
        return Ok(vec![base.join("NativeMessagingHosts")]);
    }
    let dirs: Vec<PathBuf> = BROWSERS
        .iter()
        .map(|b| b.base_dir(home))
        .filter(|d| d.is_dir())
        .map(|d| d.join("NativeMessagingHosts"))
        .collect();
    if dirs.is_empty() {
        bail!(
            "no Chrome, Chromium or Brave profile found under {}; pass --user-data-dir",
            home.display()
        );
    }
    Ok(dirs)
}

/// True when any known browser has our host manifest.
pub fn host_installed() -> bool {
    std::env::var_os("HOME").is_some_and(|h| host_installed_in(Path::new(&h)))
}

pub fn host_installed_in(home: &Path) -> bool {
    BROWSERS.iter().any(|b| {
        b.base_dir(home)
            .join("NativeMessagingHosts")
            .join(format!("{HOST_NAME}.json"))
            .is_file()
    })
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn wrapper_script(exe: &Path, exports: &[(String, String)]) -> String {
    let mut out = String::from(
        "#!/bin/sh\n# Written by `druzhe setup`: Chrome starts this as the native messaging host.\n",
    );
    for (k, v) in exports {
        out.push_str(&format!("export {k}={}\n", sh_quote(v)));
    }
    out.push_str(&format!(
        "exec {} \"$@\"\n",
        sh_quote(&exe.to_string_lossy())
    ));
    out
}

/// Writes the wrapper (running `exe` with `exports`) and the host manifests; returns every
/// file written. A `STORE_ID_VAR` export also allows the store build's origin.
pub fn install(
    home: &Path,
    data_dir: &Path,
    exe: &Path,
    exports: &[(String, String)],
    opts: &Options,
) -> Result<Vec<PathBuf>> {
    let dirs = host_dirs(home, opts)?;
    std::fs::create_dir_all(data_dir)?;
    let wrapper = wrapper_path(data_dir);
    std::fs::write(&wrapper, wrapper_script(exe, exports))
        .with_context(|| format!("write {}", wrapper.display()))?;
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))?;
    let manifest = json!({
        "name": HOST_NAME,
        "description": "Druzhe browser agent (bagent)",
        "path": wrapper,
        "type": "stdio",
        "allowed_origins": origins(
            exports
                .iter()
                .find(|(k, _)| k == STORE_ID_VAR)
                .map(|(_, v)| v.as_str())
        ),
    });
    let body = serde_json::to_string_pretty(&manifest)? + "\n";
    let mut written = vec![wrapper];
    for dir in dirs {
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        let path = dir.join(format!("{HOST_NAME}.json"));
        std::fs::write(&path, &body).with_context(|| format!("write {}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

/// Removes the host manifests (every known browser's, or the chosen one) and, unless a single
/// browser was chosen, the wrapper; returns what it removed.
pub fn uninstall(home: &Path, data_dir: &Path, opts: &Options) -> Result<Vec<PathBuf>> {
    let mut candidates: Vec<PathBuf> = match (&opts.user_data_dir, opts.browser) {
        (Some(d), _) => vec![d.join("NativeMessagingHosts")],
        (None, Some(b)) => vec![b.base_dir(home).join("NativeMessagingHosts")],
        (None, None) => BROWSERS
            .iter()
            .map(|b| b.base_dir(home).join("NativeMessagingHosts"))
            .collect(),
    }
    .into_iter()
    .map(|d| d.join(format!("{HOST_NAME}.json")))
    .collect();
    if opts.browser.is_none() && opts.user_data_dir.is_none() {
        candidates.push(wrapper_path(data_dir));
    }
    let mut removed = Vec::new();
    for p in candidates {
        match std::fs::remove_file(&p) {
            Ok(()) => removed.push(p),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("remove {}", p.display())),
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::temp_dir;
    use serde_json::Value;

    fn read_json(p: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn writes_manifests_for_installed_browsers_only() {
        let home = temp_dir("setup-home");
        let data = home.join("data");
        let chrome = BrowserKind::Chrome.base_dir(&home);
        let brave = BrowserKind::Brave.base_dir(&home);
        std::fs::create_dir_all(&chrome).unwrap();
        std::fs::create_dir_all(&brave).unwrap();
        assert!(!host_installed_in(&home));

        let exe = Path::new("/opt/bagent's/bin/bagent");
        let exports = vec![("BAGENT_DATA_DIR".to_string(), "/tmp/e2e data".to_string())];
        let written = install(&home, &data, exe, &exports, &Options::default()).unwrap();
        assert_eq!(written.len(), 3, "{written:?}");

        let wrapper = data.join("native-host.sh");
        assert_eq!(written[0], wrapper);
        let script = std::fs::read_to_string(&wrapper).unwrap();
        assert!(script.starts_with("#!/bin/sh\n"), "{script}");
        assert!(
            script.contains("export BAGENT_DATA_DIR='/tmp/e2e data'\n"),
            "{script}"
        );
        assert!(
            script.contains(r#"exec '/opt/bagent'\''s/bin/bagent' "$@""#),
            "{script}"
        );
        let mode = std::fs::metadata(&wrapper).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);

        for base in [&chrome, &brave] {
            let m = read_json(&base.join("NativeMessagingHosts/com.druzhe.bridge.json"));
            assert_eq!(
                m,
                json!({
                    "name": "com.druzhe.bridge",
                    "description": "Druzhe browser agent (bagent)",
                    "path": wrapper,
                    "type": "stdio",
                    "allowed_origins": ["chrome-extension://llhfaccpifdocjgmhfhknfocfcjblnch/"],
                })
            );
        }
        assert!(!BrowserKind::Chromium.base_dir(&home).exists());
        assert!(host_installed_in(&home));

        let removed = uninstall(&home, &data, &Options::default()).unwrap();
        assert_eq!(removed.len(), 3, "{removed:?}");
        assert!(!host_installed_in(&home));
        assert!(!wrapper.exists());
    }

    #[test]
    fn the_published_store_id_is_an_extension_id() {
        assert!(is_extension_id(STORE_ID));
    }

    #[test]
    fn the_store_url_is_the_extensions_store_page() {
        let id = store_id().unwrap().unwrap();
        assert_eq!(
            store_url().unwrap().unwrap(),
            format!("https://chromewebstore.google.com/detail/{id}")
        );
    }

    #[test]
    fn a_store_id_is_allowed_next_to_the_unpacked_one_and_passed_to_the_bridge() {
        let home = temp_dir("setup-store");
        let data = home.join("data");
        let store = "abcdefghijklmnopabcdefghijklmnop";
        let exports = vec![(STORE_ID_VAR.to_string(), store.to_string())];
        let opts = Options {
            user_data_dir: Some(home.join("profile")),
            ..Options::default()
        };
        let written = install(&home, &data, Path::new("/bin/bagent"), &exports, &opts).unwrap();
        let m = read_json(&written[1]);
        assert_eq!(
            m["allowed_origins"],
            json!([
                "chrome-extension://llhfaccpifdocjgmhfhknfocfcjblnch/",
                "chrome-extension://abcdefghijklmnopabcdefghijklmnop/"
            ])
        );
        let script = std::fs::read_to_string(&written[0]).unwrap();
        assert!(
            script.contains(&format!("export {STORE_ID_VAR}='{store}'\n")),
            "{script}"
        );
        assert!(is_extension_id(store));
        assert!(!is_extension_id("abcdefghijklmnopabcdefghijklmnoz"));
    }

    #[test]
    fn user_data_dir_gets_its_own_hosts_dir() {
        let home = temp_dir("setup-udd");
        let profile = home.join("cft-profile");
        let opts = Options {
            user_data_dir: Some(profile.clone()),
            ..Options::default()
        };
        // No browser base dir is needed: the profile may not exist yet.
        let written = install(&home, &home.join("d"), Path::new("/b"), &[], &opts).unwrap();
        let manifest = profile.join("NativeMessagingHosts/com.druzhe.bridge.json");
        assert_eq!(written[1], manifest);
        assert_eq!(
            read_json(&manifest)["path"],
            json!(home.join("d/native-host.sh"))
        );
        let script = std::fs::read_to_string(home.join("d/native-host.sh")).unwrap();
        assert!(!script.contains("export"), "{script}");
        // Not a known browser dir.
        assert!(!host_installed_in(&home));
    }

    #[test]
    fn missing_browsers_are_errors() {
        let home = temp_dir("setup-none");
        let err = install(
            &home,
            &home.join("d"),
            Path::new("/b"),
            &[],
            &Options::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("--user-data-dir"), "{err}");
        let opts = Options {
            browser: Some(BrowserKind::Brave),
            ..Options::default()
        };
        assert!(install(&home, &home.join("d"), Path::new("/b"), &[], &opts).is_err());
    }

    #[test]
    fn host_commands_register_the_absolute_binary() {
        let exe = Path::new("/opt/my tools/druzhe");
        let line = |h| shell_line(&host_add_command(h, exe, MCP_NAME));
        assert_eq!(
            line(Host::Claude),
            "claude mcp add --scope user druzhe -- '/opt/my tools/druzhe' mcp"
        );
        assert_eq!(
            line(Host::Codex),
            "codex mcp add druzhe -- '/opt/my tools/druzhe' mcp"
        );
        assert_eq!(
            line(Host::Gemini),
            "gemini mcp add --scope user druzhe '/opt/my tools/druzhe' mcp"
        );
        assert_eq!(
            line(Host::Agy),
            "agy mcp add druzhe -- '/opt/my tools/druzhe' mcp"
        );
    }

    #[test]
    fn the_old_name_note_gives_each_host_its_remove_command() {
        let n = old_name_note(Host::Claude);
        assert!(
            n.ends_with("\n  claude mcp remove --scope user bagent"),
            "{n}"
        );
        assert_eq!(
            shell_line(&host_remove_command(Host::Codex, OLD_MCP_NAME)),
            "codex mcp remove bagent"
        );
        assert_eq!(
            shell_line(&host_remove_command(Host::Gemini, OLD_MCP_NAME)),
            "gemini mcp remove --scope user bagent"
        );
    }

    #[test]
    fn connect_asks_each_installed_host_and_runs_only_a_yes() {
        let hosts = [
            (Host::Claude, true),
            (Host::Codex, false),
            (Host::Gemini, true),
            (Host::Agy, true),
        ];
        let mut ran = Vec::new();
        let mut out = Vec::new();
        let done = connect_hosts(
            &hosts,
            Path::new("/b/druzhe"),
            false,
            std::io::Cursor::new("y\nno\n"),
            &mut out,
            |argv| {
                ran.push(argv[0].clone());
                Ok(true)
            },
        )
        .unwrap();
        assert_eq!(
            done,
            [
                (Host::Claude, Registered::Done),
                (Host::Codex, Registered::NotInstalled),
                (Host::Gemini, Registered::Skipped),
                // No answer left: skipped, never assumed.
                (Host::Agy, Registered::Skipped),
            ]
        );
        assert_eq!(ran, ["claude"]);
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("Register Druzhe with Claude Code?"), "{out}");
        assert!(out.contains("Codex: not installed, skipped"), "{out}");
    }

    #[test]
    fn connect_print_runs_nothing() {
        let mut out = Vec::new();
        let done = connect_hosts(
            &[(Host::Agy, true)],
            Path::new("/b/druzhe"),
            true,
            std::io::Cursor::new("y\n"),
            &mut out,
            |_| panic!("--print runs nothing"),
        )
        .unwrap();
        assert_eq!(done, [(Host::Agy, Registered::Printed)]);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "agy mcp add druzhe -- /b/druzhe mcp\n"
        );
    }

    #[test]
    fn finds_programs_on_path() {
        let dir = temp_dir("setup-path");
        let bin = dir.join("agy");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::write(dir.join("codex"), "").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::join_paths([Path::new("/nonexistent"), &dir]).unwrap();
        assert!(on_path("agy", &path));
        assert!(!on_path("codex", &path), "not executable");
        assert!(!on_path("claude", &path));
    }
}
