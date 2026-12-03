#!/usr/bin/env bash
# Builds the extension and zips it for the Chrome Web Store: pack/druzhe-<version>.zip.
# The store assigns its own key, so the zip leaves out the manifest "key" that pins the
# unpacked id; the native host manifest must allow the store id as well (see docs/store-listing.md).
set -euo pipefail
cd "$(dirname "$0")/.."

npm ci --silent
npm test --silent
npm run build --silent

version=$(node -p 'require("./dist/manifest.json").version')
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp -R dist/. "$stage/"
node -e '
  const fs = require("fs"), p = process.argv[1];
  const m = JSON.parse(fs.readFileSync(p, "utf8"));
  delete m.key;
  fs.writeFileSync(p, JSON.stringify(m, null, 2) + "\n");
' "$stage/manifest.json"

mkdir -p pack
out="$PWD/pack/druzhe-$version.zip"
rm -f "$out"
(cd "$stage" && zip -qrX "$out" . -x '.*')
echo "wrote $out ($(du -h "$out" | cut -f1))"
