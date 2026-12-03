# Contributing

## Build

```sh
cargo install --path crates/cli --locked          # druzhe (and the bagent alias)
npm --prefix extension ci && npm --prefix extension run build   # then Load unpacked extension/dist
```

Rust stable is pinned by `rust-toolchain.toml`. The dashboard frontend in `webui/` is built by
`tools/build_webui.js` and embedded in the binary.

## Check

- `scripts/verify.sh` runs fmt, clippy (`-D warnings`), the unit tests, and the webui and extension
  tests. Run it before every push.
- `scripts/e2e.sh` runs the live tests against the fixture sites in headless Chrome, then the CLI
  scenarios (learn, replay with 0 LLM calls, heal). It needs Chrome: set `CHROME_PATH`, or the script
  installs Chrome for Testing. `HOST_E2E=1` adds a host-mode run through `claude -p`, which uses your
  Claude subscription.
- The Chrome tests are `#[ignore]` by default, so `cargo test` skips them.
- `scripts/bench_hosts.py` runs the host matrix in [docs/bench.md](docs/bench.md).

## Commits

[Conventional Commits](https://www.conventionalcommits.org/): `type(scope): summary`, imperative,
under 72 characters; the body says why. One branch per change; PRs go to `main`.

## Where things are

Plans in `docs/plans/`, decisions in `docs/adr/`, benchmark method in `docs/bench.md`, the dashboard
JSON API in `docs/api.md`, and the crate map in [AGENTS.md](AGENTS.md).
