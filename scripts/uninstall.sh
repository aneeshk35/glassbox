#!/usr/bin/env bash
# Removes GlassBox for the current user on macOS or Linux.
#
# Runs `glassbox uninstall` (removes everything GlassBox added to the agents' configuration:
# Claude Desktop and Claude Code, unwrapping wrapped MCP servers, Codex, and DeepSeek Harness and
# Codewhale when it connected them; backups of edited files are kept), then deletes the
# binaries, symlinks, GlassBox.app (macOS), the desktop entry (Linux), the login item
# (--autostart) and this uninstaller's installed copy, glassbox-uninstall.
#
# If the configuration cleanup fails, nothing is deleted (so no agent is left pointing at a
# missing file); fix the reported problem and run it again, or pass --force.
#
# Usage: uninstall.sh [--keep-config] [--remove-data] [--force] [--bin-dir DIR] [--app-dir DIR]
set -euo pipefail

NAMES=(glassbox glassbox-app glassbox-mcp glassbox-proxy glassbox-hook)
KEEP_CONFIG=0
REMOVE_DATA=0
FORCE=0
BIN_DIR="${HOME}/.local/bin"
BIN_DIR_SET=0
APP_DIR="${HOME}/Applications"
APP_DIR_SET=0

step() { printf '\033[36m==>\033[0m %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --keep-config) KEEP_CONFIG=1 ;;
    --remove-data) REMOVE_DATA=1 ;;
    --force) FORCE=1 ;;
    --bin-dir) [[ $# -ge 2 ]] || die "--bin-dir needs a value"; BIN_DIR="$2"; BIN_DIR_SET=1; shift ;;
    --app-dir) [[ $# -ge 2 ]] || die "--app-dir needs a value"; APP_DIR="$2"; APP_DIR_SET=1; shift ;;
    -h|--help) sed -n '2,13p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
  shift
done

# The installed copy (glassbox-uninstall, next to the binaries) knows where it was installed.
SELF="${BASH_SOURCE[0]}"
if [[ "$BIN_DIR_SET" == 0 && "$(basename "$SELF")" == glassbox-uninstall ]]; then
  BIN_DIR="$(cd "$(dirname "$SELF")" && pwd)"
fi

OS="$(uname -s)"

has_all_bins() {
  local dir="$1" n
  [[ -d "$dir" ]] || return 1
  for n in "${NAMES[@]}"; do
    [[ -f "$dir/$n" ]] || return 1
  done
}

# macOS: every GlassBox.app to remove. The one the CLI symlinks point at (wherever install.sh put
# it), the one in --app-dir / ~/Applications, and (unless --app-dir was given) /Applications.
APPS=()
add_app() {
  local a="$1" x
  has_all_bins "$a/Contents/MacOS" || return 0
  for x in ${APPS[@]+"${APPS[@]}"}; do [[ "$x" == "$a" ]] && return 0; done
  APPS+=("$a")
}
if [[ "$OS" == Darwin ]]; then
  if [[ -L "$BIN_DIR/glassbox" ]]; then
    TARGET="$(readlink "$BIN_DIR/glassbox")"
    case "$TARGET" in
      */GlassBox.app/Contents/MacOS/glassbox) add_app "${TARGET%/Contents/MacOS/glassbox}" ;;
    esac
  fi
  add_app "$APP_DIR/GlassBox.app"
  if [[ "$APP_DIR_SET" == 0 ]]; then add_app "/Applications/GlassBox.app"; fi
fi

# A glassbox binary to run the config cleanup with.
GLASSBOX=""
CANDIDATES=("$BIN_DIR/glassbox")
for a in ${APPS[@]+"${APPS[@]}"}; do CANDIDATES+=("$a/Contents/MacOS/glassbox"); done
for cand in "${CANDIDATES[@]}"; do
  if [[ -x "$cand" ]]; then GLASSBOX="$cand"; break; fi
done

# Anything that would be deleted below (and that an agent's config may still point at).
HAVE_FILES=0
for n in "${NAMES[@]}"; do
  if [[ -f "$BIN_DIR/$n" ]]; then HAVE_FILES=1; fi
done
if [[ ${#APPS[@]} -gt 0 ]]; then HAVE_FILES=1; fi

# --- 1. Claude configuration ---------------------------------------------------------------------
if [[ "$KEEP_CONFIG" == 0 ]]; then
  PROBLEM=""
  if [[ -n "$GLASSBOX" ]]; then
    step "Removing GlassBox from the agents (glassbox uninstall)"
    if ! "$GLASSBOX" uninstall; then
      PROBLEM="glassbox uninstall reported a problem (details above)."
    fi
  elif [[ "$HAVE_FILES" == 1 ]]; then
    PROBLEM="no runnable glassbox binary was found, so the agents' configuration could not be cleaned up."
  else
    echo "warning: no GlassBox binaries in $BIN_DIR; skipping the agents' configuration cleanup (pass --bin-dir/--app-dir if you installed elsewhere)" >&2
  fi
  if [[ -n "$PROBLEM" ]]; then
    if [[ "$FORCE" == 0 ]]; then
      {
        echo
        echo "$PROBLEM"
        echo "No files were deleted, so Claude Code, Codex and Claude Desktop are not left pointing at"
        echo "missing GlassBox binaries. Fix the problem above (every edited config has"
        echo ".glassbox-backup-<unix-ms> copies next to it; 'glassbox doctor' shows what is still"
        echo "connected), then run this again. --force removes the files anyway."
      } >&2
      exit 1
    fi
    echo "warning: $PROBLEM Continuing because of --force: the agents may still point at the deleted binaries." >&2
  fi
else
  echo "warning: --keep-config: the agents' configs were left as they are and may still point at the GlassBox binaries deleted below." >&2
fi

# --- 2. Stop the app -----------------------------------------------------------------------------
# Only the app. glassbox-proxy processes run other MCP servers for Claude Desktop and are left
# alone; on macOS and Linux they keep running from the deleted file until Claude Desktop restarts.
if command -v pkill >/dev/null 2>&1; then
  pkill -x glassbox-app 2>/dev/null || true
fi

# --- 3. Files ------------------------------------------------------------------------------------
step "Removing binaries from $BIN_DIR"
for n in "${NAMES[@]}" glassbox-uninstall; do
  if [[ -L "$BIN_DIR/$n" || -f "$BIN_DIR/$n" ]]; then
    rm -f "$BIN_DIR/$n"
    echo "    $n"
  fi
done

LEFT=()
for a in ${APPS[@]+"${APPS[@]}"}; do
  step "Removing $a"
  rm -rf "$a" 2>/dev/null || LEFT+=("$a")
done

if [[ "$OS" == Darwin ]]; then
  AGENT="$HOME/Library/LaunchAgents/dev.glassbox.app.plist"
  if [[ -f "$AGENT" ]]; then
    step "Removing the login item ($AGENT)"
    launchctl bootout "gui/$(id -u)/dev.glassbox.app" 2>/dev/null || true
    rm -f "$AGENT"
  fi
fi
if [[ "$OS" == Linux ]]; then
  rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/applications/glassbox.desktop"
  AUTOSTART="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/glassbox.desktop"
  if [[ -f "$AUTOSTART" ]]; then
    step "Removing the login item ($AUTOSTART)"
    rm -f "$AUTOSTART"
  fi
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
if [[ ${#LEFT[@]} -gt 0 ]]; then
  echo "Could not remove (move it to the Trash yourself):"
  for a in "${LEFT[@]}"; do echo "    $a"; done
  echo
fi
printf '\033[32mGlassBox was removed.\033[0m Restart Claude Desktop to finish.\n'
