# Building and developing GlassBox

How to build, test and package GlassBox from a checkout, and how the repository is laid out. To
install a source build for daily use, see [INSTALL.md](INSTALL.md#from-source). How the parts fit
together is in [ARCHITECTURE.md](ARCHITECTURE.md).

## Building from source

Requires Rust 1.95 or newer ([rustup.rs](https://rustup.rs)).

```bash
cargo build --release          # all binaries in target/release
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

On Linux, install the windowing and GPU development packages first, e.g. on Debian/Ubuntu:
`pkg-config libx11-dev libx11-xcb-dev libxcb1-dev libxcursor-dev libxrandr-dev libxi-dev
libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libgl1-mesa-dev libegl1-mesa-dev libvulkan-dev`.

## UI tests

The UI tests render the real app offscreen (no window opens) at 16 window shapes, from 120×80
to 4K at 200% and 3440×1440 ultrawide. They also run a resize storm from 1×1 to 5000×3000, click
through the tabs and menu at the minimum window size, and load hostile content: thousands of
calls, a 20,000-line file, and very long and non-Latin names. Set `GLASSBOX_UI_SNAPSHOT_DIR` to a
folder to save each render as a PNG for review:

```bash
GLASSBOX_UI_SNAPSHOT_DIR=/tmp/glassbox-ui cargo test -p glassbox-app
```

The README's screenshot (`docs/images/glassbox-window.png`) comes from this run:
`GLASSBOX_UI_SNAPSHOT_DIR=<dir> cargo test -p glassbox-app renders_every_window_shape`, then
`desktop_1440x900.png`.

No render is compared with a stored image, since rasterizers differ between machines. The tests
check what holds on any machine instead: no render is blank, the 3D view draws the scene, the
light theme renders brighter than the dark one, an idle app draws the same pixels in a further
frame, and the accessibility tree names the main window's controls, on screen and apart, at
several window shapes.

The rendering tests need a wgpu adapter: a GPU, or a software rasterizer (WARP on Windows,
lavapipe from `mesa-vulkan-drivers` on Linux). Without one they skip and print
`skipped: no adapter` for each test. Set `GLASSBOX_REQUIRE_GPU=1` to make them fail instead; CI
sets it on its Windows and Linux test runners, where a software rasterizer is known to exist.

An ignored test replays your own Claude Code transcripts through the app (no pauses, in chunks of
50 events), saves renders at 25/50/75/100% and at small shapes and in the HUD, checks that the
app goes idle afterwards and prints the event count, the slowest frame and the events kept
(`GLASSBOX_REPLAY_LIMIT` caps the events per transcript):

```bash
GLASSBOX_REPLAY_TRANSCRIPTS="a.jsonl;b.jsonl" GLASSBOX_UI_SNAPSHOT_DIR=/tmp/glassbox-ui \
  cargo test -p glassbox-app real_transcripts_replay -- --ignored --nocapture
```

## Measuring memory and CPU

To measure memory and CPU on Windows without a window on screen, run
`scripts/measure-ram.ps1` after `cargo build --release` (see
[PERFORMANCE.md](PERFORMANCE.md)).

## Release packaging

Release packaging: `scripts/package-windows.ps1`, `scripts/package-macos.sh` (universal binary,
`.app`, `.dmg`, `.mcpb`) and `scripts/package-linux.sh`, all writing to `dist/`. Tagging `v*`
runs them in CI and publishes a GitHub release.

Every archive ships `THIRD_PARTY_LICENSES.md`, the licenses of the crates and fonts compiled in.
After changing dependencies (anything that changes `Cargo.lock`), regenerate it with
`bash scripts/third-party-licenses.sh` (needs `cargo install cargo-about --locked --features cli`).
CI fails when the file was generated from a different `Cargo.lock`.

## Project layout

```
crates/
  glassbox-core/       wire protocol, local IPC, event model, normaliser, scene schema,
                       MCP tool schemas, bounded model, layout engine, highlighter, paths,
                       transcript converter, /glassbox command and watched chats
  glassbox-viewport/   wgpu 3D renderer (instanced meshes, selection outline, lighting tiers)
  glassbox-looks/      the looks: their options, fonts, pictures and demo scenes
  glassbox-app/        the eframe window, panels, HUD, hotkeys, preview server, OTLP receiver
  glassbox-hook/       Claude Code hook (tiny, never blocks)
  glassbox-mcp/        stdio MCP server with the GlassBox tools
  glassbox-proxy/      byte-exact MCP stdio proxy with mirroring
  glassbox-cli/        the `glassbox` command
scripts/               installers and packaging scripts
packaging/             macOS Info.plist, app icons, MCPB manifest, Claude Code plugin
docs/                  INSTALL, USAGE, TROUBLESHOOTING, DEVELOPMENT, AGENTS, CONFIG,
                       ARCHITECTURE, PROTOCOL, SCENE_API, PERFORMANCE, SECURITY
.claude-plugin/        Claude Code plugin marketplace
```
