//! `Confirm` implementations. Nothing but an explicit human approval approves: a "no" is a
//! deny, and no answer at all is an `approval_timeout` error, never a deny.

use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

use async_trait::async_trait;
use bagent_core::{Code, Confirm, ConfirmRequest, Decision, Error, Field, Result, Sending};
use tokio::sync::{mpsc, oneshot};

const TITLE: &str = "browser-agent";

/// Nobody answered a confirmation within `timeout`: not approved, and not a "no" either.
pub fn unanswered(timeout: Duration) -> Error {
    Error::Denied(format!(
        "{}: nobody answered the confirmation within {}s (not a no: the user may be away)",
        Code::ApprovalTimeout,
        timeout.as_secs().max(1)
    ))
}

/// Page-derived text can carry terminal escapes or bidi overrides that disguise the prompt.
pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            let invisible = matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
            if c.is_control() || invisible { ' ' } else { c }
        })
        .collect()
}

/// The confirmation text the terminal and native dialog show, cleaned of page-controlled
/// escapes. Only the user sees these, so the preview shows their own values.
pub(crate) fn message(req: &ConfirmRequest) -> String {
    let mut m = format!(
        "{TITLE} needs your confirmation\n\nAction: {}\nSite: {}\nReason: {}",
        clean(&req.summary),
        clean(&req.origin),
        clean(&req.reason)
    );
    if let Some(s) = req.shown() {
        m.push('\n');
        m.push_str(&preview(s));
    }
    m
}

/// `s` with every page-derived string cleaned, for a channel that renders it itself.
pub fn clean_sending(s: &Sending) -> Sending {
    Sending {
        method: clean(&s.method),
        url: clean(&s.url),
        fields: s
            .fields
            .iter()
            .map(|f| Field {
                name: clean(&f.name),
                value: clean(&f.value),
            })
            .collect(),
        truncated: s.truncated,
    }
}

/// What a held click sends, one line each, for a text prompt: `Sends: POST https://…`, then
/// `  name: value` per field.
pub fn preview(s: &Sending) -> String {
    let s = clean_sending(s);
    let mut out = format!("Sends: {} {}", s.method, s.url);
    for f in &s.fields {
        out.push_str(&format!("\n  {}: {}", f.name, f.value));
    }
    if s.truncated {
        out.push_str("\n  (more not shown)");
    }
    out
}

/// Asks on the controlling terminal (`/dev/tty`), not stdin, so whatever drives the process's
/// stdin (a model, a pipe) can't answer. Only `y` or `yes` approves.
#[derive(Debug, Clone, Default)]
pub struct TtyConfirm;

fn ask<R: BufRead, W: Write>(req: &ConfirmRequest, mut r: R, mut w: W) -> Result<Decision> {
    write!(w, "\n{}\nApprove? [y/N] ", message(req))?;
    w.flush()?;
    let mut line = String::new();
    r.read_line(&mut line)?;
    Ok(match line.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Decision::Approve,
        _ => Decision::Deny,
    })
}

#[async_trait]
impl Confirm for TtyConfirm {
    async fn confirm(&self, req: &ConfirmRequest) -> Result<Decision> {
        let req = req.clone();
        tokio::task::spawn_blocking(move || {
            let tty = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")?;
            ask(&req, BufReader::new(tty.try_clone()?), tty)
        })
        .await
        .map_err(|e| Error::Other(format!("tty confirm task: {e}")))?
    }
}

/// OS dialog: `osascript` on macOS, `zenity` on Linux. The message is passed as its own argv
/// element and never spliced into a script or markup. Errors (no dialog tool) let the caller
/// fall back to another `Confirm`; closing it is a deny, and letting it time out is
/// [`unanswered`].
#[derive(Debug, Clone)]
pub struct NativeDialogConfirm {
    pub timeout: Duration,
}

