# Releasing Druzhe

Push to `main` with conventional commits → **release-plz** keeps one Release PR open (version bump and
changelog) → merge it when you want to ship → it tags `vX.Y.Z` → **dist** builds macOS and Linux binaries,
publishes a GitHub Release, pushes the Homebrew formula to the tap, then `publish-npm.yml` publishes
`druzhe` to npm and the MCP Registry.

## One-time setup (on GitHub, before the first release)

1. Create the public tap repo `turman17/homebrew-tap` (can be empty). `publish-homebrew.yml` pushes `Formula/druzhe.rb`, with caveats from `distribution/homebrew-caveats.txt`.
2. Add repo secrets in `turman17/druzhe` → Settings → Secrets and variables → Actions:

   | Secret | What | How |
   |---|---|---|
   | `RELEASE_PLZ_TOKEN` | so the tag release-plz pushes triggers the dist build (the default `GITHUB_TOKEN` does not) | fine-grained PAT, Contents and Pull requests read/write on this repo |
   | `HOMEBREW_TAP_TOKEN` | lets dist push the formula | fine-grained PAT, Contents write on `homebrew-tap` |
   | `NPM_TOKEN` | npm publish for `druzhe` | npm automation token |

3. Settings → Actions → General → Workflow permissions → allow Actions to create and approve pull requests.
4. The first version is `0.1.0` (already in Cargo.toml). Tag it by hand once (`v0.1.0`) or let release-plz
   open its first PR.

## Chrome Web Store (manual, per extension release)

Follow `docs/store-listing.md`: build `extension/dist` (`npm --prefix extension run build`), zip it, upload
it in the developer dashboard and submit the listing.

## Day to day

- Run `scripts/verify.sh` before pushing. Commit with Conventional Commits; while Druzhe is `0.x`, `feat:`
  and `fix:` bump the patch and breaking changes bump the minor.
- Merge the Release PR to ship.
- Regenerate CI after editing `dist-workspace.toml`: `dist generate`. Check it with `dist plan`.

## How users install and update

| Channel | Install | Update |
|---|---|---|
| Homebrew | `brew trust turman17/tap`, then `brew install turman17/tap/druzhe` | `brew upgrade druzhe` |
| install script | `install.sh` from the repo, piped to `sh` (see the README) | re-run it |
| npm | `npx -y druzhe mcp` | pinned per release by the manifests |

Then `druzhe connect` registers the MCP server with Claude, Codex and Gemini and installs the Chrome
native host. macOS signing is ad-hoc only; brew and the install script do not set the quarantine flag.
