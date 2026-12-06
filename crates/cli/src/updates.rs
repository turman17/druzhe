//! New Druzhe releases: at most one anonymous request a day to GitHub's `releases/latest`
//! redirect (no API, no identifiers), cached in the data dir, and `druzhe update`, which updates
//! the binary the way it was installed. `[updates] check = false` means no request at all.
//! Only the user starts an install (the CLI, the dashboard, the extension's Update button, or
//! `auto_install`); no MCP tool or socket command does.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const REPO: &str = "turman17/druzhe";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
pub const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// A release version `major.minor.patch`; a prerelease (`-rc.1`) or anything else is None.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u64, u64, u64);

impl Version {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let s = s.strip_prefix('v').unwrap_or(s);
        let mut parts = s.split('.');
        let mut next = || parts.next()?.parse::<u64>().ok();
        let v = Version(next()?, next()?, next()?);
        (s.split('.').count() == 3).then_some(v)
    }
}

/// Whether `latest` is a newer release than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (Version::parse(latest), Version::parse(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

/// The last check, in `updates.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cache {
    pub checked_at_ms: u64,
    /// The last time a check was tried, successful or not, so an offline daemon retries
    /// after a day instead of every hour.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub last_attempt_ms: u64,
    /// The latest release, without the `v`.
    pub latest: Option<String>,
    /// Its release page.
    pub url: Option<String>,
    /// The release `auto_install` already installed (or tried), so it runs once per release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_installed: Option<String>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl Cache {
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// A newer release than `current`, if this check found one.
    pub fn newer(&self, current: &str) -> Option<&str> {
        self.latest.as_deref().filter(|l| is_newer(l, current))
    }
}

/// What the dashboard, the extension and `druzhe update --check` show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub current: String,
    pub latest: Option<String>,
    pub url: Option<String>,
    pub checked_at_ms: Option<u64>,
    /// `latest` is newer than `current`.
    pub available: bool,
}

pub fn status(cache: &Cache, current: &str) -> Status {
    Status {
        current: current.into(),
        latest: cache.latest.clone(),
        url: cache.url.clone(),
        checked_at_ms: (cache.checked_at_ms > 0).then_some(cache.checked_at_ms),
        available: cache.newer(current).is_some(),
    }
}

/// The one line an agent is told while an update is known.
pub fn agent_note(cache: &Cache, current: &str) -> Option<String> {
    cache.newer(current).map(|l| {
        format!(
            "Druzhe {l} is available (you run {current}). Tell the user; run `druzhe update` \
             only if they agree."
        )
    })
}

/// Where the latest release comes from.
#[async_trait::async_trait]
pub trait Releases: Send + Sync {
    /// The latest release's version (without `v`) and page.
    async fn latest(&self) -> Result<(String, String)>;
}

/// No release source: for a service built without `Service::open` (tests, embedders).
pub struct NoReleases;

#[async_trait::async_trait]
impl Releases for NoReleases {
    async fn latest(&self) -> Result<(String, String)> {
        bail!("no release source")
    }
}

/// GitHub's `releases/latest`, which redirects to the newest published, non-prerelease tag.
pub struct GitHub;

#[async_trait::async_trait]
impl Releases for GitHub {
    async fn latest(&self) -> Result<(String, String)> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()?;
        let r = client
            .get(format!("https://github.com/{REPO}/releases/latest"))
            .send()
            .await
            .context("ask GitHub for the latest release")?;
        let location = r
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|l| l.to_str().ok())
            .context("GitHub did not redirect to a release")?;
        let tag = tag_from_location(location).context("no release published yet")?;
        let version = tag.trim_start_matches('v').to_string();
        Ok((version, location.to_string()))
    }
}

/// `https://github.com/o/r/releases/tag/v1.2.3` -> `v1.2.3`.
pub fn tag_from_location(location: &str) -> Option<String> {
    let tag = location.split("/releases/tag/").nth(1)?;
    let tag = tag.split(['?', '#', '/']).next()?;
    Version::parse(tag).map(|_| tag.to_string())
}

/// Checks at most once a day, keeping the result in `path`.
pub struct Checker {
    pub path: PathBuf,
    pub releases: std::sync::Arc<dyn Releases>,
}

impl Checker {
    pub fn cached(&self) -> Cache {
        Cache::load(&self.path)
    }

