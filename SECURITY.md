# Security

Druzhe acts in your own logged-in browser, so we treat bugs that let a page, a model or another
local process get around the guard as security issues: running an irreversible action without
approval, reading vault values, reaching the dashboard or relay, or leaving the allowlist.

Please report them privately through GitHub's **Report a vulnerability** (Security tab of this
repository), not in a public issue. Include the Druzhe version (`druzhe --version`), the host app,
and the smallest page or steps that show it. We reply within a few days.

How the guard is meant to work: [docs/safety.md](docs/safety.md).
