//! `bagent setup`: registers `bagent` as Chrome's native messaging host for the extension.
//! It writes a wrapper script into the data dir and `com.druzhe.bridge.json` (pointing at it)
//! into each browser's `NativeMessagingHosts` dir. macOS and Linux only.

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

/// `chrome-extension://<id>/`, as Chrome passes it to the host and lists it in the manifest.
pub fn origin() -> String {
    format!("chrome-extension://{EXTENSION_ID}/")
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

/// An MCP host app that `setup --host` registers bagent with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Host {
    Claude,
    Codex,
    Gemini,
}

/// The host's own command that adds `<exe> mcp` as the user-wide `bagent` MCP server.
pub fn host_add_command(host: Host, exe: &Path) -> Vec<String> {
    let exe = exe.to_string_lossy();
    let argv: &[&str] = match host {
        Host::Claude => &[
            "claude", "mcp", "add", "--scope", "user", "bagent", "--", &exe, "mcp",
        ],
        // Codex keeps one user-wide config.
        Host::Codex => &["codex", "mcp", "add", "bagent", "--", &exe, "mcp"],
        Host::Gemini => &[
            "gemini", "mcp", "add", "--scope", "user", "bagent", &exe, "mcp",
        ],
    };
    argv.iter().map(|s| s.to_string()).collect()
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
        "#!/bin/sh\n# Written by `bagent setup`: Chrome starts this as the native messaging host.\n",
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
/// file written.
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
        "allowed_origins": [origin()],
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
        let exe = Path::new("/opt/my tools/bagent");
        assert_eq!(
            shell_line(&host_add_command(Host::Claude, exe)),
            "claude mcp add --scope user bagent -- '/opt/my tools/bagent' mcp"
        );
        assert_eq!(
            shell_line(&host_add_command(Host::Codex, exe)),
            "codex mcp add bagent -- '/opt/my tools/bagent' mcp"
        );
        assert_eq!(
            shell_line(&host_add_command(Host::Gemini, exe)),
            "gemini mcp add --scope user bagent '/opt/my tools/bagent' mcp"
        );
    }
}