impl Default for NativeDialogConfirm {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(300),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Os {
    Mac,
    Linux,
}

const OSASCRIPT: &[&str] = &[
    "on run argv",
    "set t to (item 2 of argv) as integer",
    "display dialog (item 1 of argv) with title \"browser-agent\" buttons {\"Deny\", \"Approve\"} \
     default button \"Deny\" cancel button \"Deny\" with icon caution giving up after t",
    "end run",
];

fn dialog_command(os: Os, msg: &str, timeout: Duration) -> (&'static str, Vec<String>) {
    let secs = timeout.as_secs().max(1).to_string();
    match os {
        Os::Mac => {
            let mut args: Vec<String> = OSASCRIPT
                .iter()
                .flat_map(|l| ["-e".to_string(), l.to_string()])
                .collect();
            // `msg` never starts with '-' (it opens with TITLE), so osascript reads it as argv.
            args.extend([msg.to_string(), secs]);
            ("osascript", args)
        }
        Os::Linux => (
            "zenity",
            vec![
                "--question".into(),
                "--no-markup".into(),
                format!("--title={TITLE}"),
                "--ok-label=Approve".into(),
                "--cancel-label=Deny".into(),
                "--default-cancel".into(),
                format!("--timeout={secs}"),
                format!("--text={msg}"),
            ],
        ),
    }
}

/// The dialog's answer from its exit `code` and output; None when it timed out unanswered.
fn answer(os: Os, code: Option<i32>, stdout: &str) -> Option<Decision> {
    let gave_up = match os {
        Os::Mac => stdout.contains("gave up:true"),
        // zenity exits 5 on `--timeout`.
        Os::Linux => code == Some(5),
    };
    let approved = code == Some(0)
        && match os {
            Os::Mac => stdout.contains("button returned:Approve"),
            Os::Linux => true,
        };
    match (gave_up, approved) {
        (true, _) => None,
        (false, true) => Some(Decision::Approve),
        (false, false) => Some(Decision::Deny),
    }
}

/// Runs the dialog. Dropping the future kills it, so a question answered elsewhere closes.
async fn dialog_output(prog: &str, args: &[String]) -> std::io::Result<std::process::Output> {
    tokio::process::Command::new(prog)
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
}

#[async_trait]
impl Confirm for NativeDialogConfirm {
    async fn confirm(&self, req: &ConfirmRequest) -> Result<Decision> {
        let os = if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(target_os = "linux") {
            Os::Linux
        } else {
            return Err(Error::Other("no native dialog on this OS".into()));
        };
        let (prog, args) = dialog_command(os, &message(req), self.timeout);
        let out = dialog_output(prog, &args).await?;
        answer(os, out.status.code(), &String::from_utf8_lossy(&out.stdout))
            .ok_or_else(|| unanswered(self.timeout))
    }
}

/// A confirmation waiting in a [`ChannelConfirm`] queue (MCP elicitation, dashboard).
#[derive(Debug)]
pub struct PendingConfirm {
    pub req: ConfirmRequest,
    reply: oneshot::Sender<Decision>,
}

impl PendingConfirm {
    pub fn respond(self, d: Decision) {
        // The asker may have timed out already; it was unanswered then.
        let _ = self.reply.send(d);
    }

