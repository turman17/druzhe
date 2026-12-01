//! browser-agent daemon and CLI. `Service` is the daemon state and request handler that the
//! socket server (and the MCP server and dashboard) call.

pub mod api;
pub mod bench;
pub mod commands;
pub mod config;
pub mod confirm;
pub mod connect;
pub mod daemon;
pub mod fetchira;
pub mod mcp;
pub mod record;
pub mod run;
pub mod service;
pub mod ui;

#[cfg(test)]
mod testkit;
