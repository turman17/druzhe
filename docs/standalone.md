# Standalone mode

Run tasks with your own API keys and per-step model routing, without a host app.

```sh
druzhe run "fill the contact form at https://example.com/form" --flow contact --var name=Ada
```

Models come from `config.toml`. Keys are written as `env:VAR` and read only when used:

```toml
[providers.anthropic]
kind = "anthropic"                    # also: openai (any OpenAI-compatible API with base_url), openrouter, gemini
api_key = "env:ANTHROPIC_API_KEY"

[tiers]                               # provider/model; "auto" picks the cheapest configured model for the tier
top = "anthropic/claude-sonnet-5-5"
cheap = "auto"
```

With `--flow NAME`, the agent replays that flow when it fits. Otherwise it runs the task and saves the
run under that name.
