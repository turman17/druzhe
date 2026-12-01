# 0001: Two run modes: MCP host mode and standalone

Date: 2026-12-01 · Status: accepted

## Context
Users already pay for Claude, ChatGPT, Codex or Gemini subscriptions and don't want to buy tokens again.
Using subscription credentials directly in a third-party app (OAuth) breaks provider terms.
Other users want any model with their own keys, plus per-step cost routing.

## Decision
Ship one binary with two modes.
- Host mode: `bagent mcp` is an MCP server or plugin. The host model drives the browser on the user's subscription.
- Standalone mode: `bagent run` uses our own providers and router.

Flows, safety and the daemon are shared by both modes.

## Consequences
- Host mode needs no LLM code and is legitimately "free" for subscribers.
- Host mode can't route per step: we reduce cost with compact tools and zero-LLM `flow_run`, and the host
  heals failed steps.
- Bench numbers differ per mode.
- Local agent CLIs as providers are deferred.
