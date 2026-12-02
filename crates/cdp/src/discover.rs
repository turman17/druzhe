//! Finds the browser WebSocket of a running Chrome via its `DevToolsActivePort` file, which
//! Chrome writes into the user data dir when remote debugging is on (auto-connect, Chrome 144+).

use std::path::{Path, PathBuf};

use bagent_core::{Error, Result};

/// Parses `DevToolsActivePort`: line 1 is the port, line 2 the browser WebSocket path.
pub fn parse_devtools_active_port(contents: &str) -> Result<(u16, String)> {
    let mut lines = contents.lines().map(str::trim);
    let bad = || Error::Parse(format!("DevToolsActivePort: {contents:?}"));
    let port = lines.next().and_then(|l| l.parse().ok()).ok_or_else(bad)?;
    let path = lines
        .next()
        .filter(|l| l.starts_with('/'))
        .ok_or_else(bad)?;
    Ok((port, path.to_string()))
}

/// Default Chrome user data dirs for this OS, most likely first.
pub fn default_user_data_dirs() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let rel: &[&str] = if cfg!(target_os = "macos") {
        &[
            "Library/Application Support/Google/Chrome",
            "Library/Application Support/Google/Chrome Beta",
            "Library/Application Support/Google/Chrome Canary",
            "Library/Application Support/Chromium",
        ]
    } else {
        &[
            ".config/google-chrome",
            ".config/google-chrome-beta",
            ".config/google-chrome-unstable",
            ".config/chromium",
        ]
    };
    rel.iter().map(|r| home.join(r)).collect()
}

/// Returns the browser WebSocket URL from `user_data_dir`, or from the default dirs.
pub fn discover(user_data_dir: Option<&Path>) -> Result<String> {
    match user_data_dir {
        Some(d) => discover_in(&[d.to_path_buf()], port_open),
        None => discover_in(&default_user_data_dirs(), port_open),
    }
}

/// True when something accepts a connection on the loopback `port`.
fn port_open(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).is_ok()
}

/// The first dir whose `DevToolsActivePort` parses and whose port is `live`. Garbled files
/// are skipped; a file left by a Chrome that exited (nothing listening) is used only when no
/// dir is live.
fn discover_in(dirs: &[PathBuf], live: impl Fn(u16) -> bool) -> Result<String> {
    let mut stale = None;
    let mut garbled = None;
    for dir in dirs {
        let s = match std::fs::read_to_string(dir.join("DevToolsActivePort")) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let (port, path) = match parse_devtools_active_port(&s) {
            Ok(p) => p,
            Err(e) => {
                garbled.get_or_insert(e);
                continue;
            }
        };
        let url = format!("ws://127.0.0.1:{port}{path}");
        if live(port) {
            return Ok(url);
        }
        stale.get_or_insert(url);
    }
    if let Some(url) = stale {
        return Ok(url);
    }
    Err(garbled.unwrap_or_else(|| {
        Error::NotFound(format!(
            "DevToolsActivePort in {dirs:?}; enable chrome://inspect/#remote-debugging"
        ))
    }))
}

/// How long a liveness probe of a candidate port may take; it is a local connect.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(300);

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bagent-cdp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_port_and_path() {
        let (port, path) = parse_devtools_active_port("9222\n/devtools/browser/abc-123\n").unwrap();
        assert_eq!(port, 9222);
        assert_eq!(path, "/devtools/browser/abc-123");
    }

    #[test]
    fn rejects_bad_contents() {
        assert!(parse_devtools_active_port("").is_err());
        assert!(parse_devtools_active_port("notaport\n/devtools/browser/x").is_err());
        assert!(parse_devtools_active_port("9222\n").is_err());
        assert!(parse_devtools_active_port("9222\nno-leading-slash").is_err());
    }

    #[test]
    fn discovers_from_explicit_dir() {
        let dir = temp_dir("explicit");
        std::fs::write(
            dir.join("DevToolsActivePort"),
            "41234\n/devtools/browser/u1",
        )
        .unwrap();
        assert_eq!(
            discover(Some(&dir)).unwrap(),
            "ws://127.0.0.1:41234/devtools/browser/u1"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn explicit_dir_without_file_is_not_found() {
        let dir = temp_dir("missing");
        assert!(matches!(discover(Some(&dir)), Err(Error::NotFound(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn skips_garbled_and_stale_files_for_a_live_one() {
        // L11: liveness is stubbed, so no parallel test can make the stale port live.
        let garbled = temp_dir("garbled");
        std::fs::write(garbled.join("DevToolsActivePort"), "junk").unwrap();
        // Chrome exited without removing the file.
        let stale = temp_dir("stale");
        std::fs::write(
            stale.join("DevToolsActivePort"),
            "2001\n/devtools/browser/old",
        )
        .unwrap();
        let live = temp_dir("live");
        std::fs::write(
            live.join("DevToolsActivePort"),
            "2002\n/devtools/browser/new",
        )
        .unwrap();
        let only_2002 = |p| p == 2002;
        assert_eq!(
            discover_in(&[garbled.clone(), stale.clone(), live.clone()], only_2002).unwrap(),
            "ws://127.0.0.1:2002/devtools/browser/new"
        );
        // Nothing live: the first parsable file still wins, so the connect error says why.
        assert_eq!(
            discover_in(&[garbled.clone(), stale.clone()], only_2002).unwrap(),
            "ws://127.0.0.1:2001/devtools/browser/old"
        );
        assert!(matches!(
            discover_in(std::slice::from_ref(&garbled), only_2002),
            Err(Error::Parse(_))
        ));
        for d in [garbled, stale, live] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn a_listening_port_is_live() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(port_open(l.local_addr().unwrap().port()));
    }

    #[test]
    fn default_dirs_cover_google_chrome() {
        let dirs = default_user_data_dirs();
        let want = if cfg!(target_os = "macos") {
            "Library/Application Support/Google/Chrome"
        } else {
            ".config/google-chrome"
        };
        assert!(dirs.iter().any(|d| d.ends_with(want)), "{dirs:?}");
    }
}
