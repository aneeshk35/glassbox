#!/usr/bin/env bash
# Fails if the shipped glassbox-app build loses an eframe feature users rely on, or if release
# builds abort on panic again.
#
# The test build cannot catch either: dev-dependencies (egui_kittest) turn eframe features on, and
# `cargo test` always unwinds. So this reads the normal (non-dev) dependency graph instead:
#
#   clipboard  Copy buttons, the C key and Ctrl+V reach the OS clipboard
#   links      links in the Research panel and feed replies open the browser
#   accesskit  screen readers can read the window (idle until one connects)
#
# Usage: scripts/check-release-features.sh   (from anywhere in the repository)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

REQUIRED=(clipboard links accesskit)
status=0

# `{f}` lists the features enabled on each package; `-e normal` leaves out dev and build deps.
line="$(cargo tree -p glassbox-app -e normal --prefix none -f '{p} [{f}]' \
    | grep -m 1 '^egui-winit ' || true)"
if [[ -z "$line" ]]; then
    echo "error: egui-winit is not in glassbox-app's normal dependency tree" >&2
    exit 1
fi
features=",$(sed -n 's/.*\[\(.*\)\].*/\1/p' <<<"$line"),"
for f in "${REQUIRED[@]}"; do
    if [[ "$features" == *",$f,"* ]]; then
        echo "ok   egui-winit feature '$f'"
    else
        echo "error: egui-winit feature '$f' is off in the shipped build; enable eframe's '$f' feature in Cargo.toml" >&2
        status=1
    fi
done

# The catch_unwind guards (glassbox_core::panic_guard) only work if release builds unwind.
profile="$(awk '/^\[/ { in_release = ($0 == "[profile.release]") } in_release' Cargo.toml)"
if grep -Eq '^[[:space:]]*panic[[:space:]]*=[[:space:]]*"abort"' <<<"$profile"; then
    echo "error: [profile.release] sets panic = \"abort\"; the panic guards would never catch" >&2
    status=1
else
    echo "ok   [profile.release] unwinds on panic"
fi

exit "$status"
