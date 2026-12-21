#!/usr/bin/env bash
# Builds the Linux release artifact:
#
#   dist/GlassBox-<version>-linux-<arch>.tar.gz
#     GlassBox-<version>-linux-<arch>/bin/{glassbox,glassbox-app,glassbox-mcp,glassbox-proxy,glassbox-hook}
#     GlassBox-<version>-linux-<arch>/icons/glassbox-<size>.png   (the desktop entry's icon)
#     GlassBox-<version>-linux-<arch>/{install.sh,uninstall.sh,README.md,LICENSE,THIRD_PARTY_LICENSES.md,CHANGELOG.md}
#     GlassBox-<version>-linux-<arch>/docs/*.md and docs/images/   (the README links them)
#
# Usage: scripts/package-linux.sh [--skip-build]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

SKIP_BUILD=0
[[ "${1:-}" == "--skip-build" ]] && SKIP_BUILD=1

NAMES=(glassbox glassbox-app glassbox-mcp glassbox-proxy glassbox-hook)
VERSION="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)"
[[ -n "$VERSION" ]] || { echo "error: cannot read the workspace version from Cargo.toml" >&2; exit 1; }
case "$(uname -m)" in
  x86_64|amd64) ARCH=x64 ;;
  aarch64|arm64) ARCH=arm64 ;;
  *) ARCH="$(uname -m)" ;;
esac
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
DIST="$ROOT/dist"
PKG="GlassBox-$VERSION-linux-$ARCH"

echo "==> GlassBox $VERSION for Linux $ARCH"
if [[ "$SKIP_BUILD" == 0 ]]; then
  cargo build --release --workspace
fi

STAGE="$DIST/$PKG"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin"
for n in "${NAMES[@]}"; do
  f="$TARGET_DIR/release/$n"
  [[ -f "$f" ]] || { echo "error: missing $f (build failed?)" >&2; exit 1; }
  install -m 0755 "$f" "$STAGE/bin/$n"
done
mkdir -p "$STAGE/icons"
install -m 0644 packaging/icons/glassbox-*.png "$STAGE/icons/"
install -m 0755 scripts/install.sh scripts/uninstall.sh "$STAGE/"
install -m 0644 README.md LICENSE THIRD_PARTY_LICENSES.md CHANGELOG.md "$STAGE/"
# The docs the README links to (every docs/*.md and the screenshot), in docs/ as in the repository
# so the README's links work from the unpacked archive.
mkdir -p "$STAGE/docs/images"
install -m 0644 docs/*.md "$STAGE/docs/"
install -m 0644 docs/images/* "$STAGE/docs/images/"
tar -C "$DIST" -czf "$DIST/$PKG.tar.gz" "$PKG"
rm -rf "$STAGE"

echo "==> Artifact:"
ls -lh "$DIST/$PKG.tar.gz"
