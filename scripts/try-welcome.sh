#!/usr/bin/env bash
# Try the extension's setup page as a brand-new user would see it, without touching your Chrome.
# Opens Chrome for Testing with a fresh throwaway profile and the unpacked extension: Druzhe isn't
# set up for that profile, so the page shows "Install the Druzhe program". Then:
#   scripts/try-welcome.sh link     # "install" Druzhe for that profile; the page turns green by itself
#   scripts/try-welcome.sh clean    # close it and delete the throwaway profile
set -euo pipefail
cd "$(dirname "$0")/.."
dir="${TMPDIR:-/tmp}/druzhe-try-welcome"
app=$(find "$PWD/.cache/chrome" -maxdepth 4 -name 'Google Chrome for Testing.app' | head -1)
host="$HOME/Library/Application Support/Google/Chrome for Testing/NativeMessagingHosts/com.druzhe.bridge.json"

case "${1:-open}" in
  open)
    [ -n "$app" ] || { echo "no Chrome for Testing in .cache/chrome; run scripts/e2e.sh once" >&2; exit 1; }
    [ -f extension/dist/welcome.js ] || npm --prefix extension run build
    rm -rf "$dir"; mkdir -p "$dir"
    open -na "$app" --args --user-data-dir="$dir" --no-first-run --no-default-browser-check \
      --load-extension="$PWD/extension/dist"
    echo "Opened. The setup page should show: Install the Druzhe program."
    echo "Next: scripts/try-welcome.sh link"
    ;;
  link)
    [ -f "$host" ] || druzhe setup >/dev/null
    mkdir -p "$dir/NativeMessagingHosts"
    cp "$host" "$dir/NativeMessagingHosts/"
    echo "Linked. Within a couple of seconds the page turns green: Druzhe is installed and linked."
    ;;
  clean)
    pkill -f -- "--user-data-dir=$dir" || true
    rm -rf "$dir"
    echo "Closed and removed the throwaway profile."
    ;;
  *) sed -n '2,6p' "$0"; exit 2 ;;
esac
