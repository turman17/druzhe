use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use bagent_core::{Action, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditDecision {
    /// Ran without needing confirmation.
    Allowed,
    /// A human approved it out of band.
    Approved,
    /// A human denied it.
    Denied,
    /// Nobody answered the confirmation in time; its reason starts `approval_timeout:`.
    /// Nothing is learned from it.
    Unanswered,
    /// Stopped by a rule (allowlist, captcha, missing vault key).
    Blocked,
}

/// One audit line. `action` must be the unresolved action: placeholders, never secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    /// Unix milliseconds.
    pub ts_ms: u64,
    pub task_id: String,
    pub origin: String,
    pub action: Action,
    pub decision: AuditDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Written before the action runs; its outcome follows as a second line for the same
    /// action. An attempt with no outcome line means the action may have run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub attempt: bool,
    /// The daemon run this action belongs to (a flow replay or `bagent run`), so a UI can
    /// stop exactly that run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

impl AuditEntry {
    pub fn now(task_id: &str, origin: &str, action: &Action, decision: AuditDecision) -> Self {
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        Self {
            ts_ms,
            task_id: task_id.into(),
            origin: origin.into(),
            action: action.clone(),
            decision,
            reason: None,
            attempt: false,
            run_id: None,
        }
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

/// How long a host tool that runs no action took (snapshot, read, tabs), so the dashboard can
/// time its steps. It shares the audit file but is no decision: audit readers skip it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolTiming {
    /// Unix milliseconds when the tool started.
    pub ts_ms: u64,
    pub task_id: String,
    /// The tool's name, e.g. `snapshot`, `read`, `tab_open`.
    pub tool: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Append-only JSONL log. Each entry is written with one `write_all` and fsynced before
/// `record` returns.
/// Called with each entry once it is written, in order, before `record` returns.
type Observer = Box<dyn Fn(&AuditEntry) + Send + Sync>;

pub struct AuditLog {
    file: Mutex<File>,
    /// Live views of the steps (the side panel, the dashboard).
    observers: Mutex<Vec<Observer>>,
}

impl std::fmt::Debug for AuditLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditLog").finish_non_exhaustive()
    }
}

impl AuditLog {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        // Lines can hold filled values: only the user may read them, as vault grants.
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let file = opts.open(path)?;
        // A log created before this (with the umask) is tightened too.
        #[cfg(unix)]
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        Ok(Self {
            file: Mutex::new(file),
            observers: Mutex::default(),
        })
    }

    pub fn record(&self, entry: &AuditEntry) -> Result<()> {
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        let mut f = crate::lock(&self.file);
        f.write_all(&line)?;
        f.sync_data()?;
        drop(f);
        for o in crate::lock(&self.observers).iter() {
            o(entry);
        }
        Ok(())
    }

    /// Calls `f` with every entry recorded from now on, synchronously: it must not block.
    pub fn observe(&self, f: impl Fn(&AuditEntry) + Send + Sync + 'static) {
        crate::lock(&self.observers).push(Box::new(f));
    }

    /// Appends a timing line, unsynced: it records no decision.
    pub fn record_timing(&self, t: &ToolTiming) -> Result<()> {
        let mut line = serde_json::to_vec(t)?;
        line.push(b'\n');
        crate::lock(&self.file).write_all(&line)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::Ref;
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("bagent-audit-{}-{name}", std::process::id()))
            .join("audit.jsonl")
    }

    fn fill() -> Action {
        Action::Fill {
            target: Ref(1).into(),
            value: "{{profile.password}}".into(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_log() {
        // L14: the log was created with the umask (0644) but holds filled values.
        use std::os::unix::fs::PermissionsExt;
        let p = tmp("mode");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        AuditLog::open(&p).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&p), 0o600);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        AuditLog::open(&p).unwrap();
        assert_eq!(mode(&p), 0o600);
        std::fs::remove_dir_all(p.parent().unwrap()).unwrap();
    }

    #[test]
    fn appends_jsonl_across_opens() {
        let p = tmp("append");
        let _ = std::fs::remove_file(&p);
        let e1 = AuditEntry::now("t1", "https://x.test", &fill(), AuditDecision::Allowed);
        AuditLog::open(&p).unwrap().record(&e1).unwrap();
        let e2 = AuditEntry::now(
            "t1",
            "https://x.test",
            &Action::Click {
                target: Ref(2).into(),
            },
            AuditDecision::Denied,
        )
        .with_reason("timeout");
        AuditLog::open(&p).unwrap().record(&e2).unwrap();

        let body = std::fs::read_to_string(&p).unwrap();
        std::fs::remove_dir_all(p.parent().unwrap()).unwrap();
        let lines: Vec<AuditEntry> = body
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines, vec![e1, e2]);
        assert!(lines[0].ts_ms > 1_700_000_000_000);
    }

    #[test]
    fn keeps_placeholders() {
        let p = tmp("placeholders");
        let log = AuditLog::open(&p).unwrap();
        log.record(&AuditEntry::now("t", "o", &fill(), AuditDecision::Approved))
            .unwrap();
        let body = std::fs::read_to_string(&p).unwrap();
        std::fs::remove_dir_all(p.parent().unwrap()).unwrap();
        assert!(body.contains("{{profile.password}}"));
        assert!(body.contains("\"decision\":\"approved\""));
        assert!(body.contains("\"task_id\":\"t\""));
    }

    #[test]
    fn concurrent_writes_stay_whole_lines() {
        let p = tmp("concurrent");
        let log = std::sync::Arc::new(AuditLog::open(&p).unwrap());
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let log = log.clone();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        let e =
                            AuditEntry::now(&format!("t{i}"), "o", &fill(), AuditDecision::Allowed);
                        log.record(&e).unwrap();
                    }
                })
            })
            .collect();
        handles.into_iter().for_each(|h| h.join().unwrap());
        let body = std::fs::read_to_string(&p).unwrap();
        std::fs::remove_dir_all(p.parent().unwrap()).unwrap();
        assert_eq!(body.lines().count(), 80);
        for l in body.lines() {
            serde_json::from_str::<AuditEntry>(l).unwrap();
        }
    }
}