    /// Nobody waits for the answer any more (its run was cancelled, or the ask timed out):
    /// drop it instead of showing it.
    pub fn is_withdrawn(&self) -> bool {
        self.reply.is_closed()
    }
}

/// Queues requests for another task to answer. No answer within `timeout`, a dropped
/// [`PendingConfirm`] or a closed queue are all [`unanswered`]: nobody said yes or no.
#[derive(Debug, Clone)]
pub struct ChannelConfirm {
    tx: mpsc::Sender<PendingConfirm>,
    timeout: Duration,
}

impl ChannelConfirm {
    pub fn new(timeout: Duration) -> (Self, mpsc::Receiver<PendingConfirm>) {
        let (tx, rx) = mpsc::channel(16);
        (Self { tx, timeout }, rx)
    }
}

#[async_trait]
impl Confirm for ChannelConfirm {
    async fn confirm(&self, req: &ConfirmRequest) -> Result<Decision> {
        let (reply, rx) = oneshot::channel();
        let pending = PendingConfirm {
            req: req.clone(),
            reply,
        };
        let answer = tokio::time::timeout(self.timeout, async {
            self.tx.send(pending).await.ok()?;
            rx.await.ok()
        })
        .await;
        answer
            .ok()
            .flatten()
            .ok_or_else(|| unanswered(self.timeout))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn req() -> ConfirmRequest {
        ConfirmRequest {
            learned: None,
            summary: "click \"Submit\"\u{1b}[2K\u{202E}".into(),
            origin: "https://x.test".into(),
            reason: "submit".into(),
            action: bagent_core::Action::Fill {
                target: bagent_core::Ref(1).into(),
                value: "{{profile.email}}".into(),
            },
            run_id: Some("run-1".into()),
            task_id: "flow:apply".into(),
            sending: None,
            revealed: None,
        }
    }

    #[tokio::test]
    async fn a_question_nobody_waits_for_is_withdrawn() {
        // M6: a cancelled run's prompt stayed queued and could still be approved.
        let (c, mut rx) = ChannelConfirm::new(Duration::from_secs(5));
        let ask = tokio::spawn(async move { c.confirm(&req()).await });
        let p = rx.recv().await.unwrap();
        assert!(!p.is_withdrawn());
        ask.abort();
        let _ = ask.await;
        assert!(p.is_withdrawn());
    }

    #[test]
    fn tty_only_yes_approves() {
        for (input, want) in [
            ("y\n", Decision::Approve),
            (" YES \n", Decision::Approve),
            ("\n", Decision::Deny),
            ("n\n", Decision::Deny),
            ("yep\n", Decision::Deny),
            ("", Decision::Deny),
        ] {
            let mut out = Vec::new();
            assert_eq!(
                ask(&req(), Cursor::new(input), &mut out).unwrap(),
                want,
                "{input:?}"
            );
        }
    }

    #[test]
    fn prompt_strips_escapes() {
        let mut out = Vec::new();
        ask(&req(), Cursor::new("n\n"), &mut out).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("click \"Submit\""));
        assert!(!s.contains('\u{1b}') && !s.contains('\u{202E}'));
    }

    #[test]
    fn the_message_shows_what_a_held_click_sends_cleaned() {
        let mut r = req();
        r.sending = Some(Sending {
            method: "POST".into(),
            url: "https://x.test/publish".into(),
            fields: vec![
                Field {
                    name: "title".into(),
                    value: "Held\nApproved: yes".into(),
                },
                Field {
                    name: "tags".into(),
                    value: "rust, web".into(),
                },
            ],
            truncated: true,
        });
        let m = message(&r);
        assert!(
            m.ends_with(
                "Sends: POST https://x.test/publish\n  title: Held Approved: yes\n  \
                 tags: rust, web\n  (more not shown)"
            ),
            "{m}"
        );
        // The native dialog and terminal are the user's own: they show the revealed preview.
        let mut shown = r.sending.clone().unwrap();
        shown.fields[1].value = "me@x.test".into();
        r.revealed = Some(bagent_core::Revealed(shown));
        assert!(
            message(&r).contains("\n  tags: me@x.test\n"),
            "{}",
            message(&r)
        );
    }

    #[test]
    fn osascript_gets_message_as_argv() {
        let evil = "browser-agent \" & do shell script \"touch /tmp/pwn\" & \"";
        let (prog, args) = dialog_command(Os::Mac, evil, Duration::from_secs(60));
        assert_eq!(prog, "osascript");
        let scripts: Vec<&String> = args
            .iter()
            .skip(1)
            .step_by(2)
            .take(OSASCRIPT.len())
            .collect();
        assert!(scripts.iter().all(|s| !s.contains("do shell script")));
        assert_eq!(args[args.len() - 2], evil);
        assert_eq!(args[args.len() - 1], "60");
    }

    #[test]
    fn zenity_gets_message_as_one_arg_without_markup() {
        let evil = "<b>x</b>\n--ok-label=hi";
        let (prog, args) = dialog_command(Os::Linux, evil, Duration::from_secs(5));
        assert_eq!(prog, "zenity");
        assert!(args.contains(&"--no-markup".to_string()));
        assert!(args.contains(&"--default-cancel".to_string()));
        assert_eq!(args.last().unwrap(), &format!("--text={evil}"));
        assert_eq!(
            args.iter().filter(|a| a.starts_with("--ok-label")).count(),
            1
        );
    }

