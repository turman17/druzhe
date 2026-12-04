//! Native messaging host. Chrome starts `druzhe chrome-extension://<id>/` (through the wrapper
//! `druzhe setup` wrote) and speaks 4-byte native-endian length-prefixed JSON on stdin/stdout.
//! The bridge relays that to an `extension_link` on the daemon socket as JSON lines. It never
//! starts a daemon: while none answers it tells the extension `host_status {daemon: false}`
//! every few seconds. stdout is the protocol, so logs go to stderr only.

use std::io;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines,
};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

use crate::api::{Command, Request, Response};
use crate::config::Paths;

/// Chrome refuses larger messages from a host.
pub const MAX_TO_CHROME: usize = 1024 * 1024;
/// Chrome sends at most 64 MiB; anything claiming more is a broken stream.
const MAX_FROM_CHROME: usize = 64 * 1024 * 1024;
/// How often the bridge looks for a daemon while none answers.
const RETRY: Duration = Duration::from_secs(2);

/// Reads one message; `None` when Chrome closed the pipe between messages.
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_ne_bytes(len) as usize;
    if n > MAX_FROM_CHROME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("message of {n} bytes"),
        ));
    }
    let mut buf = vec![0; n];
    r.read_exact(&mut buf).await?;
    Ok(Some(buf))
}

/// Writes one message; refuses one over `MAX_TO_CHROME`, which Chrome would drop the port for.
pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, msg: &[u8]) -> io::Result<()> {
    if msg.len() > MAX_TO_CHROME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("message of {} bytes is over the 1 MiB limit", msg.len()),
        ));
    }
    w.write_all(&(msg.len() as u32).to_ne_bytes()).await?;
    w.write_all(msg).await?;
    w.flush().await
}

/// Bridge mode, chosen in `main` before any argument parsing: `origin` is Chrome's argv[1].
pub async fn main(origin: &str) -> i32 {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("BAGENT_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_ansi(false)
        .with_writer(io::stderr)
        .try_init();
    let res = async {
        check_origin(origin)?;
        let paths = Paths::from_env()?;
        bridge(
            &paths.socket(),
            tokio::io::stdin(),
            tokio::io::stdout(),
            RETRY,
        )
        .await
    }
    .await;
    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("bagent native host: {e:#}");
            1
        }
    }
}

/// Only our extension may start the host (Chrome also checks the manifest's origins).
pub fn check_origin(origin: &str) -> Result<()> {
    let store = crate::setup::store_id()?;
    let ours = crate::setup::origins(store.as_deref());
    if !ours
        .iter()
        .any(|o| o.trim_end_matches('/') == origin.trim_end_matches('/'))
    {
        bail!("refusing caller {origin}: not the Druzhe extension");
    }
    Ok(())
}

/// Relays between Chrome (`stdin`/`stdout`) and the daemon on `socket` until Chrome closes
/// stdin, reconnecting to the daemon whenever it goes away.
pub async fn bridge<R, W>(socket: &Path, stdin: R, mut stdout: W, retry: Duration) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    // Chrome's messages arrive on a task, so its closing stdin is seen in every state.
    let (tx, mut from_chrome) = mpsc::channel::<Vec<u8>>(64);
    tokio::spawn(async move {
        let mut stdin = stdin;
        loop {
            match read_frame(&mut stdin).await {
                Ok(Some(f)) => {
                    if tx.send(f).await.is_err() {
                        return;
                    }
                }
                Ok(None) => return,
                Err(e) => {
                    tracing::warn!("reading from Chrome: {e}");
                    return;
                }
            }
        }
    });
    loop {
        let (mut lines, mut sock) = loop {
            match link(socket).await {
                Ok(l) => break l,
                Err(e) => {
                    tracing::debug!("no daemon: {e:#}");
                    host_status(&mut stdout, false).await?;
                    // Messages meanwhile have no one to go to; the extension says hello again
                    // on `host_status {daemon: true}`.
                    let wait = tokio::time::sleep(retry);
                    tokio::pin!(wait);
                    loop {
                        tokio::select! {
                            () = &mut wait => break,
                            f = from_chrome.recv() => if f.is_none() { return Ok(()) },
                        }
                    }
                }
            }
        };
        host_status(&mut stdout, true).await?;
        loop {
            tokio::select! {
                f = from_chrome.recv() => {
                    let Some(f) = f else { return Ok(()) };
                    // Re-serialized: one compact line, whatever Chrome's JSON looked like.
                    let line = match serde_json::from_slice::<Value>(&f) {
                        Ok(v) => v.to_string() + "\n",
                        Err(e) => {
                            tracing::warn!("unparsable message from Chrome: {e}");
                            continue;
                        }
                    };
                    if sock.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
                l = lines.next_line() => match l {
                    Ok(Some(l)) if l.len() > MAX_TO_CHROME => {
                        tracing::warn!("dropped a {} byte message to Chrome", l.len());
                        if let Some(reply) = too_large(&l)
                            && sock.write_all(reply.as_bytes()).await.is_err()
                        {
                            break;
                        }
                    }
                    Ok(Some(l)) => write_frame(&mut stdout, l.as_bytes()).await?,
                    _ => break,
                },
            }
        }
        host_status(&mut stdout, false).await?;
    }
}

