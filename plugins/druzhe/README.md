# Druzhe

Browser agent for your own logged-in Chrome. Irreversible steps wait for your approval.

Requires Node.js/npm and macOS or Linux. Starts `npx -y druzhe@0.1.0 mcp` over local stdio.

Install with Claude Code:

```sh
claude plugin marketplace add turman17/browser-agent
claude plugin install druzhe@druzhe
```

Codex can discover this bundle through the repository marketplace.

The tools drive your own logged-in Chrome, so the Chrome extension must be connected once: run `druzhe connect` (install with `brew install turman17/tap/druzhe` or the install script in the repository README). Irreversible steps are held until you approve them.

[Source and setup](https://github.com/turman17/browser-agent) · [License](LICENSE)
