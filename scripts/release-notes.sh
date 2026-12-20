#!/usr/bin/env bash
# Prints the CHANGELOG.md section of one version, for a GitHub release body.
#
# Usage: scripts/release-notes.sh <version> [changelog]
#   <version>  0.3.1 or v0.3.1 (a tag name works as is)
#   changelog  defaults to CHANGELOG.md at the repository root
#
# Prints everything between the version's "## [x.y.z]" heading and the next "## [" heading,
# without the heading itself and without leading or trailing blank lines. Exits 1 if the version
# has no section or the section is empty, so a release never goes out with empty notes.
#
# In release.yml, for example:
#   - run: scripts/release-notes.sh "${GITHUB_REF_NAME}" > release-notes.md
#   - uses: softprops/action-gh-release@...
#     with:
#       body_path: release-notes.md
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
  echo "usage: $0 <version> [changelog]" >&2
  exit 2
fi
VERSION="${1#v}"
CHANGELOG="${2:-$(cd "$(dirname "$0")/.." && pwd)/CHANGELOG.md}"
[[ -f "$CHANGELOG" ]] || { echo "error: $CHANGELOG not found" >&2; exit 1; }

NOTES="$(awk -v want="$VERSION" '
  { sub(/\r$/, "") }
  /^## \[/ {
    if (found) exit
    v = $0
    sub(/^## \[/, "", v)
    sub(/\].*$/, "", v)
    if (v == want) { found = 1; next }
  }
  found { print }
' "$CHANGELOG" | awk '
  NF { started = 1 }
  started { lines[++n] = $0 }
  END {
    while (n > 0 && lines[n] ~ /^[[:space:]]*$/) n--
    for (i = 1; i <= n; i++) print lines[i]
  }
')"

if [[ -z "$NOTES" ]]; then
  echo "error: no CHANGELOG section for version $VERSION in $CHANGELOG" >&2
  exit 1
fi
printf '%s\n' "$NOTES"
