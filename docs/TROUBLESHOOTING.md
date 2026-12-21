# Troubleshooting GlassBox

The most common problems are also in the [README](../README.md#troubleshooting). Install options
are in [INSTALL.md](INSTALL.md) and the rest of the app in [USAGE.md](USAGE.md).

## Start with `glassbox doctor`

`glassbox doctor` checks the binaries, whether the app is reachable, every Claude Desktop config
location, the Claude Code hooks and MCP registration, and prints what to do next. It exits with
status 1 when something is broken. `--skip-claude` skips the `claude mcp get glassbox` check
(which starts the MCP server to test it). Doctor also warns when the installed binaries (the app
included) come from different releases, or when the running app was started before an update.
GlassBox never checks for updates by itself; `glassbox update --check` asks
GitHub's releases API for the latest release when you run it (its only update check) and tells
you whether to download a newer one.

## Common problems

- **Claude Desktop does not show the GlassBox tools.** Quit it completely (tray icon or menu bar >
  Quit; closing the window is not enough) and start it again. Check Claude Desktop's MCP logs
  (`mcp-server-glassbox.log` in its `logs` folder).
- **Windows Store (MSIX) Claude Desktop.** That build reads its config from
  `%LOCALAPPDATA%\Packages\Claude_<id>\LocalCache\Roaming\Claude\claude_desktop_config.json`
  rather than `%APPDATA%\Claude`. `glassbox install` updates every location that exists;
  `glassbox doctor` lists them. Point at a specific file with
  `GLASSBOX_CLAUDE_DESKTOP_CONFIG=<path>` if yours is elsewhere.
- **Nothing appears for Claude Code.** Hooks only apply to sessions started after installing.
  Check `glassbox doctor` for "hooks installed for all 11 events" and that the hook path exists.
  Also remember that GlassBox shows only the chats you turn on: type `/glassbox on` in the chat
  (see [Watching a chat](USAGE.md#watching-a-chat-glassbox-on)).
- **The app is not running.** `glassbox launch` (or `glassbox launch --hud`). Events sent while it
  is closed are dropped by design; only the GlassBox MCP server's 3D scene is kept and replayed.
  To have it running after every restart, re-run the installer with `-Autostart` (Windows) or
  `--autostart` (macOS, Linux).
- **Windows: nothing appears and `glassbox doctor` will not run, or Windows Security reports a
  blocked app.** Smart App Control or SmartScreen blocked the unsigned GlassBox binaries. The
  installer removes the downloaded-file mark from the copies it installs. If you copied the files
  yourself, run `Get-ChildItem "$env:LOCALAPPDATA\Programs\GlassBox\bin" | Unblock-File`. With
  Smart App Control on, Windows may block unsigned programs anyway. In that case GlassBox cannot
  run until signed builds are available, unless you turn Smart App Control off (Windows Security >
  App & browser control > Smart App Control settings).
- **macOS will not open GlassBox.** The app is not notarized; see
  [INSTALL.md](INSTALL.md#macos) for **Open Anyway** and the `xattr` command.
- **Uninstall stopped with "No files were deleted".** `glassbox uninstall` could not edit an
  agent's config (often a hand-edited `claude_desktop_config.json` that is not valid JSON). Fix or
  restore that file from its `.glassbox-backup-*` copy, then run the uninstaller again. If you
  wrapped servers in a custom file with `glassbox wrap --config <file>`, run
  `glassbox unwrap --all --config <file>` before uninstalling.
- **"glassbox-app not found" from a GlassBox tool.** With `GLASSBOX_AUTOLAUNCH=1`, the MCP
  server could not find the app to start it (typical for a `.mcpb` install with the app in a
  custom folder). Start the app with `glassbox launch`, or set `GLASSBOX_APP` to the app's path
  where the server can see it (the
  `env` of its entry in `claude_desktop_config.json`, or a user environment variable for a
  `.mcpb` install) and restart Claude Desktop.
- **Undo an install by hand.** Every edited file has `.glassbox-backup-<unix-ms>` copies next to
  it (the 10 newest are kept). A plain `glassbox uninstall` removes exactly what GlassBox added:
  its Claude Desktop, Claude Code and Codex entries, its DeepSeek Harness files and Codewhale
  hook entries when it connected them (nobody else's hooks are touched), and the app's
  notification registration. `--desktop`, `--code`, `--codex`, `--dsh` or `--codewhale` limit
  it to that agent. The uninstall scripts run the plain form.
- **Two copies of every event.** You installed both the Claude Code plugin and
  `glassbox install --code`; remove one.
- **The app shows a black or blank window, or will not start.** Try the other graphics backend:
  `glassbox-app --graphics native` (or `--graphics gl`), then make it permanent in the settings.
- **The HUD fades as a whole instead of only its background.** That is the default OpenGL
  backend on Windows; see [Settings and graphics backend](USAGE.md#settings-and-graphics-backend).

## Environment variables

`GLASSBOX_SOCKET` (IPC endpoint override), `GLASSBOX_DATA_DIR` (data
directory override), `GLASSBOX_AUTOLAUNCH=1` (MCP server starts the app on its first tool call;
off by default), `GLASSBOX_APP` (MCP server: the `glassbox-app` executable, or its directory, to start when it is
not installed next to `glassbox-mcp`),
`GLASSBOX_HOOK_TIMEOUT_MS` (hook deadline in ms, default 150, clamped to 10..2000),
`GLASSBOX_HOOK_DEBUG=1` (hook prints one diagnostic line to stderr), `GLASSBOX_HOOK_NO_LAUNCH=1`
(`/glassbox on` does not start the app), `GLASSBOX_PROXY_MIRROR=0`
(proxy passes through without mirroring), `GLASSBOX_CLAUDE_DESKTOP_CONFIG` (CLI: use this Claude
Desktop config file only), `CLAUDE_CONFIG_DIR` (Claude Code's config directory, honoured by the
CLI), `WGPU_BACKEND` / `WGPU_POWER_PREF` (app: graphics API and GPU, see
[Settings and graphics backend](USAGE.md#settings-and-graphics-backend)), `RUST_LOG` (app log level,
default `warn`, to stderr).
