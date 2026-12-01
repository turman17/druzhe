# 0007: Workspace layout and stack

Date: 2026-12-01 · Status: accepted

## Context
Several builders work in parallel and must not share files. The house style follows fetchira.

## Decision
- A Cargo workspace (`crates/{core,cdp,page,relay,llm,guard,flow,agent,cli}`) and a plain TypeScript MV3 extension in `extension/`.
- Rust stable, edition 2024.
- Crates: tokio, reqwest, tokio-tungstenite, axum, sqlx (sqlite), rmcp 3.x, clap derive, thiserror + anyhow (anyhow only in the cli crate), tracing.
- License Apache-2.0. The binary is `bagent`.
- CI runs fmt, clippy `-D warnings` and tests.

## Consequences
Clear ownership and faster incremental builds, at the cost of more Cargo.toml files.
