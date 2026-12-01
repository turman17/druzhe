# Agents and models
kickoff: done
mode: balanced          # quality | balanced | lean
autonomy: ask           # ask | commit | pr
max_parallel: 3
herdr: yes              # yes | no

| Tier | Provider · model · effort | Plan |
|---|---|---|
| top | claude · opus · medium (high for plan/review) | subscription (assumed) |
| mid | claude · sonnet · low | subscription (assumed) |
| cheap | claude · haiku | subscription (assumed) |
| cross-review | codex · gpt-6-luna · high | subscription (assumed) |

## Project
stack: Rust (tokio) daemon + CLI + MCP server (plugin for Claude/Codex/ChatGPT/Gemini hosts); MV3 Chrome extension (TS/JS); SQLite
deploy: open source; GitHub releases via cargo-dist (like fetchira); extension sideloaded first
external APIs: LLM providers (Anthropic, OpenAI, Gemini, OpenRouter, Ollama) and local agent CLIs; fetchira via MCP
