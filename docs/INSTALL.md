# Installing GlassBox

This page has every install option. The short version is in the
[README](../README.md#install). For using the app once it is installed, see [USAGE.md](USAGE.md);
for problems, see [TROUBLESHOOTING.md](TROUBLESHOOTING.md).

- [Platform status](#platform-status)
- [What the installers do](#what-the-installers-do)
- [Windows](#windows)
- [macOS](#macos)
- [Linux](#linux)
- [Verifying a download](#verifying-a-download)
- [From source](#from-source)
- [Claude Desktop extension (.mcpb)](#claude-desktop-extension-mcpb)
- [Claude Code plugin](#claude-code-plugin)
- [What `glassbox install` sets up in Claude Code](#what-glassbox-install-sets-up-in-claude-code)
- [What `glassbox install` sets up in Claude Desktop](#what-glassbox-install-sets-up-in-claude-desktop)
- [Wrapping other MCP servers](#wrapping-other-mcp-servers)

> **The GitHub repository is private for now.** Until it is public, the releases page, the
> `git clone` command and the Claude Code plugin marketplace below work only for accounts that
> have been given access; ask the maintainer for access or for a build.

## Platform status

- **Windows 11:** built and tested (the full test suite passes, clippy is clean) and run on a real
  machine: the demo end to end and the RAM measurements in
  [USAGE.md](USAGE.md#performance-and-ram).
- **macOS and Linux:** the code has platform-specific paths for both (Unix sockets, Metal/Vulkan,
  `.app`/`.dmg` and `.tar.gz` packaging, `install.sh`), and CI is set up to build and test on
  `macos-latest`, an Intel macOS runner and `ubuntu-latest` and to run the install and uninstall
  scripts there, but they **have not yet been compiled or run on real machines** by the authors.
  Releases label those builds experimental. Expect rough edges there, and please report them.

## What the installers do

All installers are per-user and need no administrator rights. Each one copies the five binaries
(`glassbox`, `glassbox-app`, `glassbox-mcp`, `glassbox-proxy`, `glassbox-hook`) into one
directory and then runs `glassbox install`, which registers GlassBox with Claude Desktop and
Claude Code. Every config file it edits is backed up first, next to the original, as
`<file>.glassbox-backup-<unix-ms>`.

## Windows

Download `GlassBox-<version>-windows-x64.zip` from the
[releases page](https://github.com/aneeshk35/glassbox/releases), extract it, and run:

```powershell
powershell -ExecutionPolicy Bypass -File .\install.ps1 -AddToPath
```

Binaries go to `%LOCALAPPDATA%\Programs\GlassBox\bin` (change with `-InstallDir <dir>`). Options:
`-DesktopOnly`, `-CodeOnly`, `-Codex` (also connect Codex), `-NoHooks`, `-SkipConfigure` (copy the
binaries only), `-Autostart`
(start the app when you sign in, so "needs you" alerts keep working after a reboot),
`-NoShortcut` (no Start menu entry). Without `-AddToPath` the `glassbox` command is not on your
`PATH`; the installer prints the full path to use instead. Start the app from the Start menu
(**GlassBox**) or with `glassbox launch`.

**SmartScreen and Smart App Control.** The Windows binaries are not code-signed yet. The
installer removes the downloaded-file mark from the copies it installs, which is usually enough.
If Windows still shows "Windows protected your PC", click **More info > Run anyway**. If Smart
App Control is on (Windows Security > App & browser control), it can block unsigned programs
outright, including the hook and MCP server that Claude starts in the background, and GlassBox
then stays empty. Run `glassbox doctor` to check, and see
[TROUBLESHOOTING.md](TROUBLESHOOTING.md).

To remove, run the uninstaller that the installer keeps next to the binaries:
`powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Programs\GlassBox\bin\uninstall.ps1"`.
`-RemoveData` also deletes `%LOCALAPPDATA%\GlassBox` (the preview sandbox and settings), and
`-KeepConfig` leaves the agents' configs untouched. Quit Claude Desktop first if you wrapped
MCP servers with `glassbox wrap`. The uninstaller will not stop those servers mid-session; it
asks you to quit Claude Desktop. If it cannot remove GlassBox from every agent config, it keeps
the binaries and stops, so no agent is left pointing at a deleted program. Fix the reported
problem and run it again, or pass `-Force`.

## macOS

Download `GlassBox-<version>-macos-universal.dmg` (Apple Silicon and Intel), open it and run the
installer from Terminal, using the version you just opened:

```bash
"/Volumes/GlassBox <version>/install.sh"
```

Or drag `install.sh` from the disk image window into Terminal and press Return. If an older
GlassBox disk image is still mounted, eject it first.

GlassBox lives in one place. If `/Applications/GlassBox.app` already exists (for example you
dragged it there), the installer uses and updates that copy. Otherwise it installs to
`~/Applications`. Either way it links the command-line tools into `~/.local/bin` and connects
Claude. To upgrade, run the new version's `install.sh`. It replaces the installed app in place
and removes a leftover second copy, so the hooks, MCP server and `glassbox` command always run
the version you see.

The app is ad-hoc signed but **not notarized**. The installer clears the download quarantine on
the copy it installs, so that copy opens normally. If macOS still refuses to open GlassBox, open
**System Settings > Privacy & Security**, scroll down to the message about GlassBox and click
**Open Anyway** (Control-click > Open no longer works for apps that are not notarized on current
macOS). You can also run `xattr -dr com.apple.quarantine /Applications/GlassBox.app`, or
`~/Applications/GlassBox.app`, whichever copy you have.

`install.sh` options: `--desktop-only`, `--code-only`, `--codex` (also connect Codex), `--no-hooks`,
`--skip-configure`,
`--bin-dir DIR`, `--app-dir DIR`, and `--autostart`, which opens the app at login (a LaunchAgent
in `~/Library/LaunchAgents`) so "needs you" alerts keep working after a restart. If
`~/.local/bin` is not on your `PATH`, the installer says so and prints the line to add. To
remove, run `~/.local/bin/glassbox-uninstall` (the installed copy of `uninstall.sh`):
`--remove-data` also deletes the data directory, and `--keep-config` leaves the agents' configs
untouched. If the config cleanup fails, it deletes nothing and stops (`--force` overrides).

A pinned window or the HUD shows on every Space (desktop) and may sit beside full-screen apps,
so it follows you when you switch. While GlassBox itself is full-screen it stays on its own
Space (a window beside full-screen apps cannot go full-screen itself), and unpinning makes the
green button full-screen again. This has not yet been checked on a real Mac (see
[Platform status](#platform-status)).

## Linux

```bash
tar xzf GlassBox-<version>-linux-x64.tar.gz
./GlassBox-<version>-linux-x64/install.sh
```

The x64 build needs glibc 2.34 or newer (Ubuntu 22.04, Debian 12, RHEL 9 or later); on older
systems install from source.
Binaries go to `~/.local/bin` and a desktop entry with the GlassBox icon is added to
`~/.local/share/applications` (same options as on macOS; `--autostart` adds
`~/.config/autostart/glassbox.desktop`). Uninstall with `~/.local/bin/glassbox-uninstall`.
On a Wayland session the compositor owns window placement, so there are no
global hotkeys (the shortcuts work while GlassBox has focus, and HUD click-through stays off),
Keep on top and the HUD's always-on-top and corner docking do nothing, and "Show GlassBox" cannot
raise a covered window. An X11 session has none of these limits. Claude Desktop has no official
Linux build; the Claude Code integration works fully.

## Verifying a download

Each release has a `SHA256SUMS.txt` listing the SHA-256 of every asset. Check the files you
downloaded against it, in the folder that holds them:

```bash
sha256sum -c SHA256SUMS.txt --ignore-missing        # Linux
shasum -a 256 -c SHA256SUMS.txt --ignore-missing    # macOS
```

```powershell
Get-FileHash .\GlassBox-<version>-windows-x64.zip   # compare with its line in SHA256SUMS.txt
```

The checksums catch corrupted or swapped files only if `SHA256SUMS.txt` itself is genuine. When the
repository is public, releases also carry a GitHub build provenance attestation, which proves an
asset was built by this repository's release workflow:
`gh attestation verify <file> --repo aneeshk35/glassbox`.

## From source

Requires Rust 1.95 or newer ([rustup.rs](https://rustup.rs)).

```bash
git clone https://github.com/aneeshk35/glassbox && cd glassbox
./scripts/install.sh --from-source            # macOS / Linux
```

On macOS a source build goes to `~/Applications/GlassBox.app` (or `--app-dir`), even when a
release copy is in `/Applications`, and other copies are left alone; the `~/.local/bin` links and
the Claude configs then point at the source build.

```powershell
.\scripts\install.ps1 -FromSource -AddToPath  # Windows
```

To build and test without installing, see [DEVELOPMENT.md](DEVELOPMENT.md).

## Claude Desktop extension (.mcpb)

`glassbox-<version>-macos.mcpb` / `glassbox-<version>-windows.mcpb` install **only the GlassBox MCP
server** into Claude Desktop (double-click, or Settings > Extensions). They do not include the app,
the Claude Code hook or the proxy. Install those with the main installer above. The app is not
next to an extension-installed server, so to start it on demand the server looks for
`glassbox-app` in this order: `GLASSBOX_APP` (the executable or its directory), the absolute
entries of `PATH`, then the default install locations (`%LOCALAPPDATA%\Programs\GlassBox\bin`;
`~/Applications/GlassBox.app` and `/Applications/GlassBox.app`; `~/.local/bin`). If you installed
the app somewhere else (for example with `-InstallDir`), start it yourself with
`glassbox launch` (macOS: or open `GlassBox.app`; Linux has no `.mcpb`), or make `GLASSBOX_APP`
visible to Claude Desktop (on Windows, a user environment variable, then restart Claude Desktop).
The extension has no settings of its own for this. When Claude Desktop's settings confirm the
extension is enabled and its server binary is in place, `glassbox install --desktop` leaves the
server to it and removes an `mcpServers.glassbox` entry from an earlier install (the config is
backed up first), so Claude Desktop does not list two GlassBox servers. An extension folder it
cannot confirm (for example one Claude Desktop left behind after the extension was removed) may
run nothing, so `glassbox install --desktop` then adds or keeps `mcpServers.glassbox`, pointed at
this install's `glassbox-mcp`, and says so; if every GlassBox tool call then shows twice, remove
the extension in Settings > Extensions.

## Claude Code plugin

As an alternative to `glassbox install --code`, the repository is a Claude Code plugin
marketplace:

```bash
claude plugin marketplace add aneeshk35/glassbox
claude plugin install glassbox@glassbox
```

The plugin registers the hooks and the MCP server by bare name, so `glassbox-hook` and
`glassbox-mcp` must be on the `PATH` that Claude Code sees. Install the binaries first **without**
connecting Claude Code, because the installers run `glassbox install`, which adds the same hooks:

- Windows: `install.ps1 -AddToPath -DesktopOnly` (or `-SkipConfigure` if you do not use Claude
  Desktop).
- macOS / Linux: `install.sh --desktop-only` (or `--skip-configure`), and make sure `~/.local/bin`
  is on your `PATH`.

Use the plugin **or** `glassbox install --code`, not both, or every event is forwarded twice
(`glassbox uninstall --code` removes the latter). The plugin also ships the `glassbox` skill;
Claude Code names plugin skills after their plugin, so with the plugin the command is
`/glassbox:glassbox on` instead of `/glassbox on` (see
[Watching a chat](USAGE.md#watching-a-chat-glassbox-on)).

## What `glassbox install` sets up in Claude Code

`glassbox install --code` does three things:

1. **Hooks.** It adds a GlassBox hook to `~/.claude/settings.json` (or `$CLAUDE_CONFIG_DIR/settings.json`)
   for `SessionStart`, `SessionEnd`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`,
   `PostToolUseFailure`, `SubagentStart`, `SubagentStop`, `Notification`, `PermissionRequest` and `Stop`. Claude's reply
   text arrives with `Stop` at the end of each turn. To stream it as it displays, add
   `--stream-text`, which also registers `MessageDisplay`. That is opt-in because Claude Code holds
   each displayed batch until that hook returns. A later install (an upgrade) keeps it on;
   `--no-stream-text` takes it out. Each hook is `async` (Claude never waits for it), has a 5 s
   timeout, and `glassbox-hook` itself gives up after 150 ms (`GLASSBOX_HOOK_TIMEOUT_MS`). The one
   exception is `UserPromptSubmit`: Claude Code waits for it (10 s timeout) so `/glassbox on` can
   start the app and report back; any other prompt costs a few milliseconds. Existing hooks from
   other tools are left untouched. The hooks use Claude Code's *exec form* (`"args": []`), so
   the absolute path to `glassbox-hook` is run directly, with no shell and no quoting issues,
   even when it contains spaces.
2. **MCP tools.** If `claude` is on your `PATH`, it runs
   `claude mcp add --scope user glassbox -- <path to glassbox-mcp>` so Claude Code can also call
   `scene_apply` and friends; otherwise it prints that command for you. It first checks
   `claude mcp get glassbox` and leaves a registration that already points at this
   `glassbox-mcp` alone; if adding fails, the earlier registration is put back and the install
   carries on with a warning. GlassBox never edits `~/.claude.json` directly.
3. **The `/glassbox` command.** It writes the `glassbox` skill to
   `~/.claude/skills/glassbox/SKILL.md` (or `$CLAUDE_CONFIG_DIR/skills/...`); see
   [Watching a chat](USAGE.md#watching-a-chat-glassbox-on). The file is marked as GlassBox's; if a skill
   of your own named `glassbox` is already there, it is left alone and `glassbox doctor` says so.
   An older GlassBox version of the file is backed up before it is replaced, and
   `glassbox uninstall --code` removes only GlassBox's own file.

Hooks apply to sessions started after installing. Use `--no-hooks` to register only the tools
(that also skips the `/glassbox` command, which needs the hooks); later installs remember it
until `--hooks`. If the GlassBox Claude Code plugin is enabled, `glassbox install` leaves Claude
Code to it (both would forward every event twice), and if the GlassBox `.mcpb` extension is
installed in Claude Desktop, it does not add a second GlassBox server there.

The skill file looks like this (YAML front matter, then the text Claude reads when you type the
command):

```markdown
---
name: glassbox
description: Show this chat in the GlassBox app, ...
argument-hint: "on | off"
disable-model-invocation: true
---
glassbox-chat: $ARGUMENTS session=${CLAUDE_SESSION_ID}
...
```

`disable-model-invocation` keeps Claude from running it on its own; only you start it. It runs no
shell commands.

Codex, DeepSeek Harness and Codewhale have their own install flags (`--codex`, `--dsh`,
`--codewhale`); see [AGENTS.md](AGENTS.md).

## What `glassbox install` sets up in Claude Desktop

`glassbox install --desktop` adds this to every Claude Desktop config it finds
(`claude_desktop_config.json`; on Windows this includes the Microsoft Store / MSIX location):

```json
"mcpServers": {
  "glassbox": { "command": "<absolute path to glassbox-mcp>", "args": [], "env": {} }
}
```

Fully quit and restart Claude Desktop. Claude then has four tools; see
[Using with Claude Desktop](USAGE.md#using-with-claude-desktop).

## Wrapping other MCP servers

To see the traffic of your other Claude Desktop MCP servers, route them through `glassbox-proxy`:

```bash
glassbox list                 # servers per config file and whether they are wrapped
glassbox wrap blender         # or: glassbox wrap --all
glassbox unwrap --all         # restore the original commands
```

`wrap` rewrites a server entry from `{"command": "uvx", "args": ["blender-mcp"]}` to
`{"command": "<glassbox-proxy>", "args": ["--name", "blender", "--", "uvx", "blender-mcp"]}`,
keeping `env` and every other field. The proxy passes bytes through unchanged and mirrors each
JSON-RPC line to GlassBox. Remote (URL) servers cannot be proxied and are skipped, as are
GlassBox's own server and servers that are already wrapped. Set `GLASSBOX_PROXY_MIRROR=0` to
turn mirroring off without unwrapping. All of `install`, `uninstall`, `wrap` and `unwrap` accept
`--dry-run` to print the change as a unified diff; `wrap`, `unwrap` and `list` accept
`--config <path>` to work on one specific `claude_desktop_config.json`. Every `glassbox` command
also accepts `--bin-dir <dir>` to point at the GlassBox binaries when they are not next to
`glassbox` itself.
