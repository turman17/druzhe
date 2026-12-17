//! browser-agent daemon and CLI. `Service` is the daemon state and request handler that the
//! socket server (and the MCP server and dashboard) call.

pub mod activity;
pub mod agents;
pub mod api;
pub mod bench;
pub mod bridge;
pub mod client;
pub mod commands;
pub mod config;
pub mod confirm;
pub mod connect;
pub mod daemon;
pub mod fetchira;
pub mod handover;
pub mod mcp;
pub mod overview;
pub mod permissions;
pub mod profile;
pub mod record;
pub mod run;
pub mod service;
pub mod setup;
pub mod skills;
pub mod ui;
pub mod updates;
pub mod usage_logs;

#[cfg(test)]
mod testkit;

/// Locks `m`, carrying on with the data if a holder panicked.
pub(crate) fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