    /// The cached result, asking GitHub first when it is a day old (or `force`, the user's
    /// "Check now"). `enabled` false: no request, and None.
    pub async fn check(&self, enabled: bool, force: bool, now_ms: u64) -> Result<Option<Cache>> {
        if !enabled {
            return Ok(None);
        }
        let mut c = self.cached();
        let last = c.checked_at_ms.max(c.last_attempt_ms);
        if !force && now_ms.saturating_sub(last) < DAY_MS {
            return Ok(Some(c));
        }
        c.last_attempt_ms = now_ms;
        let (latest, url) = match self.releases.latest().await {
            Ok(r) => r,
            Err(e) => {
                c.save(&self.path)?;
                return Err(e);
            }
        };
        c.checked_at_ms = now_ms;
        c.latest = Some(latest);
        c.url = Some(url);
        c.save(&self.path)?;
        Ok(Some(c))
    }
}

/// How this binary was installed, which says how to update it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// Under Homebrew's Cellar; `prefix` is Homebrew's.
    Brew { prefix: PathBuf },
    /// By install.sh into `dir` (`BIN_DST`, default `~/.local/bin`).
    Script { dir: PathBuf },
    /// The npm package's cached binary.
    Npm,
    /// `cargo install`, in cargo's bin dir.
    Cargo,
    /// Anything else (a source build); `exe` is where it runs from.
    Unknown { exe: PathBuf },
}

/// Where install methods put the binary; from the environment in `InstallEnv::from_env`.
#[derive(Debug, Clone)]
pub struct InstallEnv {
    pub home: PathBuf,
    pub cache_dir: PathBuf,
    pub cargo_home: PathBuf,
    pub bin_dst: PathBuf,
}

impl InstallEnv {
    pub fn from_env() -> Result<Self> {
        let home = crate::config::home().context("no home folder")?;
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Ok(Self {
            cache_dir: var("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache")),
            cargo_home: var("CARGO_HOME").unwrap_or_else(|| home.join(".cargo")),
            bin_dst: var("BIN_DST").unwrap_or_else(|| home.join(".local/bin")),
            home,
        })
    }
}

/// How `exe` (the resolved path of the running binary) was installed.
pub fn detect(exe: &Path, env: &InstallEnv) -> Method {
    let s = exe.to_string_lossy();
    if let Some(i) = s.find("/Cellar/") {
        return Method::Brew {
            prefix: PathBuf::from(&s[..i]),
        };
    }
    if exe.starts_with(env.cache_dir.join("druzhe/npm")) {
        return Method::Npm;
    }
    if exe.starts_with(env.cargo_home.join("bin")) {
        return Method::Cargo;
    }
    let dir = exe.parent().unwrap_or(Path::new("/"));
    if dir == env.bin_dst || dir == env.home.join(".local/bin") {
        return Method::Script {
            dir: dir.to_path_buf(),
        };
    }
    Method::Unknown {
        exe: exe.to_path_buf(),
    }
}

/// What an update did: installed (the new binary is at the path), or what the user must do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Installed(PathBuf),
    Manual(String),
}

/// What `install` will do, for the prompt.
pub fn plan(m: &Method, tag: &str) -> String {
    match m {
        Method::Brew { .. } => "brew upgrade druzhe".into(),
        Method::Script { dir } => format!(
            "download install.sh for {tag} and install the checked binary into {}",
            dir.display()
        ),
        Method::Npm => "nothing to install: npx fetches the latest druzhe on its next run".into(),
        Method::Cargo => cargo_command(tag),
        Method::Unknown { exe } => unknown(exe),
    }
}

fn cargo_command(tag: &str) -> String {
    format!(
        "cargo install --git https://github.com/{REPO} --tag {tag} --locked bagent (run it yourself)"
    )
}

fn unknown(exe: &Path) -> String {
    format!(
        "{} wasn't installed by Homebrew, install.sh, npm or cargo; update it the way you \
         installed it",
        exe.display()
    )
}

