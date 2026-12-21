#!/usr/bin/env bash
# Builds the macOS release artifacts (run on macOS with Xcode command line tools):
#
#   dist/GlassBox.app                               universal (arm64 + x86_64), ad-hoc signed
#   dist/GlassBox-<version>-macos-universal.dmg     the app, an Applications symlink, install.sh,
#                                                   uninstall.sh, README.md, LICENSE,
#                                                   THIRD_PARTY_LICENSES.md, CHANGELOG.md,
#                                                   docs/*.md and docs/images
#   dist/glassbox-<version>-macos.mcpb              Claude Desktop extension (MCP server, LICENSE,
#                                                   THIRD_PARTY_LICENSES.md)
#
# Usage: scripts/package-macos.sh [--skip-build]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

SKIP_BUILD=0
[[ "${1:-}" == "--skip-build" ]] && SKIP_BUILD=1

[[ "$(uname -s)" == Darwin ]] || { echo "error: package-macos.sh must run on macOS" >&2; exit 1; }
for tool in lipo codesign hdiutil zip iconutil; do
  command -v "$tool" >/dev/null 2>&1 || { echo "error: '$tool' not found" >&2; exit 1; }
done

NAMES=(glassbox glassbox-app glassbox-mcp glassbox-proxy glassbox-hook)
TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
VERSION="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)"
[[ -n "$VERSION" ]] || { echo "error: cannot read the workspace version from Cargo.toml" >&2; exit 1; }
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
DIST="$ROOT/dist"
export MACOSX_DEPLOYMENT_TARGET=11.0

echo "==> GlassBox $VERSION for macOS (universal)"

# --- 1. Build both architectures -----------------------------------------------------------------
if [[ "$SKIP_BUILD" == 0 ]]; then
  if command -v rustup >/dev/null 2>&1; then
    rustup target add "${TARGETS[@]}"
  fi
  for t in "${TARGETS[@]}"; do
    echo "==> cargo build --release --target $t"
    cargo build --release --workspace --target "$t"
  done
fi

# --- 2. lipo into universal binaries -------------------------------------------------------------
UNIVERSAL="$DIST/universal"
rm -rf "$UNIVERSAL"
mkdir -p "$UNIVERSAL"
for n in "${NAMES[@]}"; do
  inputs=()
  for t in "${TARGETS[@]}"; do
    f="$TARGET_DIR/$t/release/$n"
    [[ -f "$f" ]] || { echo "error: missing $f (build failed?)" >&2; exit 1; }
    inputs+=("$f")
  done
  lipo -create -output "$UNIVERSAL/$n" "${inputs[@]}"
  chmod 0755 "$UNIVERSAL/$n"
done
lipo -info "$UNIVERSAL/glassbox-app"

# --- 3. Assemble GlassBox.app --------------------------------------------------------------------
APP="$DIST/GlassBox.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
for n in "${NAMES[@]}"; do
  cp "$UNIVERSAL/$n" "$APP/Contents/MacOS/$n"
done
sed "s/__VERSION__/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"
# The app icon: the PNGs in packaging/icons (drawn by the app's own icon code, see
# crates/glassbox-app/src/attention/app_icons.rs) as an iconset, then GlassBox.icns.
ICONSET="$DIST/GlassBox.iconset"
rm -rf "$ICONSET"
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  cp "packaging/icons/glassbox-$s.png" "$ICONSET/icon_${s}x${s}.png"
  cp "packaging/icons/glassbox-$((s * 2)).png" "$ICONSET/icon_${s}x${s}@2x.png"
done
iconutil --convert icns --output "$APP/Contents/Resources/GlassBox.icns" "$ICONSET"
rm -rf "$ICONSET"
/usr/libexec/PlistBuddy -c "Add :CFBundleIconFile string GlassBox" "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

# Ad-hoc signature: required for arm64 binaries to run; not notarized (see docs/INSTALL.md).
codesign --force --deep -s - "$APP"
codesign --verify --deep --strict "$APP"

# --- 4. DMG --------------------------------------------------------------------------------------
STAGE="$DIST/dmg-stage"
DMG="$DIST/GlassBox-$VERSION-macos-universal.dmg"
rm -rf "$STAGE" "$DMG"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/GlassBox.app"
ln -s /Applications "$STAGE/Applications"
cp scripts/install.sh scripts/uninstall.sh "$STAGE/"
chmod 0755 "$STAGE/install.sh" "$STAGE/uninstall.sh"
cp README.md LICENSE THIRD_PARTY_LICENSES.md CHANGELOG.md "$STAGE/"
# The docs the README links to (every docs/*.md and the screenshot), in docs/ as in the repository
# so the README's links work from the mounted image.
mkdir -p "$STAGE/docs/images"
cp docs/*.md "$STAGE/docs/"
cp docs/images/* "$STAGE/docs/images/"
hdiutil create -volname "GlassBox $VERSION" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
rm -rf "$STAGE"

# --- 5. MCPB (Claude Desktop extension: MCP server only) -----------------------------------------
MCPB_STAGE="$DIST/mcpb-macos"
MCPB="$DIST/glassbox-$VERSION-macos.mcpb"
rm -rf "$MCPB_STAGE" "$MCPB"
mkdir -p "$MCPB_STAGE/server"
sed -e "s/\"version\": \"[^\"]*\"/\"version\": \"$VERSION\"/" \
    -e 's/"platforms": \[[^]]*\]/"platforms": ["darwin"]/' \
    packaging/mcpb/manifest.json > "$MCPB_STAGE/manifest.json"
cp "$UNIVERSAL/glassbox-mcp" "$MCPB_STAGE/server/glassbox-mcp"
codesign --force -s - "$MCPB_STAGE/server/glassbox-mcp"
# The license notices travel with the binary.
cp LICENSE THIRD_PARTY_LICENSES.md "$MCPB_STAGE/"
(cd "$MCPB_STAGE" && zip -X -r "$MCPB" manifest.json server LICENSE THIRD_PARTY_LICENSES.md)
rm -rf "$MCPB_STAGE"

echo
echo "==> Artifacts:"
ls -lh "$DMG" "$MCPB"
