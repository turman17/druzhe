#!/usr/bin/env bash
# Regenerates the toolbar icons (static/icons/{idle,active,attention}-{16,32,48,128}.png) from
# the Druzhe mark in the brand colours of design/tokens.css. Needs rsvg-convert (librsvg).
set -euo pipefail
cd "$(dirname "$0")/.."

TEAL=#0F766E      # --druzhe-teal-600, the brand fill
LIVE=#2DD4BF      # --druzhe-teal-400: attached, working
AMBER=#D97706     # --druzhe-amber-600: needs you

# The mark from static/img/mark.svg, inset so the dot can sit on its corner.
mark() {
  cat <<SVG
<g transform="translate(1.5 2.5) scale(0.86)">
  <path d="M23 0H9C4.03 0 0 4.03 0 9V23C0 27.97 4.03 32 9 32H23C27.97 32 32 27.97 32 23V9C32 4.03 27.97 0 23 0Z" fill="$TEAL"/>
  <path d="M9 7.5L23.5 15.6L17.1 17.05L13.7 24L9 7.5Z" fill="white" stroke="white" stroke-linejoin="round"/>
  <circle cx="24" cy="24" r="3" fill="white"/>
</g>
SVG
}

svg() {
  printf '<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32">%s%s</svg>' "$(mark)" "$1"
}

idle=$(svg "")
active=$(svg "<circle cx=\"25.5\" cy=\"6.5\" r=\"5.5\" fill=\"$LIVE\" stroke=\"white\" stroke-width=\"1.5\"/>")
attention=$(svg "<circle cx=\"25.5\" cy=\"6.5\" r=\"6\" fill=\"$AMBER\" stroke=\"white\" stroke-width=\"1.5\"/><rect x=\"24.6\" y=\"2.9\" width=\"1.8\" height=\"4.6\" rx=\"0.9\" fill=\"white\"/><circle cx=\"25.5\" cy=\"9.4\" r=\"1\" fill=\"white\"/>")

for name in idle active attention; do
  for size in 16 32 48 128; do
    printf '%s' "${!name}" | rsvg-convert -w "$size" -h "$size" -o "static/icons/$name-$size.png"
  done
done
echo "wrote static/icons/{idle,active,attention}-{16,32,48,128}.png"