/// Updates the binary to `tag` (`v1.2.3`) the way it was installed.
pub async fn install(m: &Method, tag: &str) -> Result<Outcome> {
    match m {
        Method::Brew { prefix } => {
            let brew = prefix.join("bin/brew");
            let brew = if brew.exists() { brew } else { "brew".into() };
            run(tokio::process::Command::new(brew).args(["upgrade", "druzhe"])).await?;
            // `brew upgrade` succeeds with nothing to do while the tap lags behind the release:
            // restarting then would run the old binary again (and again).
            Ok(verified(prefix.join("bin/druzhe"), tag).await)
        }
        Method::Script { dir } => {
            let url = format!("https://raw.githubusercontent.com/{REPO}/{tag}/install.sh");
            let script = reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()?
                .get(&url)
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .with_context(|| format!("download {url}"))?
                .bytes()
                .await?;
            // install.sh checks the archive's sha256 before it replaces the binary.
            run_script(&script, dir, tag).await?;
            Ok(Outcome::Installed(dir.join("druzhe")))
        }
        Method::Npm => Ok(Outcome::Manual(
            "npx fetches the latest druzhe on its next run (or run `npx druzhe@latest`)".into(),
        )),
        Method::Cargo => Ok(Outcome::Manual(cargo_command(tag))),
        Method::Unknown { exe } => Ok(Outcome::Manual(unknown(exe))),
    }
}

/// Runs install.sh from stdin (`sh -s`): no file to swap under a predictable temp path, and
/// with `$0` not a file, install.sh never mistakes the current folder for a source checkout.
async fn run_script(script: &[u8], dir: &Path, tag: &str) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new("sh")
        .arg("-s")
        .env("BIN_DST", dir)
        .env("DRUZHE_VERSION", tag)
        .env("DRUZHE_INSTALL_BINARY_ONLY", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("start the updater")?;
    let mut stdin = child.stdin.take().context("updater stdin")?;
    stdin.write_all(script).await.context("send install.sh")?;
    drop(stdin);
    failed(child.wait_with_output().await.context("run the updater")?)
}

/// `Installed(bin)` once `bin --version` says it is `tag`; otherwise what happened.
async fn verified(bin: PathBuf, tag: &str) -> Outcome {
    let want = tag.trim_start_matches('v');
    let out = tokio::process::Command::new(&bin)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .await;
    let have = out
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.split_whitespace().last().map(String::from));
    if have.as_deref() == Some(want) {
        Outcome::Installed(bin)
    } else {
        Outcome::Manual(format!(
            "Homebrew doesn't have druzhe {want} yet; try `brew update && brew upgrade druzhe` \
             later"
        ))
    }
}

async fn run(cmd: &mut tokio::process::Command) -> Result<()> {
    let out = cmd
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .context("start the updater")?;
    failed(out)
}

fn failed(out: std::process::Output) -> Result<()> {
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(5).collect();
        bail!(
            "update failed ({}): {}",
            out.status,
            tail.into_iter().rev().collect::<Vec<_>>().join(" / ")
        );
    }
    Ok(())
}

/// What `druzhe update --check` prints.
pub fn check_text(st: &Status) -> String {
    match (&st.latest, st.available) {
        (Some(l), true) => format!(
            "druzhe {} (latest {l}: {})\nrun `druzhe update` to install it",
            st.current,
            st.url.as_deref().unwrap_or_default()
        ),
        _ => format!("druzhe {} is up to date", st.current),
    }
}

/// `druzhe update [--check] [--yes]`: asks GitHub now (the user asked, so even with
/// `[updates] check` off), then installs the newer release the way this binary was installed
/// and stops the running daemon so the next command starts the new one.
pub async fn cli(paths: &crate::config::Paths, check_only: bool, yes: bool) -> Result<i32> {
    let checker = Checker {
        path: paths.updates(),
        releases: std::sync::Arc::new(GitHub),
    };
    let cache = checker
        .check(true, true, now_ms())
        .await?
        .context("no release found")?;
    let st = status(&cache, CURRENT);
    println!("{}", check_text(&st));
    let (Some(latest), false) = (cache.newer(CURRENT), check_only) else {
        return Ok(0);
    };
    let tag = format!("v{latest}");
    let method = detect(&current_exe()?, &InstallEnv::from_env()?);
    println!("update: {}", plan(&method, &tag));
    if matches!(method, Method::Brew { .. } | Method::Script { .. }) && !yes && !confirm()? {
        println!("not updated");
        return Ok(1);
    }
    match install(&method, &tag).await? {
        Outcome::Manual(say) => {
            println!("{say}");
            Ok(0)
        }
        Outcome::Installed(bin) => {
            println!("updated to {latest} ({})", bin.display());
            if let Ok(mut c) = crate::daemon::Client::connect(&paths.socket()).await
                && c.call(crate::api::Command::Shutdown).await.is_ok()
            {
                println!("stopped the running daemon; the next command starts the new one");
            }
            println!(
                "agents' Druzhe MCP servers use it once they reconnect (restart the agent or \
                 reconnect its MCP server)"
            );
            Ok(0)
        }
    }
}

