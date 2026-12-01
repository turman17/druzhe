# 0005: Own LlmProvider trait with three wire formats

Date: 2026-12-01 · Status: accepted

## Context
The cost benchmark needs exact usage numbers, including cache read and write tokens, and control of Anthropic `cache_control`.
genai and rig are pre-1.0 and break their APIs often, and it's unverified whether they support caching.

## Decision
`crates/llm` is built on reqwest + SSE, with three wire formats:
- Anthropic Messages
- OpenAI-compatible (OpenAI, OpenRouter, Ollama)
- Gemini

It includes a pricing table. Tiers are top, cheap and vision. Each is either set by the user or `auto`.

## Consequences
We own about three adapters. New providers that speak the OpenAI format cost almost nothing to add.