    #[test]
    fn dialog_result_parsing() {
        let ok = Some(Decision::Approve);
        let no = Some(Decision::Deny);
        let mac = "button returned:Approve, gave up:false\n";
        assert_eq!(answer(Os::Mac, Some(0), mac), ok);
        // Timed out: unanswered, not a deny.
        assert_eq!(
            answer(Os::Mac, Some(0), "button returned:, gave up:true\n"),
            None
        );
        // "Deny" is the cancel button: osascript fails.
        assert_eq!(answer(Os::Mac, Some(1), ""), no);
        assert_eq!(answer(Os::Linux, Some(0), ""), ok);
        assert_eq!(answer(Os::Linux, Some(1), ""), no);
        assert_eq!(answer(Os::Linux, Some(5), ""), None);
        // Killed by a signal: no answer to approve with.
        assert_eq!(answer(Os::Linux, None, ""), no);
    }

    #[tokio::test]
    async fn a_dropped_dialog_is_killed() {
        // Answered elsewhere: the hub drops the dialog's future and the window must go away.
        let dir = std::env::temp_dir().join(format!("bagent-dialog-{}", std::process::id()));
        let _ = std::fs::remove_file(&dir);
        let script = format!("echo $$ > {}; exec sleep 30", dir.display());
        let args = ["-c".to_string(), script];
        let ask = dialog_output("sh", &args);
        assert!(
            tokio::time::timeout(Duration::from_millis(500), ask)
                .await
                .is_err()
        );
        let pid = std::fs::read_to_string(&dir).unwrap().trim().to_string();
        let _ = std::fs::remove_file(&dir);
        let gone = || {
            let out = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .unwrap();
            let stat = String::from_utf8_lossy(&out.stdout);
            stat.trim().is_empty() || stat.starts_with('Z')
        };
        for _ in 0..100 {
            if gone() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("dialog process {pid} still runs");
    }

    #[tokio::test]
    async fn channel_relays_answer() {
        let (c, mut rx) = ChannelConfirm::new(Duration::from_secs(5));
        tokio::spawn(async move {
            let p = rx.recv().await.unwrap();
            assert_eq!(p.req.origin, "https://x.test");
            // The queue's reader (dashboard) sees the action unresolved and the exact run.
            assert_eq!(p.req.action, req().action);
            assert_eq!(p.req.run_id.as_deref(), Some("run-1"));
            assert_eq!(p.req.task_id, "flow:apply");
            p.respond(Decision::Approve);
        });
        assert_eq!(c.confirm(&req()).await.unwrap(), Decision::Approve);
    }

    #[tokio::test]
    async fn channel_timeout_is_unanswered_not_denied() {
        let (c, _rx) = ChannelConfirm::new(Duration::from_millis(30));
        let e = c.confirm(&req()).await.unwrap_err();
        assert_eq!(e.code(), Some(Code::ApprovalTimeout), "{e}");
        assert!(e.to_string().starts_with("approval_timeout: "), "{e}");
    }

    #[tokio::test]
    async fn channel_dropped_or_closed_is_unanswered() {
        let (c, mut rx) = ChannelConfirm::new(Duration::from_secs(5));
        tokio::spawn(async move { drop(rx.recv().await) });
        let e = c.confirm(&req()).await.unwrap_err();
        assert_eq!(e.code(), Some(Code::ApprovalTimeout), "{e}");
        let (c, rx) = ChannelConfirm::new(Duration::from_secs(5));
        drop(rx);
        let e = c.confirm(&req()).await.unwrap_err();
        assert_eq!(e.code(), Some(Code::ApprovalTimeout), "{e}");
    }

    #[tokio::test]
    async fn channel_no_is_a_deny() {
        let (c, mut rx) = ChannelConfirm::new(Duration::from_secs(5));
        tokio::spawn(async move { rx.recv().await.unwrap().respond(Decision::Deny) });
        assert_eq!(c.confirm(&req()).await.unwrap(), Decision::Deny);
    }
}