/// Opens an `extension_link` on the daemon socket.
async fn link(socket: &Path) -> Result<(Lines<BufReader<OwnedReadHalf>>, OwnedWriteHalf)> {
    let stream = UnixStream::connect(socket).await?;
    let (r, mut w) = stream.into_split();
    let req = Request {
        id: format!("bridge-{}", std::process::id()),
        cmd: Command::ExtensionLink,
    };
    w.write_all((serde_json::to_string(&req)? + "\n").as_bytes())
        .await?;
    let mut lines = BufReader::new(r).lines();
    let line = lines
        .next_line()
        .await?
        .ok_or_else(|| anyhow!("daemon closed the link"))?;
    let resp: Response = serde_json::from_str(&line)?;
    if !resp.success {
        bail!(
            "daemon refused the link: {}",
            resp.error.unwrap_or_default()
        );
    }
    Ok((lines, w))
}

async fn host_status<W: AsyncWrite + Unpin>(w: &mut W, daemon: bool) -> Result<()> {
    let msg = json!({"type": "host_status", "daemon": daemon}).to_string();
    Ok(write_frame(w, msg.as_bytes()).await?)
}

/// A CDP command too large for Chrome fails at once instead of timing out in the daemon.
fn too_large(line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "cdp" {
        return None;
    }
    let reply = json!({"type": "cdp_result", "id": v["id"].as_u64()?, "error": {
        "code": -32000,
        "message": format!("{} bytes is over native messaging's 1 MiB limit", line.len()),
    }});
    Some(reply.to_string() + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::temp_dir;
    use tokio::io::DuplexStream;
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn frames_are_length_prefixed_native_endian() {
        let mut out = Vec::new();
        write_frame(&mut out, br#"{"type":"ping"}"#).await.unwrap();
        assert_eq!(&out[..4], &15u32.to_ne_bytes());
        assert_eq!(&out[4..], br#"{"type":"ping"}"#);
        write_frame(&mut out, b"{}").await.unwrap();
        let mut r = out.as_slice();
        assert_eq!(
            read_frame(&mut r).await.unwrap().unwrap(),
            br#"{"type":"ping"}"#
        );
        assert_eq!(read_frame(&mut r).await.unwrap().unwrap(), b"{}");
        assert_eq!(
            read_frame(&mut r).await.unwrap(),
            None,
            "EOF between frames"
        );
    }

    #[tokio::test]
    async fn nothing_over_1_mib_goes_to_chrome() {
        let mut out = Vec::new();
        write_frame(&mut out, &vec![b' '; MAX_TO_CHROME])
            .await
            .unwrap();
        assert_eq!(out.len(), MAX_TO_CHROME + 4);
        let mut out = Vec::new();
        let err = write_frame(&mut out, &vec![b' '; MAX_TO_CHROME + 1])
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn truncated_and_absurd_frames_are_errors() {
        let mut bytes = 10u32.to_ne_bytes().to_vec();
        bytes.extend_from_slice(b"abc");
        assert!(read_frame(&mut bytes.as_slice()).await.is_err());
        let huge = u32::MAX.to_ne_bytes();
        assert!(read_frame(&mut huge.as_slice()).await.is_err());
    }

    #[test]
    fn only_our_extension_may_start_the_host() {
        check_origin("chrome-extension://llhfaccpifdocjgmhfhknfocfcjblnch/").unwrap();
        check_origin("chrome-extension://llhfaccpifdocjgmhfhknfocfcjblnch").unwrap();
        assert!(check_origin("chrome-extension://abcdefghijklmnopabcdefghijklmnop/").is_err());
    }

    /// Chrome's end of the bridge.
    struct Chrome {
        to_host: DuplexStream,
        from_host: DuplexStream,
    }

    impl Chrome {
        async fn recv(&mut self) -> Value {
            let f = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut self.from_host))
                .await
                .expect("host sent nothing")
                .unwrap()
                .unwrap();
            serde_json::from_slice(&f).unwrap()
        }

        async fn send(&mut self, v: Value) {
            write_frame(&mut self.to_host, v.to_string().as_bytes())
                .await
                .unwrap();
        }
    }

    async fn next_line(lines: &mut Lines<BufReader<OwnedReadHalf>>) -> Value {
        let l = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("daemon got nothing")
            .unwrap()
            .unwrap();
        serde_json::from_str(&l).unwrap()
    }

    #[tokio::test]
    async fn waits_for_the_daemon_relays_both_ways_and_relinks() {
        let socket = temp_dir("bridge").join("s.sock");
        let (to_host, host_in) = tokio::io::duplex(1 << 22);
        let (host_out, from_host) = tokio::io::duplex(1 << 22);
        let mut chrome = Chrome { to_host, from_host };
        let bridge = tokio::spawn({
            let socket = socket.clone();
            async move { bridge(&socket, host_in, host_out, Duration::from_millis(30)).await }
        });

        // No daemon yet: reported, and repeated.
        assert_eq!(
            chrome.recv().await,
            json!({"type": "host_status", "daemon": false})
        );
        assert_eq!(
            chrome.recv().await,
            json!({"type": "host_status", "daemon": false})
        );

        let listener = UnixListener::bind(&socket).unwrap();
        let (s, _) = listener.accept().await.unwrap();
        let (r, mut w) = s.into_split();
        let mut lines = BufReader::new(r).lines();
        let req = next_line(&mut lines).await;
        assert_eq!(req["action"], "extension_link");
        w.write_all(
            format!(
                "{}\n",
                json!({"id": req["id"], "success": true, "data": {}})
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        // Some `false`s may still be queued from before the link.
        loop {
            if chrome.recv().await == json!({"type": "host_status", "daemon": true}) {
                break;
            }
        }

        chrome
            .send(json!({"type": "hello", "ext_version": "0.2.0"}))
            .await;
        assert_eq!(
            next_line(&mut lines).await,
            json!({"type": "hello", "ext_version": "0.2.0"})
        );
        w.write_all(b"{\"type\":\"welcome\",\"mode\":\"daemon\"}\n")
            .await
            .unwrap();
        assert_eq!(
            chrome.recv().await,
            json!({"type": "welcome", "mode": "daemon"})
        );

        // A command too large for Chrome is answered with an error instead.
        let big = json!({"type": "cdp", "id": 9, "method": "Runtime.evaluate",
                         "params": {"expression": "x".repeat(MAX_TO_CHROME)}});
        w.write_all(format!("{big}\n").as_bytes()).await.unwrap();
        let reply = next_line(&mut lines).await;
        assert_eq!(
            (reply["type"].as_str(), reply["id"].as_u64()),
            (Some("cdp_result"), Some(9))
        );
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("1 MiB")
        );
        w.write_all(b"{\"type\":\"ping\"}\n").await.unwrap();
        assert_eq!(chrome.recv().await, json!({"type": "ping"}));

        // The daemon goes away, then comes back: the bridge links again by itself.
        drop((lines, w));
        assert_eq!(
            chrome.recv().await,
            json!({"type": "host_status", "daemon": false})
        );
        let (s, _) = listener.accept().await.unwrap();
        let (r, mut w) = s.into_split();
        let mut lines = BufReader::new(r).lines();
        let req = next_line(&mut lines).await;
        assert_eq!(req["action"], "extension_link");
        w.write_all(format!("{}\n", json!({"id": req["id"], "success": true})).as_bytes())
            .await
            .unwrap();
        loop {
            if chrome.recv().await == json!({"type": "host_status", "daemon": true}) {
                break;
            }
        }

        // Chrome closing the port ends the host.
        drop(chrome.to_host);
        tokio::time::timeout(Duration::from_secs(5), bridge)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}
