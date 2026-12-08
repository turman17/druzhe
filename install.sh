#!/bin/sh
# Install Druzhe: download the prebuilt release binaries for this platform (checksum verified),
# fall back to a source build when run from a checkout, then point at `druzhe connect`.
# Re-runnable. Installs the `druzhe` binary.
#
#   curl -fsSL https://raw.githubusercontent.com/turman17/druzhe/main/install.sh | sh
#
# Env: BIN_DST (install dir, default ~/.local/bin), DRUZHE_VERSION (pin a tag like v0.2.0),
#      DRUZHE_FROM_SOURCE=1 or `--from-source` (force building from a checkout),
#      DRUZHE_INSTALL_BINARY_ONLY=1 (skip the final hints).
set -eu

REPO="turman17/druzhe"
BIN_DST="${BIN_DST:-$HOME/.local/bin}"
TMP_ROOT="$(mktemp -d)"
cleanup() { rm -rf "$TMP_ROOT"; }
trap cleanup 0
trap 'exit 1' HUP INT TERM

# Source checkout only if this script really sits in this repo. Under curl|sh, $0 is "sh"
# (not a file) and dirname resolves to the cwd, so require $0 to be a file and the
# repo's own crates/cli/Cargo.toml to be beside it.
SCRIPT_DIR="$(cd "$(dirname "$0")" 2>/dev/null && pwd || true)"
IN_REPO=""
if [ -f "$0" ] && [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/crates/cli/Cargo.toml" ] \
  && grep -q '^name = "bagent"' "$SCRIPT_DIR/crates/cli/Cargo.toml" 2>/dev/null; then
  IN_REPO="$SCRIPT_DIR"
fi

STAGED_DIR=""  # directory holding the freshly built/downloaded binaries

target_triple() {
  case "$(uname -s)/$(uname -m)" in
    Darwin/arm64)  echo "aarch64-apple-darwin" ;;
    Darwin/x86_64) echo "x86_64-apple-darwin" ;;
    Linux/aarch64) echo "aarch64-unknown-linux-gnu" ;;
    Linux/x86_64)  echo "x86_64-unknown-linux-gnu" ;;
    *) echo "" ;;
  esac
}

valid_sha256() {
  [ "${#1}" -eq 64 ] || return 1
  case "$1" in
    *[!0123456789abcdefABCDEF]*) return 1 ;;
  esac
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    digest_output="$(sha256sum "$1")" || return 1
  else
    digest_output="$(shasum -a 256 "$1")" || return 1
  fi
  set -- $digest_output
  valid_sha256 "${1:-}" || return 1
  printf '%s\n' "$1"
}

download_prebuilt() {
  triple="$1"
  dir="$TMP_ROOT/dl"
  # Resolve the latest tag from the release redirect (no GitHub API rate limit).
  if [ -n "${DRUZHE_VERSION:-}" ]; then
    tag="$DRUZHE_VERSION"
  else
    latest_url="$(curl -sIL -o /dev/null -w '%{url_effective}' \
      "https://github.com/$REPO/releases/latest" 2>/dev/null)" || {
      echo "    could not resolve latest release (set DRUZHE_VERSION=vX.Y.Z to pin)"
      return 1
    }
    tag="$(printf '%s\n' "$latest_url" | sed -n 's#.*/releases/tag/##p')"
  fi
  [ -n "$tag" ] || { echo "    could not resolve latest release (set DRUZHE_VERSION=vX.Y.Z to pin)"; return 1; }
  mkdir -p "$dir"
  # The release archive is named after the Cargo package (bagent) and holds the druzhe binary.
  url="https://github.com/$REPO/releases/download/$tag/bagent-$triple.tar.xz"
  echo "==> downloading druzhe $tag ($triple)…"
  curl -fsSL "$url" -o "$dir/d.tar.xz" || return 1
  if curl -fsSL "$url.sha256" -o "$dir/d.sha256" 2>/dev/null && [ -s "$dir/d.sha256" ]; then
    expected_checksum="$(awk 'NF { print $1; exit }' "$dir/d.sha256")" || {
      echo "    could not read checksum — aborting download" >&2
      return 1
    }
    actual_checksum="$(sha256_of "$dir/d.tar.xz")" || {
      echo "    could not calculate checksum — aborting download" >&2
      return 1
    }
    valid_sha256 "$expected_checksum" || {
      echo "    invalid checksum — aborting download" >&2
      return 1
    }
    [ "$expected_checksum" = "$actual_checksum" ] || {
      echo "    checksum mismatch — aborting download" >&2
      return 1
    }
  else
    echo "    checksum unavailable — refusing to install unverifiable artifact" >&2
    return 1
  fi
  tar -xJf "$dir/d.tar.xz" -C "$dir" || {
    echo "    could not extract downloaded archive" >&2
    return 1
  }
  found="$(find "$dir" -type f -name druzhe | head -1)"
  [ -n "$found" ] || {
    echo "    downloaded archive does not contain druzhe" >&2
    return 1
  }
  STAGED_DIR="$(dirname "$found")"
}

