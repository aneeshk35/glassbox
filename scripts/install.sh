#!/usr/bin/env bash
# Installs GlassBox for the current user on macOS or Linux (no sudo needed).
#
#   macOS: GlassBox.app is installed in one place and updated in place on every run: the existing
#          /Applications/GlassBox.app if there is one, else ~/Applications (or --app-dir). All
#          five binaries live in GlassBox.app/Contents/MacOS; symlinks go to ~/.local/bin.
#          --from-source builds into ~/Applications (or --app-dir) and leaves other copies alone.
#   Linux: the binaries are copied to ~/.local/bin and a desktop entry is added.
#   Both:  the uninstaller is kept as glassbox-uninstall next to the binaries; --autostart
#          starts the app at login (macOS LaunchAgent, Linux ~/.config/autostart entry).
#
# Then `glassbox install` connects Claude Desktop and Claude Code. Every config file it edits is
# backed up next to itself first (<file>.glassbox-backup-<unix-ms>).
#
# Usage: install.sh [--from-source] [--no-hooks | --stream-text] [--desktop-only | --code-only] [--codex]
#                   [--bin-dir DIR] [--app-dir DIR] [--skip-configure] [--autostart]
set -euo pipefail

NAMES=(glassbox glassbox-app glassbox-mcp glassbox-proxy glassbox-hook)
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

FROM_SOURCE=0
SKIP_CONFIGURE=0
DESKTOP_ONLY=0
CODE_ONLY=0
CODEX=0
INSTALL_FLAGS=()
BIN_DIR="${HOME}/.local/bin"
APP_DIR="${HOME}/Applications"

APP_DIR_SET=0
AUTOSTART=0

usage() {
  sed -n '2,16p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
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
    --codex) CODEX=1 ;;
    --skip-configure) SKIP_CONFIGURE=1 ;;
    --bin-dir) [[ $# -ge 2 ]] || die "--bin-dir needs a value"; BIN_DIR="$2"; shift ;;
    --app-dir) [[ $# -ge 2 ]] || die "--app-dir needs a value"; APP_DIR="$2"; APP_DIR_SET=1; shift ;;
    --autostart) AUTOSTART=1 ;;
    -h|--help) usage; exit 0 ;;
    */install.sh)
      # `/Volumes/GlassBox*/install.sh` with two GlassBox disk images mounted runs the first one
      # with the second one's path as its argument.
      die "unexpected argument: $1
Two GlassBox installers matched (is an older GlassBox disk image still mounted?). Eject the old
one, or run the new installer by its full path, e.g. \"/Volumes/GlassBox <version>/install.sh\"" ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
  shift
done

if [[ "$DESKTOP_ONLY" == 1 && "$CODE_ONLY" == 1 ]]; then
  die "--desktop-only and --code-only are mutually exclusive (omit both to connect both)"
fi
if [[ "$DESKTOP_ONLY" == 1 ]]; then INSTALL_FLAGS+=(--desktop); fi
if [[ "$CODE_ONLY" == 1 ]]; then INSTALL_FLAGS+=(--code); fi
if [[ "$CODEX" == 1 ]]; then
  # A target flag limits `glassbox install` to the named targets: keep Desktop and Code too.
  if [[ "$DESKTOP_ONLY" == 0 && "$CODE_ONLY" == 0 ]]; then INSTALL_FLAGS+=(--desktop --code); fi
  INSTALL_FLAGS+=(--codex)
fi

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

is_glassbox_app() { has_all_bins "$1/Contents/MacOS"; }

# macOS: the one place GlassBox.app lives. An explicit --app-dir wins; otherwise a copy already in
# /Applications (dragged there from the disk image) is the install and is updated in place, so
# replacing it later in Finder also updates what the hooks, MCP server and CLI symlinks run.
# A --from-source build is a developer's own: it goes to ~/Applications (or --app-dir) and never
# replaces or removes the signed release app in /Applications.
APP=""
if [[ "$OS" == Darwin ]]; then
  if [[ "$APP_DIR_SET" == 0 && "$FROM_SOURCE" == 0 ]] && is_glassbox_app "/Applications/GlassBox.app"; then
    APP_DIR="/Applications"
  fi
  APP="$APP_DIR/GlassBox.app"
fi

# macOS: a new GlassBox.app is put together next to the target ($NEW_APP) and swapped in by
# renames, so a failure at any point leaves the old app working. The temporary copy is removed
# if the script stops early.
NEW_APP=""
# Set when an earlier install's binaries were replaced: a running Claude Desktop keeps the old
# glassbox-mcp until it restarts, so `glassbox install` lists that step even for an unchanged config.
REPLACED=0
cleanup_new_app() {
  if [[ -n "$NEW_APP" && -e "$NEW_APP" ]]; then rm -rf "$NEW_APP"; fi
}
trap cleanup_new_app EXIT