fn confirm() -> Result<bool> {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        bail!("not a terminal: run `druzhe update --yes` to install without asking");
    }
    print!("install it? [y/N] ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(matches!(line.trim(), "y" | "Y" | "yes"))
}

/// The running binary, resolved.
pub fn current_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(exe.canonicalize().unwrap_or(exe))
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn versions_compare_as_numbers_and_prereleases_never_count() {
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.2", "0.1.2"));
        assert!(!is_newer("0.1.1", "0.1.2"));
        assert!(!is_newer("0.2.0-rc.1", "0.1.0"));
        assert!(!is_newer("0.2", "0.1.0"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert_eq!(
            tag_from_location("https://github.com/turman17/druzhe/releases/tag/v0.1.2"),
            Some("v0.1.2".into())
        );
        assert_eq!(
            tag_from_location("https://github.com/turman17/druzhe/releases"),
            None
        );
    }

    struct Fake(AtomicUsize, &'static str);

    #[async_trait::async_trait]
    impl Releases for Fake {
        async fn latest(&self) -> Result<(String, String)> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok((self.1.into(), format!("https://x.test/tag/v{}", self.1)))
        }
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("druzhe-upd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[tokio::test]
    async fn checks_at_most_once_a_day_and_never_when_off() {
        let fake = Arc::new(Fake(AtomicUsize::new(0), "9.0.0"));
        let c = Checker {
            path: dir("daily").join("updates.json"),
            releases: fake.clone(),
        };
        assert_eq!(c.check(false, true, 1_000).await.unwrap(), None);
        assert_eq!(fake.0.load(Ordering::SeqCst), 0, "off: no request");
        let first = c.check(true, false, DAY_MS).await.unwrap().unwrap();
        assert_eq!(first.latest.as_deref(), Some("9.0.0"));
        c.check(true, false, DAY_MS + 1000).await.unwrap();
        assert_eq!(fake.0.load(Ordering::SeqCst), 1, "cached within the day");
        // A new process reads the cache, so a restart doesn't ask again either.
        assert_eq!(c.cached(), first);
        c.check(true, false, 2 * DAY_MS + 1).await.unwrap();
        c.check(true, true, 2 * DAY_MS + 2).await.unwrap();
        assert_eq!(
            fake.0.load(Ordering::SeqCst),
            3,
            "a day later, and Check now"
        );
    }

    struct Offline(AtomicUsize);

    #[async_trait::async_trait]
    impl Releases for Offline {
        async fn latest(&self) -> Result<(String, String)> {
            self.0.fetch_add(1, Ordering::SeqCst);
            bail!("offline")
        }
    }

    #[tokio::test]
    async fn a_failed_check_waits_a_day_before_asking_again() {
        let off = Arc::new(Offline(AtomicUsize::new(0)));
        let c = Checker {
            path: dir("offline").join("updates.json"),
            releases: off.clone(),
        };
        assert!(c.check(true, false, DAY_MS).await.is_err());
        assert_eq!(c.cached().last_attempt_ms, DAY_MS);
        assert_eq!(c.cached().checked_at_ms, 0, "never succeeded");
        // An hour later (the daemon's tick): no request, the old result.
        assert!(c.check(true, false, DAY_MS + 3_600_000).await.is_ok());
        assert_eq!(off.0.load(Ordering::SeqCst), 1);
        assert!(c.check(true, false, 2 * DAY_MS).await.is_err());
        assert!(
            c.check(true, true, 2 * DAY_MS + 1).await.is_err(),
            "Check now asks"
        );
        assert_eq!(off.0.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn install_sh_runs_from_stdin_never_from_a_file() {
        let d = dir("stdin");
        // A stand-in install.sh: records what it sees, and fails if $0 is a file (the
        // source-checkout check in the real one).
        let script = br#"printf '%s|%s|%s|%s' "$0" "$BIN_DST" "$DRUZHE_VERSION" "$DRUZHE_INSTALL_BINARY_ONLY" > "$BIN_DST/seen"
[ -f "$0" ] && exit 3
exit 0
"#;
        run_script(script, &d, "v9.0.0").await.unwrap();
        let seen = std::fs::read_to_string(d.join("seen")).unwrap();
        let parts: Vec<&str> = seen.split('|').collect();
        assert!(!Path::new(parts[0]).is_file(), "$0 is {:?}", parts[0]);
        assert_eq!(&parts[1..], [d.to_str().unwrap(), "v9.0.0", "1"]);
        assert!(
            run_script(b"echo nope >&2; exit 4", &d, "v9.0.0")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_brew_upgrade_counts_only_when_the_binary_is_the_new_version() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("brew");
        let bin = d.join("druzhe");
        std::fs::write(&bin, "#!/bin/sh\necho druzhe 0.1.0\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            verified(bin.clone(), "v0.1.0").await,
            Outcome::Installed(bin.clone())
        );
        match verified(bin.clone(), "v0.2.0").await {
            Outcome::Manual(say) => assert!(
                say.contains("Homebrew doesn't have druzhe 0.2.0 yet"),
                "{say}"
            ),
            o => panic!("{o:?}"),
        }
        assert!(matches!(
            verified(d.join("missing"), "v0.2.0").await,
            Outcome::Manual(_)
        ));
    }

    #[test]
    fn the_agent_note_shows_only_for_a_newer_release() {
        let mut c = Cache::default();
        assert_eq!(agent_note(&c, "0.1.0"), None);
        c.latest = Some("0.1.0".into());
        assert_eq!(agent_note(&c, "0.1.0"), None);
        c.latest = Some("0.1.2".into());
        assert_eq!(
            agent_note(&c, "0.1.0").unwrap(),
            "Druzhe 0.1.2 is available (you run 0.1.0). Tell the user; run `druzhe update` \
             only if they agree."
        );
        assert!(status(&c, "0.1.0").available);
    }

    #[test]
    fn detects_each_install_method() {
        let home = PathBuf::from("/home/u");
        let env = InstallEnv {
            cache_dir: home.join(".cache"),
            cargo_home: home.join(".cargo"),
            bin_dst: PathBuf::from("/opt/tools"),
            home: home.clone(),
        };
        let d = |p: &str| detect(Path::new(p), &env);
        assert_eq!(
            d("/opt/homebrew/Cellar/druzhe/0.1.0/bin/druzhe"),
            Method::Brew {
                prefix: "/opt/homebrew".into()
            }
        );
        assert_eq!(
            d("/home/u/.local/bin/druzhe"),
            Method::Script {
                dir: "/home/u/.local/bin".into()
            }
        );
        assert_eq!(
            d("/opt/tools/druzhe"),
            Method::Script {
                dir: "/opt/tools".into()
            }
        );
        assert_eq!(d("/home/u/.cache/druzhe/npm/0.1.0/druzhe"), Method::Npm);
        assert_eq!(d("/home/u/.cargo/bin/druzhe"), Method::Cargo);
        assert!(matches!(
            d("/src/druzhe/target/debug/druzhe"),
            Method::Unknown { .. }
        ));
        assert!(plan(&Method::Cargo, "v0.2.0").contains("--tag v0.2.0"));
    }

    #[test]
    fn check_output_names_both_versions_and_the_release() {
        let mut c = Cache {
            checked_at_ms: 1,
            latest: Some("0.1.2".into()),
            url: Some("https://github.com/turman17/druzhe/releases/tag/v0.1.2".into()),
            ..Cache::default()
        };
        assert_eq!(
            check_text(&status(&c, "0.1.0")),
            "druzhe 0.1.0 (latest 0.1.2: https://github.com/turman17/druzhe/releases/tag/v0.1.2)\n\
             run `druzhe update` to install it"
        );
        c.latest = Some("0.1.0".into());
        assert_eq!(
            check_text(&status(&c, "0.1.0")),
            "druzhe 0.1.0 is up to date"
        );
    }

    #[tokio::test]
    async fn npm_cargo_and_unknown_installs_only_say_what_to_do() {
        for m in [
            Method::Npm,
            Method::Cargo,
            Method::Unknown {
                exe: "/x/druzhe".into(),
            },
        ] {
            assert!(matches!(
                install(&m, "v9.0.0").await.unwrap(),
                Outcome::Manual(_)
            ));
        }
    }
}
