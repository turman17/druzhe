//! Smoke tests for `druzhe mcp` over stdio with an rmcp client. The Chrome one needs Chrome
//! for Testing: `CHROME_PATH=... cargo test -p bagent --test mcp -- --ignored`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bagent_cdp::{Chrome, find_chrome};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ElicitRequestParams,
    ElicitResult, ElicitationAction, ElicitationCapability, ErrorData, FormElicitationCapability,
    Implementation, ProtocolVersion,
};
use rmcp::service::{RequestContext, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use serde_json::{Value, json};

/// Short dirs: the socket path must fit in `sun_path`.
fn temp_dir(name: &str) -> PathBuf {
    let d = PathBuf::from(format!("/tmp/bg-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("c")).unwrap();
    std::fs::write(d.join("c/config.toml"), "[chrome]\nmode = \"direct\"\n").unwrap();
    d
}

/// Points the daemon at `chrome`'s profile: `attach` takes no `ws_url` (H1), so it finds
/// this Chrome the way it finds the user's own.
fn chrome_config(chrome: &Chrome, extra: &str) -> String {
    format!(
        "[chrome]\nmode = \"direct\"\nuser_data_dir = {:?}\n{extra}",
        chrome.user_data_dir().display().to_string()
    )
}

fn command(dir: &std::path::Path) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_druzhe"));
    cmd.arg("mcp")
        .env("BAGENT_CONFIG_DIR", dir.join("c"))
        .env("BAGENT_DATA_DIR", dir.join("d"))
        .env("BAGENT_RUNTIME_DIR", dir.join("r"))
        .env("BAGENT_FETCHIRA", "bagent-no-such-fetchira");
    cmd
}

async fn call<H: ClientHandler>(
    c: &RunningService<RoleClient, H>,
    tool: &str,
    args: Value,
) -> CallToolResult {
    let Value::Object(args) = args else {
        panic!("args must be an object")
    };
    c.call_tool(CallToolRequestParams::new(tool.to_string()).with_arguments(args))
        .await
        .unwrap()
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn initialize_list_tools_and_call() {
    let dir = temp_dir("list");
    let c = ().serve(TokioChildProcess::new(command(&dir)).unwrap()).await.unwrap();
    let info = c.peer_info().unwrap();
    assert_eq!(info.server_info.as_ref().unwrap().name, "druzhe");

    let mut names: Vec<String> = c
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "act",
            "attach",
            "batch",
            "flow_heal",
            "flow_list",
            "flow_run",
            "flow_save",
            "form",
            "navigate",
            "read",
            "record_start",
            "record_stop",
            "snapshot",
            "tab_close",
            "tab_open",
            "tab_rename",
            "tab_switch",
            "tabs",
            "wait",
            "wait_for_user",
            "web_read",
            "web_search"
        ]
    );

    let r = call(&c, "flow_list", json!({})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert_eq!(text(&r), "[]");

    let r = call(&c, "web_search", json!({"query": "rust"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(
        text(&r).contains("fetchira is not installed"),
        "{}",
        text(&r)
    );

    // The MCP process also serves the daemon socket, so the CLI shares its connection.
    assert!(dir.join("r/bagent.sock").exists());
    c.cancel().await.unwrap();
}

/// Approves every elicitation, on a protocol version that still allows them.
#[derive(Clone, Default)]
struct Approver {
    asked: Arc<AtomicUsize>,
    messages: Arc<std::sync::Mutex<Vec<String>>>,
}

impl ClientHandler for Approver {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::builder()
                .enable_elicitation_with(
                    ElicitationCapability::new().with_form(FormElicitationCapability::new()),
                )
                .build(),
            Implementation::new("bagent-test", "0"),
        )
        .with_protocol_version(ProtocolVersion::V_2025_11_25)
    }

    async fn create_elicitation(
        &self,
        p: ElicitRequestParams,
        _: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if let ElicitRequestParams::FormElicitationParams { message, .. } = p {
            self.messages.lock().unwrap().push(message);
        }
        Ok(ElicitResult::new(ElicitationAction::Accept).with_content(json!({"approve": true})))
    }
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn snapshot_act_and_save_against_chrome() {
    let bin = find_chrome().expect("no Chrome found; set CHROME_PATH");
    let chrome = Chrome::launch(&bin, true).await.unwrap();
    let dir = temp_dir("cft");
    std::fs::write(dir.join("c/config.toml"), chrome_config(&chrome, "")).unwrap();
    let approver = Approver::default();
    let c = approver
        .clone()
        .serve(TokioChildProcess::new(command(&dir)).unwrap())
        .await
        .unwrap();

    let r = call(&c, "attach", json!({})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    chrome.cover_if_asked().await.unwrap();
    // Over http: the guard refuses `data:` and other non-http(s) URLs.
    let page = serve_html(
        "<title>t</title><form onsubmit='fetch(\"/\",{method:\"POST\",body:\"n\"})\
         .finally(()=>document.title=\"sent\");return false'>\
         <label>Name <input name=n></label><button>Submit</button></form>",
    )
    .await;
    let r = call(&c, "navigate", json!({"url": page})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));

    let r = call(&c, "snapshot", json!({})).await;
    let snap = text(&r);
    assert!(snap.starts_with("<<<UNTRUSTED-"), "{snap}");
    assert!(snap.contains("button \"Submit\""), "{snap}");
    let field = ref_of(&snap, "textbox");
    let button = ref_of(&snap, "button \"Submit\"");

    let r = call(
        &c,
        "act",
        json!({"action": "fill", "target": field, "value": "Ada"}),
    )
    .await;
    assert!(text(&r).contains("recorded as step"), "{}", text(&r));
    let r = call(&c, "act", json!({"action": "click", "target": button})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert_eq!(
        approver.asked.load(Ordering::SeqCst),
        1,
        "submit asks the user when it sends data"
    );

    let r = call(
        &c,
        "flow_save",
        json!({"name": "form", "vars": {"name": "Ada"}}),
    )
    .await;
    assert!(text(&r).contains("3 steps"), "{}", text(&r));
    let r = call(&c, "flow_list", json!({})).await;
    assert!(text(&r).contains("\"name\":\"form\""), "{}", text(&r));
    c.cancel().await.unwrap();
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn config_upload_dirs_allow_uploads_and_the_confirm_names_the_file() {
    // M6: guard.upload_dirs from config.toml reaches the attached tab; the user is asked
    // with the file's name.
    let bin = find_chrome().expect("no Chrome found; set CHROME_PATH");
    let chrome = Chrome::launch(&bin, true).await.unwrap();
    let dir = temp_dir("upl");
    let files = dir.join("files");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("resume.pdf"), b"%PDF-1.4 test").unwrap();
    std::fs::write(
        dir.join("c/config.toml"),
        chrome_config(
            &chrome,
            &format!(
                "[guard]\nupload_dirs = [{:?}]\n",
                files.display().to_string()
            ),
        ),
    )
    .unwrap();
    let approver = Approver::default();
    let c = approver
        .clone()
        .serve(TokioChildProcess::new(command(&dir)).unwrap())
        .await
        .unwrap();
    let r = call(&c, "attach", json!({})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    chrome.cover_if_asked().await.unwrap();
    let page = serve_html(
        "<title>t</title><label>CV <input type=file id=cv \
         onchange='document.title=this.files[0].name'></label>",
    )
    .await;
    call(&c, "navigate", json!({"url": page})).await;
    let path = files.join("resume.pdf").display().to_string();
    let r = call(
        &c,
        "act",
        json!({"action": "upload", "target": "#cv", "values": [path]}),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let asked = approver.messages.lock().unwrap().clone();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].contains("resume.pdf"), "{asked:?}");
    assert!(
        !asked[0].contains(&files.display().to_string()),
        "{asked:?}"
    );
    let r = call(&c, "snapshot", json!({})).await;
    assert!(text(&r).contains("title: resume.pdf"), "{}", text(&r));
    c.cancel().await.unwrap();
}

/// Serves `body` as HTML on 127.0.0.1 for the rest of the test; returns its URL.
async fn serve_html(body: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", l.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let mut buf = vec![0; 4096];
            let _ = s.read(&mut buf).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(body.as_bytes()).await;
        }
    });
    url
}

/// The `eN` ref on the first snapshot line containing `needle`.
fn ref_of(snap: &str, needle: &str) -> String {
    let line = snap
        .lines()
        .find(|l| l.contains(needle) && l.contains("[ref="))
        .unwrap_or_else(|| panic!("no {needle} in {snap}"));
    let (_, rest) = line.split_once("[ref=").unwrap();
    rest.split(']').next().unwrap().to_string()
}
