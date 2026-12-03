//! A bare `druzhe` started by a host app (stdin piped, no terminal) serves MCP on stdio.

use rmcp::ServiceExt;
use rmcp::transport::TokioChildProcess;

#[tokio::test]
async fn a_bare_command_without_a_terminal_serves_mcp() {
    // Short: the socket path must fit in `sun_path`.
    let dir = std::env::temp_dir().join(format!("dz-bare-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_druzhe"));
    cmd.env("HOME", &dir)
        .env("BAGENT_CONFIG_DIR", dir.join("c"))
        .env("BAGENT_DATA_DIR", dir.join("d"))
        .env("BAGENT_RUNTIME_DIR", dir.join("r"))
        .env("BAGENT_FETCHIRA", "bagent-no-such-fetchira")
        .env_remove("DRUZHE_NO_UI");
    let c = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    let tools = c.list_all_tools().await.unwrap();
    assert!(tools.iter().any(|t| t.name == "tab_open"), "{tools:?}");
    c.cancel().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
