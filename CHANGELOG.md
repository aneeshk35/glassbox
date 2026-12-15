# Changelog

All notable changes to GlassBox are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.1.0] - Unreleased

First public release.

### Added

- **GlassBox app** (`glassbox-app`): a native eframe/egui + wgpu window whose layout adapts to
  any window shape and size, with an activity feed, a code stream with a typing replay, a
  terminal panel, a files panel, a timeline scrubber, a 3D viewport and a click-through HUD mode.
  Panels that do not fit side by side share a slot as tabs, so every panel stays reachable at
  any size; the header folds into a menu on narrow windows; warnings show as toasts; text in
  any script uses a system font when the bundled fonts lack it. Global hotkeys: Ctrl+Alt+G
  (pin), Ctrl+Alt+H (HUD / click-through), Ctrl+Alt+P (preview), Ctrl+Alt+R (reset); F11
  toggles fullscreen. Flags: `--hud`, `--pinned`, `--quality low|medium|high`,
  `--graphics auto|gl|native`.
- **Per-user IPC with peer checks**: the Windows pipe is named after the user's SID and owned
  by them, and producers refuse a pipe owned by anyone else; Unix sockets live in a 0700
  per-user directory and both ends check the peer's uid.
- **Offscreen UI tests**: the real app is rendered headlessly at 16 window shapes, through a
  resize storm and with hostile content; `GLASSBOX_UI_SNAPSHOT_DIR` saves the renders.
- **`scripts/measure-ram.ps1`**: measures the app's memory and CPU on Windows on a hidden desktop
  (real GPU driver, no window on screen) while it plays `glassbox demo` scenarios.
- **Graphics backend setting** ("Graphics (next start)" / `--graphics`): `Auto` uses OpenGL on
  Windows, which idles at about 44 MB instead of about 315 MB with Direct3D 12 on hybrid-GPU
  machines; HUD mode on OpenGL fades the whole window instead of using per-pixel transparency.
  `WGPU_BACKEND` and `WGPU_POWER_PREF` override it.
- **Localhost live preview server** (token-protected URLs, loopback only, live reload) and an
  optional OTLP/HTTP JSON usage receiver on `127.0.0.1:4318`.
- **Claude Code hook** (`glassbox-hook`): forwards hook payloads to the app asynchronously,
  never blocks Claude and always exits 0.
- **GlassBox MCP server** (`glassbox-mcp`): `scene_apply`, `code_show`, `preview_write` and
  `status_note` tools for Claude Desktop and Claude Code. Starts the app on first use (also from
  a `.mcpb` install, via `GLASSBOX_APP`, `PATH` or the default install locations) and keeps a
  copy of the scene, which it replays when the app (re)appears.
- **MCP stdio proxy** (`glassbox-proxy`): byte-exact pass-through that mirrors another MCP
  server's JSON-RPC traffic to the app.
- **CLI** (`glassbox`): `install`, `uninstall`, `wrap`, `unwrap`, `list`, `doctor`, `demo` and
  `launch`. Every config edit is backed up, written atomically, keeps key order and supports
  `--dry-run`.
- **Redesigned interface**: bundled Inter and JetBrains Mono; a status pill that says what
  Claude is doing (working, needs you, done, error) and drives the window title and taskbar
  badge; an activity feed of turn cards that fold finished turns and group tool calls; an
  inspector for any tool call; loop and problem alerts; alerts with Do Not Disturb, an optional
  sound and a long-turn threshold; feed density; Clear with Undo; HUD dock corner, resting
  opacity and an expand-on-hover card; a first-run guide that fades out when the first event
  arrives. Idle memory and CPU are unchanged (about 44 MB, 0% CPU).
- Installers for Windows (`install.ps1`), macOS and Linux (`install.sh`), a universal macOS
  `.dmg`, a Windows `.zip`, a Linux `.tar.gz`, Claude Desktop extensions (`.mcpb`) and a Claude
  Code plugin + marketplace.

### Known limitations

- macOS and Linux builds are compiled and tested in CI but have not been run on real machines;
  only Windows 11 has been tested end to end.
- The MCP server starts the app only on its first tool call; if the app is quit later in the same
  Claude Desktop session, start it again with `glassbox launch`.
- GlassBox MCP sessions (`mcp:<pid>`) have no end event.
- When there is no `preview_write` project, the preview hotkey serves the active Claude Code
  session's whole working folder (token-protected, loopback only, hidden files excluded), not
  just the web page.
- HUD mode on the default OpenGL backend (Windows) fades the whole window instead of only the
  panel backgrounds; forced OpenGL on Linux has no HUD transparency.
- Claude Desktop chat prose, Cowork and tools that do not run Claude Code hooks are not visible.
