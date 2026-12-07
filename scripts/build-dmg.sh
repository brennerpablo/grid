#!/bin/bash
# Packs grid into build/grid.dmg: the app and a link to /Applications to drag it onto (make dmg).
# Apple silicon only, signed ad hoc and not notarized (no Developer ID yet): the first time it opens, macOS
# blocks it until System Settings › Privacy & Security › Open Anyway.
set -euo pipefail
cd "$(dirname "$0")/.."

scripts/build-app.sh

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
cp -R build/grid.app "$STAGE/"
ln -s /Applications "$STAGE/Applications"

rm -f build/grid.dmg
hdiutil create -quiet -volname grid -srcfolder "$STAGE" -fs HFS+ -format UDZO build/grid.dmg
echo "✓ build/grid.dmg ($(du -h build/grid.dmg | cut -f1 | tr -d ' '))"
