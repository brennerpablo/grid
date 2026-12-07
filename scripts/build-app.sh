#!/bin/bash
# Builds grid and assembles build/grid.app.
#   scripts/build-app.sh            build only
#   scripts/build-app.sh --install  install to /Applications, link the `grid` command and open the app
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"

echo "→ compilando (release)…"
cargo build --release

APP="build/grid.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/grid "$APP/Contents/MacOS/grid"
cp assets/Info.plist "$APP/Contents/Info.plist"
cp assets/grid.icns "$APP/Contents/Resources/grid.icns"
codesign --force --sign - "$APP" >/dev/null
echo "✓ $APP"

if [[ "${1:-}" == "--install" ]]; then
  # /Applications, like Runbar; ~/Applications if it isn't writable.
  APPS="/Applications"
  [[ -w "$APPS" ]] || APPS="$HOME/Applications"
  DEST="$APPS/grid.app"
  mkdir -p "$APPS"
  # Ask it to quit, so it saves its settings (font size, recent files…); kill it if it won't.
  if pgrep -x grid >/dev/null; then
    osascript -e 'tell application id "local.grid.viewer" to quit' >/dev/null 2>&1 || true
    for _ in 1 2 3 4 5; do pgrep -x grid >/dev/null || break; sleep 0.5; done
    pkill -x grid 2>/dev/null && sleep 0.5 || true
  fi
  rm -rf "$DEST"
  cp -R "$APP" "$DEST"
  # So Finder offers "Abrir com → grid" for spreadsheets right away.
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$DEST"
  echo "✓ instalado em $DEST"

  # `grid arquivo.csv` and `grid --insights arquivo.csv` from the terminal.
  for dir in /opt/homebrew/bin /usr/local/bin "$HOME/.local/bin"; do
    if [[ -d "$dir" && -w "$dir" ]]; then
      if [[ -e "$dir/grid" && ! -L "$dir/grid" ]]; then continue; fi
      ln -sf "$DEST/Contents/MacOS/grid" "$dir/grid"
      echo "✓ comando grid em $dir/grid"
      break
    fi
  done

  open "$DEST"
fi
