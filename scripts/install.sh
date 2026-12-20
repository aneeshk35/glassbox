#!/usr/bin/env bash
# Installs GlassBox for the current user on macOS or Linux (no sudo needed).
#
#   macOS: GlassBox.app goes to ~/Applications (all five binaries live in
#          GlassBox.app/Contents/MacOS) and symlinks to them are created in ~/.local/bin.
#   Linux: the binaries are copied to ~/.local/bin and a desktop entry is added.
#
# Then `glassbox install` connects Claude Desktop and Claude Code. Every config file it edits is
# backed up next to itself first (<file>.glassbox-backup-<unix-ms>).
#
# Usage: install.sh [--from-source] [--no-hooks | --stream-text] [--desktop-only | --code-only]
#                   [--bin-dir DIR] [--app-dir DIR] [--skip-configure]
set -euo pipefail

NAMES=(glassbox glassbox-app glassbox-mcp glassbox-proxy glassbox-hook)
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

FROM_SOURCE=0
SKIP_CONFIGURE=0
DESKTOP_ONLY=0
CODE_ONLY=0
INSTALL_FLAGS=()
BIN_DIR="${HOME}/.local/bin"
APP_DIR="${HOME}/Applications"

usage() {
  sed -n '2,12p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

step() { printf '\033[36m==>\033[0m %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --from-source) FROM_SOURCE=1 ;;
    --no-hooks) INSTALL_FLAGS+=(--no-hooks) ;;
    --stream-text) INSTALL_FLAGS+=(--stream-text) ;;
    --desktop-only) DESKTOP_ONLY=1 ;;
    --code-only) CODE_ONLY=1 ;;
    --skip-configure) SKIP_CONFIGURE=1 ;;
    --bin-dir) [[ $# -ge 2 ]] || die "--bin-dir needs a value"; BIN_DIR="$2"; shift ;;
    --app-dir) [[ $# -ge 2 ]] || die "--app-dir needs a value"; APP_DIR="$2"; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
  shift
done

if [[ "$DESKTOP_ONLY" == 1 && "$CODE_ONLY" == 1 ]]; then
  die "--desktop-only and --code-only are mutually exclusive (omit both to connect both)"
fi
if [[ "$DESKTOP_ONLY" == 1 ]]; then INSTALL_FLAGS+=(--desktop); fi
if [[ "$CODE_ONLY" == 1 ]]; then INSTALL_FLAGS+=(--code); fi

OS="$(uname -s)"
case "$OS" in
  Darwin|Linux) ;;
  *) die "unsupported OS '$OS' (use scripts/install.ps1 on Windows)" ;;
esac

has_all_bins() {
  local dir="$1" n
  [[ -d "$dir" ]] || return 1
  for n in "${NAMES[@]}"; do
    [[ -f "$dir/$n" && -x "$dir/$n" ]] || return 1
  done
}

workspace_version() {
  local v=""
  if [[ -f "$REPO_ROOT/Cargo.toml" ]]; then
    v="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' "$REPO_ROOT/Cargo.toml" | head -n 1)"
  fi
  printf '%s' "${v:-0.0.0}"
}

# --- 1. Find or build the binaries ---------------------------------------------------------------
SRC_BIN=""
SRC_APP=""
if [[ "$FROM_SOURCE" == 1 ]]; then
  [[ -f "$REPO_ROOT/Cargo.toml" ]] || die "--from-source: no Cargo.toml in $REPO_ROOT"
  command -v cargo >/dev/null 2>&1 || die "cargo not found; install Rust from https://rustup.rs"
  step "Building GlassBox (cargo build --release)"
  (cd "$REPO_ROOT" && cargo build --release --workspace)
  SRC_BIN="${CARGO_TARGET_DIR:-$REPO_ROOT/target}/release"
  has_all_bins "$SRC_BIN" || die "build finished but binaries are missing in $SRC_BIN"
else
  if [[ "$OS" == Darwin ]]; then
    for cand in "$SCRIPT_DIR/GlassBox.app" "$APP_DIR/GlassBox.app" "/Applications/GlassBox.app"; do
      if has_all_bins "$cand/Contents/MacOS"; then SRC_APP="$cand"; break; fi
    done
  fi
  if [[ -z "$SRC_APP" ]]; then
    for cand in "$SCRIPT_DIR" "$SCRIPT_DIR/bin" "$PWD/bin"; do
      if has_all_bins "$cand"; then SRC_BIN="$cand"; break; fi
    done
  fi
  [[ -n "$SRC_APP" || -n "$SRC_BIN" ]] ||
    die "prebuilt GlassBox binaries not found next to this script; download a release or use --from-source"
fi

# --- 2. Put them in place ------------------------------------------------------------------------
mkdir -p "$BIN_DIR"
CONFIG_BIN_DIR=""   # the directory `glassbox install` writes into Claude's configs

if [[ "$OS" == Darwin ]]; then
  APP="$APP_DIR/GlassBox.app"
  if [[ -n "$SRC_APP" && "$SRC_APP" != "$APP" ]]; then
    case "$SRC_APP" in
      /Applications/GlassBox.app) APP="$SRC_APP" ;;  # already installed system-wide: use in place
      *)
        step "Installing GlassBox.app to $APP_DIR"
        mkdir -p "$APP_DIR"
        rm -rf "$APP"
        cp -R "$SRC_APP" "$APP"
        ;;
    esac
  elif [[ -z "$SRC_APP" ]]; then
    step "Assembling GlassBox.app in $APP_DIR"
    mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
    for n in "${NAMES[@]}"; do
      install -m 0755 "$SRC_BIN/$n" "$APP/Contents/MacOS/$n"
    done
    PLIST="$REPO_ROOT/packaging/macos/Info.plist"
    [[ -f "$PLIST" ]] || PLIST="$SCRIPT_DIR/Info.plist"
    if [[ -f "$PLIST" ]]; then
      sed "s/__VERSION__/$(workspace_version)/g" "$PLIST" > "$APP/Contents/Info.plist"
    fi
    if command -v codesign >/dev/null 2>&1; then
      codesign --force --deep -s - "$APP" >/dev/null 2>&1 || echo "    (ad-hoc codesign failed; the app still runs locally)"
    fi
  fi
  # The user explicitly chose to install this copy: clear the download quarantine flag.
  xattr -dr com.apple.quarantine "$APP" 2>/dev/null || true
  CONFIG_BIN_DIR="$APP/Contents/MacOS"
  step "Linking the command line tools into $BIN_DIR"
  for n in "${NAMES[@]}"; do
    ln -sf "$CONFIG_BIN_DIR/$n" "$BIN_DIR/$n"
  done
