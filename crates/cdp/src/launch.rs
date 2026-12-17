//! Launches a throwaway Chrome (Chrome for Testing in CI) for tests and benchmarks. Chrome 136+
//! ignores `--remote-debugging-port` on the default profile, so each launch gets a temp data dir.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bagent_core::{Error, Result};

use serde_json::json;

use crate::{CdpTransport, WsTransport, discover};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

/// A running Chrome; killed and its data dir removed on drop.
pub struct Chrome {
    child: Child,
    user_data_dir: PathBuf,
    ws_url: String,
}

impl Chrome {
    pub async fn launch(binary: &Path, headless: bool) -> Result<Self> {
        let user_data_dir = unique_temp_dir()?;
        let mut cmd = Command::new(binary);
        cmd.arg("--remote-debugging-port=0")
            .arg(format!("--user-data-dir={}", user_data_dir.display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-sync",
                "--password-store=basic",
                "--use-mock-keychain",
            ]);
        if headless {
            cmd.arg("--headless=new");
        }
        let child = cmd
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let child = match child {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&user_data_dir);
                return Err(e.into());
            }
        };
        // Construct first so an early return below still kills Chrome and cleans up.
        let mut chrome = Self {
            child,
            user_data_dir,
            ws_url: String::new(),
        };
        chrome.ws_url = chrome.wait_for_port().await?;
        Ok(chrome)
    }

    /// Browser-level WebSocket URL.
    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    /// The temp profile, whose `DevToolsActivePort` lets a daemon find this Chrome.
    pub fn user_data_dir(&self) -> &Path {
        &self.user_data_dir
    }

    /// With `BAGENT_TEST_BACKGROUND=1`, opens a blank tab in front so every tab already open
    /// is a background one, as when the user works in another tab. Chrome hides those pages
    /// and gives them no focus and no frames unless Druzhe's focus emulation keeps them going.
    /// Call it once the page under test is attached.
    pub async fn cover_if_asked(&self) -> Result<()> {
        if !background_tests() {
            return Ok(());
        }
        let t = WsTransport::connect(&self.ws_url).await?;
        t.send(None, "Target.createTarget", json!({ "url": "about:blank" }))
            .await?;
        Ok(())
    }

    async fn wait_for_port(&mut self) -> Result<String> {
        let deadline = tokio::time::Instant::now() + STARTUP_TIMEOUT;
        loop {
            // Chrome writes the file non-atomically, so a parse error just means "not yet".
            if let Ok(url) = discover(Some(&self.user_data_dir)) {
                return Ok(url);
            }
            if let Some(status) = self.child.try_wait()? {
                return Err(Error::Transport(format!(
                    "chrome exited at startup: {status}"
                )));
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Timeout("chrome DevToolsActivePort".into()));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.user_data_dir);
    }
}

/// Whether `BAGENT_TEST_BACKGROUND=1` asks the Chrome tests to run every page in the background.
pub fn background_tests() -> bool {
    std::env::var("BAGENT_TEST_BACKGROUND").is_ok_and(|v| v == "1")
}

fn unique_temp_dir() -> Result<PathBuf> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let dir = std::env::temp_dir().join(format!(
        "bagent-chrome-{}-{}-{nanos}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// `CHROME_PATH`, else the first installed Chrome for Testing, Chrome or Chromium.
pub fn find_chrome() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CHROME_PATH") {
        return Some(PathBuf::from(p));
    }
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ]
    } else {
        &[
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
        ]
    };
    candidates.iter().map(PathBuf::from).find(|p| p.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_binary_fails() {
        let r = Chrome::launch(Path::new("/nonexistent/chrome"), true).await;
        assert!(matches!(r, Err(Error::Io(_))));
    }

    #[tokio::test]
    async fn early_exit_fails_fast() {
        let start = std::time::Instant::now();
        let r = Chrome::launch(Path::new("/usr/bin/false"), true).await;
        assert!(matches!(r, Err(Error::Transport(_))));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
