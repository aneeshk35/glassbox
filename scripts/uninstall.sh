#!/usr/bin/env bash
# Removes GlassBox for the current user on macOS or Linux.
#
# Runs `glassbox uninstall` (removes everything GlassBox added to the agents' configuration:
# Claude Desktop and Claude Code, unwrapping wrapped MCP servers, Codex, and DeepSeek Harness and
# Codewhale when it connected them; backups of edited files are kept), then deletes the
# binaries, symlinks, GlassBox.app (macOS) and the desktop entry (Linux).
#
# Usage: uninstall.sh [--keep-config] [--remove-data] [--bin-dir DIR] [--app-dir DIR]
set -euo pipefail

NAMES=(glassbox glassbox-app glassbox-mcp glassbox-proxy glassbox-hook)
KEEP_CONFIG=0
REMOVE_DATA=0
BIN_DIR="${HOME}/.local/bin"
APP_DIR="${HOME}/Applications"

step() { printf '\033[36m==>\033[0m %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --keep-config) KEEP_CONFIG=1 ;;
    --remove-data) REMOVE_DATA=1 ;;
    --bin-dir) [[ $# -ge 2 ]] || die "--bin-dir needs a value"; BIN_DIR="$2"; shift ;;
    --app-dir) [[ $# -ge 2 ]] || die "--app-dir needs a value"; APP_DIR="$2"; shift ;;
    -h|--help) sed -n '2,9p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
  shift
done

OS="$(uname -s)"
APP="$APP_DIR/GlassBox.app"

# Find a glassbox binary to run the config cleanup with.
GLASSBOX=""
for cand in "$BIN_DIR/glassbox" "$APP/Contents/MacOS/glassbox" "/Applications/GlassBox.app/Contents/MacOS/glassbox"; do
  if [[ -x "$cand" ]]; then GLASSBOX="$cand"; break; fi
done

# --- 1. Claude configuration ---------------------------------------------------------------------
if [[ "$KEEP_CONFIG" == 0 ]]; then
  if [[ -n "$GLASSBOX" ]]; then
    step "Removing GlassBox from the agents (glassbox uninstall)"
    "$GLASSBOX" uninstall || echo "warning: glassbox uninstall reported a problem; continuing" >&2
  else
    echo "warning: glassbox binary not found; skipping the agents' configuration cleanup" >&2
  fi
fi

# --- 2. Stop the app -----------------------------------------------------------------------------
if command -v pkill >/dev/null 2>&1; then
  pkill -x glassbox-app 2>/dev/null || true
fi

# --- 3. Files ------------------------------------------------------------------------------------
step "Removing binaries from $BIN_DIR"
for n in "${NAMES[@]}"; do
  if [[ -L "$BIN_DIR/$n" || -f "$BIN_DIR/$n" ]]; then
    rm -f "$BIN_DIR/$n"
    echo "    $n"
  fi
done

if [[ "$OS" == Darwin && -d "$APP" ]]; then
  step "Removing $APP"
  rm -rf "$APP"
fi
if [[ "$OS" == Linux ]]; then
  rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/applications/glassbox.desktop"
  for s in 16 32 48 64 128 256 512; do
    rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/${s}x${s}/apps/glassbox.png"
  done
fi

# --- 4. Data -------------------------------------------------------------------------------------
if [[ "$OS" == Darwin ]]; then
  DATA_DIR="$HOME/Library/Application Support/dev.GlassBox.GlassBox"
else
  DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/glassbox"
fi
if [[ "$REMOVE_DATA" == 1 ]]; then
  if [[ -d "$DATA_DIR" ]]; then
    step "Deleting GlassBox data ($DATA_DIR)"
    rm -rf "$DATA_DIR"
  fi
elif [[ -d "$DATA_DIR" ]]; then
  echo "GlassBox data was kept in $DATA_DIR (re-run with --remove-data to delete it)."
fi

echo
printf '\033[32mGlassBox was removed.\033[0m Restart Claude Desktop to finish.\n'