else
  step "Installing binaries to $BIN_DIR"
  for n in "${NAMES[@]}"; do
    # Write to a temp name and rename, so a running glassbox-mcp/app keeps its (old) inode.
    install -m 0755 "$SRC_BIN/$n" "$BIN_DIR/.$n.new"
    mv -f "$BIN_DIR/.$n.new" "$BIN_DIR/$n"
    echo "    $n"
  done
  CONFIG_BIN_DIR="$BIN_DIR"
  DESKTOP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  mkdir -p "$DESKTOP_DIR"
  APP_EXE="$BIN_DIR/glassbox-app"
  # Desktop Entry spec: an Exec argument with spaces or reserved characters must be double-quoted,
  # with \ " ` $ backslash-escaped inside the quotes and a literal % written as %%. The string
  # value itself then escapes each backslash once more. TryExec is a plain string value.
  EXEC_ARG="$(printf '%s' "$APP_EXE" | sed -e 's/[\\"`$]/\\&/g' -e 's/%/%%/g' -e 's/\\/\\\\/g')"
  TRY_EXEC="$(printf '%s' "$APP_EXE" | sed -e 's/\\/\\\\/g')"
  cat > "$DESKTOP_DIR/glassbox.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=GlassBox
Comment=Watch Claude work, live
TryExec=$TRY_EXEC
Exec="$EXEC_ARG"
Terminal=false
Categories=Development;
EOF
fi

# --- 3. Connect Claude ---------------------------------------------------------------------------
if [[ "$SKIP_CONFIGURE" == 0 ]]; then
  step "Connecting Claude (glassbox install)"
  if ! "$CONFIG_BIN_DIR/glassbox" install --bin-dir "$CONFIG_BIN_DIR" ${INSTALL_FLAGS[@]+"${INSTALL_FLAGS[@]}"}; then
    die "glassbox install reported a problem; run '$CONFIG_BIN_DIR/glassbox doctor' for details"
  fi
fi

# --- 4. Next steps -------------------------------------------------------------------------------
# The steps that make something appear: a chat shows in GlassBox only once it is turned on.
NEXT_HOOKS=1
for f in ${INSTALL_FLAGS[@]+"${INSTALL_FLAGS[@]}"}; do
  if [[ "$f" == --no-hooks ]]; then NEXT_HOOKS=0; fi
done
case ":$PATH:" in
  *":$BIN_DIR:"*) GB="glassbox" ;;
  *) GB="$BIN_DIR/glassbox"
     if [[ "$GB" == *" "* ]]; then GB="'$GB'"; fi ;;
esac
N=0
next() { N=$((N + 1)); echo "  $N. $*"; }
echo
printf '\033[32mGlassBox is installed.\033[0m\n\n'
echo "Next steps:"
if [[ "$SKIP_CONFIGURE" == 1 ]]; then
  next "Connect your agents: $GB install"
else
  if [[ "$CODE_ONLY" == 0 ]]; then
    if [[ "$OS" == Darwin ]]; then
      next "Claude Desktop: quit it completely (Claude menu -> Quit, or Cmd+Q) and open it again."
    else
      next "Claude Desktop (if you use it): restart it."
    fi
  fi
  if [[ "$DESKTOP_ONLY" == 0 && "$NEXT_HOOKS" == 1 ]]; then
    next "Claude Code: start a new session and type /glassbox on to show it in GlassBox."
    if [[ "$CODE_ONLY" == 0 && -d "${CODEX_HOME:-$HOME/.codex}" ]]; then
      next "Codex: trust GlassBox's hooks once (Settings -> Hooks, or /hooks), then type \$glassbox on in a chat."
    fi
  fi
fi
next "See it work: $GB demo"
next "Check the setup: $GB doctor"
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *)
    echo "     ($BIN_DIR is not on your PATH. To type plain 'glassbox', add this to your shell profile:"
    echo "        export PATH=\"$BIN_DIR:\$PATH\")"
    ;;
esac