# Replaces $APP with the bundle $NEW_APP: the old app is moved aside, the new one moved in, and only
# then is the old one deleted. If the new one cannot be moved in, the old one is moved back.
swap_in_app() {
  local old="$APP_DIR/.GlassBox.app.old.$$"
  rm -rf "$old"
  if [[ -e "$APP" || -L "$APP" ]]; then
    mv "$APP" "$old" || die "cannot replace $APP; move it to the Trash and run this installer again"
    REPLACED=1
  fi
  if ! mv "$NEW_APP" "$APP"; then
    if [[ -e "$old" || -L "$old" ]] && ! mv "$old" "$APP"; then
      die "cannot move the new GlassBox.app into $APP_DIR, nor the old one back; it is at $old"
    fi
    die "cannot move the new GlassBox.app into $APP_DIR; the old one was kept"
  fi
  NEW_APP=""
  if [[ -e "$old" || -L "$old" ]]; then
    rm -rf "$old" || echo "    could not remove the old copy at $old; move it to the Trash yourself" >&2
  fi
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
    # The disk image's app (a new version) first, then the installed one (a re-run).
    for cand in "$SCRIPT_DIR/GlassBox.app" "$APP"; do
      if is_glassbox_app "$cand"; then SRC_APP="$cand"; break; fi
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
  if [[ -n "$SRC_APP" && "$SRC_APP" != "$APP" ]]; then
    if [[ -e "$APP" ]]; then step "Updating $APP"; else step "Installing GlassBox.app to $APP_DIR"; fi
    mkdir -p "$APP_DIR"
    # Copy next to the target first, then swap, so a failed copy leaves the old app working.
    NEW_APP="$APP_DIR/.GlassBox.app.installing.$$"
    rm -rf "$NEW_APP"
    if ! cp -R "$SRC_APP" "$NEW_APP"; then
      rm -rf "$NEW_APP"
      die "cannot write to $APP_DIR. Drag GlassBox.app from the disk image onto $APP in Finder, then run this installer again"
    fi
    swap_in_app
  elif [[ -z "$SRC_APP" ]]; then
    step "Assembling GlassBox.app in $APP_DIR"
    mkdir -p "$APP_DIR"
    NEW_APP="$APP_DIR/.GlassBox.app.installing.$$"
    rm -rf "$NEW_APP"
    mkdir -p "$NEW_APP/Contents/MacOS" "$NEW_APP/Contents/Resources" ||
      die "cannot write to $APP_DIR; choose another folder with --app-dir"
    for n in "${NAMES[@]}"; do
      install -m 0755 "$SRC_BIN/$n" "$NEW_APP/Contents/MacOS/$n"
    done
    PLIST="$REPO_ROOT/packaging/macos/Info.plist"
    [[ -f "$PLIST" ]] || PLIST="$SCRIPT_DIR/Info.plist"
    if [[ -f "$PLIST" ]]; then
      sed "s/__VERSION__/$(workspace_version)/g" "$PLIST" > "$NEW_APP/Contents/Info.plist"
    fi
    # The app icon, as scripts/package-macos.sh builds it.
    ICON_SRC="$REPO_ROOT/packaging/icons"
    if [[ -f "$NEW_APP/Contents/Info.plist" && -f "$ICON_SRC/glassbox-1024.png" ]] &&
      command -v iconutil >/dev/null 2>&1; then
      ICON_TMP="$(mktemp -d)"
      mkdir -p "$ICON_TMP/GlassBox.iconset"
      for s in 16 32 128 256 512; do
        cp "$ICON_SRC/glassbox-$s.png" "$ICON_TMP/GlassBox.iconset/icon_${s}x${s}.png"
        cp "$ICON_SRC/glassbox-$((s * 2)).png" "$ICON_TMP/GlassBox.iconset/icon_${s}x${s}@2x.png"
      done
      if iconutil --convert icns --output "$NEW_APP/Contents/Resources/GlassBox.icns" "$ICON_TMP/GlassBox.iconset"; then
        /usr/libexec/PlistBuddy -c "Add :CFBundleIconFile string GlassBox" "$NEW_APP/Contents/Info.plist" >/dev/null 2>&1 || true
      fi
      rm -rf "$ICON_TMP"
    fi
    if command -v codesign >/dev/null 2>&1; then
      codesign --force --deep -s - "$NEW_APP" >/dev/null 2>&1 || echo "    (ad-hoc codesign failed; the app still runs locally)"
    fi
    swap_in_app
  fi
  # The user explicitly chose to install this copy: clear the download quarantine flag, so
  # Gatekeeper does not block the app or the hook and MCP binaries the agents start from it.
  xattr -dr com.apple.quarantine "$APP" 2>/dev/null || true
  # One copy only: an older install in the other default location would keep showing up in
  # Launchpad and Spotlight (an explicit --app-dir, or a --from-source build, leaves other copies
  # alone).
  for other in "$HOME/Applications/GlassBox.app" "/Applications/GlassBox.app"; do
    if [[ "$other" == "$APP" ]] || ! is_glassbox_app "$other"; then continue; fi
    if [[ "$APP_DIR_SET" == 0 && "$FROM_SOURCE" == 0 ]]; then
      step "Removing the older copy at $other (GlassBox now lives in $APP)"
      rm -rf "$other" || echo "    could not remove $other; move it to the Trash yourself" >&2
    else
      echo "    note: another GlassBox.app is at $other; the agents now use $APP" >&2
    fi
  done
  CONFIG_BIN_DIR="$APP/Contents/MacOS"
  step "Linking the command line tools into $BIN_DIR"
  for n in "${NAMES[@]}"; do
    ln -sf "$CONFIG_BIN_DIR/$n" "$BIN_DIR/$n"
  done
else
  step "Installing binaries to $BIN_DIR"
  for n in "${NAMES[@]}"; do
    # Write to a temp name and rename, so a running glassbox-mcp/app keeps its (old) inode.
    if [[ -e "$BIN_DIR/$n" ]]; then REPLACED=1; fi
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
StartupWMClass=glassbox
EOF
  # The icon, in the user's hicolor theme (from the release archive, or the source tree).
  ICON_SRC=""
  for cand in "$SCRIPT_DIR/icons" "$REPO_ROOT/packaging/icons"; do
    if [[ -f "$cand/glassbox-256.png" ]]; then ICON_SRC="$cand"; break; fi
  done
  if [[ -n "$ICON_SRC" ]]; then
    ICON_THEME="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
    for s in 16 32 48 64 128 256 512; do
      if [[ -f "$ICON_SRC/glassbox-$s.png" ]]; then
        mkdir -p "$ICON_THEME/${s}x${s}/apps"
        install -m 0644 "$ICON_SRC/glassbox-$s.png" "$ICON_THEME/${s}x${s}/apps/glassbox.png"
      fi
    done
    echo "Icon=glassbox" >> "$DESKTOP_DIR/glassbox.desktop"
  fi
fi

# --- 2b. Uninstaller and autostart ---------------------------------------------------------------
# The uninstaller stays next to the binaries as `glassbox-uninstall` (it removes itself).
if [[ -f "$SCRIPT_DIR/uninstall.sh" ]]; then
  install -m 0755 "$SCRIPT_DIR/uninstall.sh" "$BIN_DIR/.glassbox-uninstall.new"
  mv -f "$BIN_DIR/.glassbox-uninstall.new" "$BIN_DIR/glassbox-uninstall"
fi

xml_escape() { printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g'; }

AUTOSTART_FILE=""
if [[ "$AUTOSTART" == 1 ]]; then
  if [[ "$OS" == Darwin ]]; then
    # A LaunchAgent that opens the app once at login (no KeepAlive: quitting it stays quit).
    AUTOSTART_FILE="$HOME/Library/LaunchAgents/dev.glassbox.app.plist"
    mkdir -p "$(dirname "$AUTOSTART_FILE")"
    cat > "$AUTOSTART_FILE" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>dev.glassbox.app</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/bin/open</string>
    <string>-a</string>
    <string>$(xml_escape "$APP")</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
</dict>
</plist>
EOF
  else
    AUTOSTART_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
    AUTOSTART_FILE="$AUTOSTART_DIR/glassbox.desktop"
    mkdir -p "$AUTOSTART_DIR"
    { cat "$DESKTOP_DIR/glassbox.desktop"; echo "X-GNOME-Autostart-enabled=true"; } > "$AUTOSTART_FILE"
  fi
  step "GlassBox will start when you log in ($AUTOSTART_FILE)"
fi

# --- 3. Connect Claude ---------------------------------------------------------------------------
if [[ "$SKIP_CONFIGURE" == 0 ]]; then
  step "Connecting Claude (glassbox install)"
  if [[ "$REPLACED" == 1 ]]; then INSTALL_FLAGS+=(--binaries-replaced); fi
  if ! "$CONFIG_BIN_DIR/glassbox" install --bin-dir "$CONFIG_BIN_DIR" ${INSTALL_FLAGS[@]+"${INSTALL_FLAGS[@]}"}; then
    die "glassbox install reported a problem; run '$CONFIG_BIN_DIR/glassbox doctor' for details"
  fi
fi

# --- 4. Next steps -------------------------------------------------------------------------------
# The steps that make something appear (restart Claude Desktop, /glassbox on, trusting the Codex
# hooks) depend on what `glassbox install` did, which only it knows (choices of an earlier install
# it kept, Codex already connected, a config already up to date): it lists them itself, just above.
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
  next "Do the steps 'glassbox install' listed above: they make your chats show up in GlassBox."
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
echo "  Optional: glassbox wrap --all   (watch your other Claude Desktop MCP servers too)"
echo
if [[ "$OS" == Darwin ]]; then
  echo "Start the app from Launchpad or Spotlight (GlassBox, in $APP_DIR) or with: glassbox launch"
  echo "To upgrade later, run the new version's install.sh; it updates $APP in place."
else
  echo "Start the app from your applications menu (GlassBox) or with: glassbox launch"
fi
if [[ -z "$AUTOSTART_FILE" ]]; then
  echo "Tip: re-run with --autostart to start GlassBox at login, so alerts keep working after a reboot."
fi
if [[ -x "$BIN_DIR/glassbox-uninstall" ]]; then
  echo "To uninstall: $BIN_DIR/glassbox-uninstall"
fi