build_from_source() {
  [ -n "$IN_REPO" ] || {
    echo "prebuilt unavailable or download failed for $(uname -s)/$(uname -m)" >&2
    echo "source install: cargo install --locked --git https://github.com/$REPO bagent" >&2
    echo "(needs Rust; put ~/.cargo/bin on PATH)" >&2
    exit 1
  }
  echo "==> building druzhe (release)…"
  ( cd "$IN_REPO" && cargo build --locked --release -p bagent )
  STAGED_DIR="$IN_REPO/target/release"
}

stage_one() {
  name="$1"
  [ -f "$STAGED_DIR/$name" ] || return 0
  tmpbin="$BIN_DST/.$name.new.$$"
  cp "$STAGED_DIR/$name" "$tmpbin"
  chmod 0755 "$tmpbin"
  if [ "$(uname -s)" = "Darwin" ]; then
    xattr -d com.apple.quarantine "$tmpbin" 2>/dev/null || true
    # Apple Silicon SIGKILLs unsigned binaries; ad-hoc sign is enough (no Developer ID).
    command -v codesign >/dev/null 2>&1 && codesign --force --sign - "$tmpbin" 2>/dev/null || true
  fi
  if ! "$tmpbin" --version >/dev/null 2>&1; then
    echo "    new $name failed to start on this system; keeping existing installation" >&2
    rm -f "$tmpbin"
    exit 1
  fi
}

# Atomic replace via rename within the same dir: a running daemon keeps the old inode,
# new spawns get the new binary.
commit_one() {
  name="$1"
  tmpbin="$BIN_DST/.$name.new.$$"
  [ -f "$tmpbin" ] || return 0
  mv -f "$tmpbin" "$BIN_DST/$name"
  echo "==> installed binary: $BIN_DST/$name"
}

install_binaries() {
  mkdir -p "$BIN_DST"
  # Check the new binary starts before it replaces the installed one.
  stage_one druzhe
  commit_one druzhe
}

triple="$(target_triple)"
if [ "${1:-}" = "--from-source" ] || [ "${DRUZHE_FROM_SOURCE:-}" = "1" ]; then
  build_from_source
elif [ -n "$triple" ] && download_prebuilt "$triple"; then
  :
else
  echo "==> no prebuilt available (or download failed); falling back to source build…"
  build_from_source
fi

install_binaries
[ "${DRUZHE_INSTALL_BINARY_ONLY:-}" = "1" ] && exit 0

case ":$PATH:" in
  *":$BIN_DST:"*) ;;
  *) echo "    not on PATH yet:     export PATH=\"$BIN_DST:\$PATH\"" ;;
esac
# Like a first run of `druzhe` by hand: in a real terminal, open the dashboard, which connects the
# agents it finds (Claude Code, Codex, Gemini CLI, Antigravity) and shows the result. When this
# script is piped into sh its stdin is the script itself, so the dashboard gets the terminal.
echo
if [ -t 1 ] && [ -r /dev/tty ] && [ "${DRUZHE_NO_UI:-}" != "1" ]; then
  echo "==> opening the Druzhe dashboard to connect your agents…"
  "$BIN_DST/druzhe" </dev/tty
else
  echo "Next, connect Druzhe to your agents and Chrome:"
  echo "    $BIN_DST/druzhe                  # opens the dashboard and connects them"
  echo "    $BIN_DST/druzhe connect --yes    # the same, headless"
  echo "Then add the Druzhe extension to Chrome:"
  echo "    https://chromewebstore.google.com/detail/oemdeijodppippofjpfebpjdbomgocln"
fi
