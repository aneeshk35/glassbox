# GlassBox

**Watch Claude work, live.** GlassBox is a small native desktop app that sits beside your coding
agent and shows what it is doing while it does it: every tool call, the code it writes (typed
out as it lands), the commands it runs and their output, the web pages it searches and reads,
its subagents, and 3D scenes it builds block by block. It works with **Claude Code**, **Claude
Desktop** and **Codex** (DeepSeek's agents too, see [docs/AGENTS.md](docs/AGENTS.md)), runs
entirely on your machine, and never slows the agent down.

![GlassBox showing a few demo chats: the Activity feed on the left, the Research panel with a web search and a page read on the right](docs/images/glassbox-window.png)

<!-- Rendered offscreen by the UI tests (no window opens): GLASSBOX_UI_SNAPSHOT_DIR=<dir>
     cargo test -p glassbox-app renders_every_window_shape, then desktop_1440x900.png.
     TODO(#67): a short GIF of the demo playing. -->

## Quick start in 3 steps

1. **Install.** Download the build for your system from the
   [releases page](https://github.com/aneeshk35/glassbox/releases) and run its installer (details
   in [Install](#install)). It connects GlassBox to Claude Code, Claude Desktop and, if you have
   it, Codex.
2. **See it work.** Run `glassbox demo`: the app opens and plays a scripted session. If
   `glassbox` is not on your `PATH`, use the full path the installer printed.
3. **Watch your own chat.** Start a new Claude Code session and type `/glassbox on`. GlassBox
   shows only the chats you turn on. In Codex, trust GlassBox's hooks once (Settings > Hooks, or
   `/hooks`), then type `$glassbox on`.

> **The GitHub repository is private for now.** Until it is public, the releases page, the
> `git clone` command and the Claude Code plugin marketplace below work only for accounts that
> have been given access; ask the maintainer for access or for a build.

## At a glance

- Native Rust + egui + wgpu. No Electron, no web view inside the app, small memory footprint.
- Everything stays on your machine. No accounts, no telemetry, no LLM or API calls.
- Never slows Claude down: producers drop events rather than wait for the app.

What the window shows:

- **Activity feed**: prompts, tool calls with their inputs and results, subagents and their tool
  calls, notifications, and status notes.
- **Code panel**: the file Claude is writing or editing, syntax-highlighted and replayed with a
  typing animation; after an `Edit` the whole file is shown.
- **Terminal panel**: `Bash` commands with their stdout and stderr.
- **Research panel**: web searches and page reads, with their sources grouped by site.
- **Files panel**: the files a session touched; pick one to show it in the code panel.
- **3D viewport**: scenes built with the `scene_apply` tool, rising block by block, with orbit,
  zoom and click-to-select.
- **Timeline**: scrub back through the session and return to live.
- **HUD mode**: a small translucent overlay you can keep on top of your editor; it can also let
  clicks through to the windows below (`advanced.hud_click_through`, off by default).

The layout adapts to whatever window you give it: full screen, windowed, landscape or portrait,
large or small.

## Contents

- [Quick start in 3 steps](#quick-start-in-3-steps)
- [At a glance](#at-a-glance)
- [What you can see](#what-you-can-see)
- [The window](#the-window)
- [Honest limitations](#honest-limitations)
- [Platform status](#platform-status)
- [Install](#install)
- [The demo](#the-demo)
- [Replaying a recorded session](#replaying-a-recorded-session)
- [Using with Claude Code](#using-with-claude-code)
- [Watching a chat: /glassbox on](#watching-a-chat-glassbox-on)
- [Using with Claude Desktop](#using-with-claude-desktop)
- [Wrapping other MCP servers](#wrapping-other-mcp-servers)
- [What's new in 0.3](#whats-new-in-03)
- [Hotkeys](#hotkeys)
- [Settings and graphics backend](#settings-and-graphics-backend)
- [Live preview security model](#live-preview-security-model)
- [Optional usage meter](#optional-usage-meter)
- [Performance and RAM](#performance-and-ram)
- [Privacy](#privacy)
- [Troubleshooting](#troubleshooting)
- [Building from source](#building-from-source)
- [Project layout](#project-layout)
- [License](#license)

## What you can see

GlassBox has three ways in. Which one applies decides what is visible:

| | Claude Code (hooks) | Claude Desktop + GlassBox tools | Claude Desktop + wrapped MCP servers |
|---|---|---|---|
| How it connects | `glassbox-hook`, run by Claude Code on each event | `glassbox-mcp`, an MCP server Claude can call | `glassbox-proxy` between Claude Desktop and another MCP server |
| Your prompts | Yes | No | No |
| Claude's reply text | Yes, at the end of each turn (or as it displays, with `--stream-text`) | No | No |
| Tool calls (name, input, result) | All tools: Read, Write, Edit, Bash, Grep, MCP tools... | Only GlassBox's own tools | Only that server's tools |
| Code being written | Yes, every Write/Edit (whole file shown after edits) | When Claude calls `code_show` / `preview_write` | Only if the server's arguments contain it |
| Shell commands and output | Yes (Bash input, stdout, stderr) | No | No |
| Subagents | Yes (start, stop, their tool calls) | No | No |
| 3D scenes | When Claude calls GlassBox's `scene_apply` (the GlassBox MCP server is registered with Claude Code too) | When Claude calls `scene_apply` | No geometry (e.g. Blender MCP sends Python code, which is shown as code) |
| Live web preview | Via `preview_write` | Via `preview_write` | No |
| Session start / end | Yes | Start on the first tool call; no end event | Server start / exit |
| Extra tokens spent | **None** (passive) | Yes: tool calls are Claude output | **None** (passive) |

## The window

Six panels: **Activity** (prompts, replies and every tool call, newest first), **Code** (the file
being written, typed out live, with its edits highlighted), **Scene** (the 3D view), **Research**
(web searches and page reads, and their sources), **Terminal** (shell commands and their output)
and **Files** (everything touched, with line counts and the last diff). A timeline along the bottom scrubs back through the session; drag it to replay, or click
the right end to go back to live.

The layout adapts to the window's shape and size, so any window works: fullscreen, a tall strip at
the side of the screen, a wide band along the bottom, a small corner window or a 4K monitor at
200%. Wide windows show the panels side by side, tall ones stack them, and when there is no room
for all six, panels share a slot as tabs. Every panel stays reachable at every size. A tab you
pick stays put; otherwise a slot follows whichever of its panels changed last, and a dot marks a
tab with news you have not seen. The header folds its buttons into a menu (**⋯**) on narrow
windows, and the status bar drops items as the window narrows. Warnings and errors also show as
toasts, so they are not missed when the status bar is hidden.

Text in any script is shown: characters the bundled fonts lack (Chinese, Japanese, Korean,
Arabic, Devanagari...) are drawn with a matching system font, looked up when first needed.

## Honest limitations

- **MCP servers only see their own tool calls.** In Claude Desktop, GlassBox cannot see your
  conversation, Claude's prose, or calls to other servers, unless those servers are wrapped with
  the proxy, and then it sees only their JSON-RPC traffic.
- **Tool-call arguments arrive complete.** Neither hooks nor MCP stream a file while Claude is
  generating it. The typing animation in the code panel is a fast replay of the finished content,
  not a live view of token generation.
- **Claude Desktop chat prose is invisible.** There is no hook or API for it.
- **Scene data via tools costs output tokens.** `scene_apply`, `code_show`, `preview_write` and
  `status_note` are real tool calls: Claude writes their arguments as output tokens. The scene
  schema is compact on purpose (an `array` op places thousands of blocks in one call), but it is
  not free. The passive modes (hooks, proxy) cost zero tokens. The GlassBox MCP server, which
  `glassbox install` also registers with Claude Code, adds its tool definitions and a short,
  neutral description to each session's context; it does not tell Claude to use the tools unless
  you ask for GlassBox output (remove it with `claude mcp remove --scope user glassbox` if you
  never do).
- **Cowork is not supported.**
- **Blender MCP (and similar) sends Python, not geometry.** When wrapped, GlassBox shows the
  script Claude sent and the server's reply; it cannot render the Blender scene.
- **Hooks see only the agents GlassBox connects to:** Claude Code, Codex, DeepSeek Harness and
  Codewhale (see [docs/AGENTS.md](docs/AGENTS.md)). Other agents and IDE integrations (aider,
  Continue, OpenCode, Cline) are invisible.
- Claude Desktop must be fully restarted after its config changes.
- **The MCP server does not start the app.** A GlassBox tool call while the app is closed shows
  nothing and tells Claude the app is not running; run `glassbox launch`. (Opt in to starting it
  on the server's first tool call with `GLASSBOX_AUTOLAUNCH=1` in the server's `env`.) The scene
  built so far is kept by the server and replayed on the next GlassBox tool call after the app is
  back, also after the app was restarted.
- **HUD transparency depends on the graphics backend.** With the default OpenGL backend on
  Windows the whole HUD window fades (a Win32 layered window), instead of only the panel
  backgrounds. Forcing OpenGL on Linux gives no HUD transparency at all. See
  [Settings and graphics backend](#settings-and-graphics-backend).

## Platform status

- **Windows 11:** built and tested (the full test suite passes, clippy is clean) and run on a real
  machine: the demo end to end and the RAM measurements below.
- **macOS and Linux:** the code has platform-specific paths for both (Unix sockets, Metal/Vulkan,
  `.app`/`.dmg` and `.tar.gz` packaging, `install.sh`), and CI is set up to build and test on
  `macos-latest`, an Intel macOS runner and `ubuntu-latest` and to run the install and uninstall
  scripts there, but they **have not yet been compiled or run on real machines** by the authors.
  Releases label those builds experimental. Expect rough edges there, and please report them.

## Install

All installers are per-user and need no administrator rights. Each one copies the five binaries
(`glassbox`, `glassbox-app`, `glassbox-mcp`, `glassbox-proxy`, `glassbox-hook`) into one
directory and then runs `glassbox install`, which registers GlassBox with Claude Desktop and
Claude Code. Every config file it edits is backed up first, next to the original, as
`<file>.glassbox-backup-<unix-ms>`.

### Windows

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
[Troubleshooting](#troubleshooting).

To remove, run the uninstaller that the installer keeps next to the binaries:
`powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Programs\GlassBox\bin\uninstall.ps1"`.
`-RemoveData` also deletes `%LOCALAPPDATA%\GlassBox` (the preview sandbox and settings), and
`-KeepConfig` leaves the agents' configs untouched. Quit Claude Desktop first if you wrapped
MCP servers with `glassbox wrap`. The uninstaller will not stop those servers mid-session; it
asks you to quit Claude Desktop. If it cannot remove GlassBox from every agent config, it keeps
the binaries and stops, so no agent is left pointing at a deleted program. Fix the reported
problem and run it again, or pass `-Force`.

### macOS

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
so it follows you when you switch; this has not yet been checked on a real Mac (see
[Platform status](#platform-status)).

### Linux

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

### Verifying a download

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

### From source

Requires Rust 1.95 or newer ([rustup.rs](https://rustup.rs)).

```bash
git clone https://github.com/aneeshk35/glassbox && cd glassbox
./scripts/install.sh --from-source            # macOS / Linux
```

```powershell
.\scripts\install.ps1 -FromSource -AddToPath  # Windows
```

### Claude Desktop extension (.mcpb)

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
The extension has no settings of its own for this. Do not install the extension and run
`glassbox install --desktop` as well: Claude Desktop would then list two GlassBox servers.

### Claude Code plugin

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
[Watching a chat](#watching-a-chat-glassbox-on)).

## The demo

```bash
glassbox demo
```

starts the app (if it is not running) and plays a scripted session: a Claude Code session with an
Explore subagent writes a landing page, edits it and runs its tests, and a research subagent
searches the web and reads pages, while a small city rises in the 3D viewport; then three more
chats turned on with `/glassbox on` work side by side (one waits on a permission prompt, one
searches the web). Options:
`--scenario all|code|city|agents|research|chats`, `--speed 2`, `--preview` (also opens
the landing page in the live preview), `--no-launch`, `--print` (write the events to stdout as
NDJSON instead of sending them; no app needed).

Then check your setup:

```bash
glassbox doctor
```

## Replaying a recorded session

Claude Code keeps a transcript of every session in
`~/.claude/projects/<project>/<session>.jsonl`. `glassbox replay` plays one into the app as the
hook events Claude Code would have sent live:

```bash
glassbox replay ~/.claude/projects/my-project/<session-id>.jsonl
glassbox replay session.jsonl --speed 4 --max-gap 0.5
glassbox replay session.jsonl --dry-run     # count the events by kind; sends nothing
```

Prompts you typed become `UserPromptSubmit`, tool calls `PreToolUse` and `PostToolUse` (or
`PostToolUseFailure`), Claude's text `MessageDisplay`, and the end of each turn `Stop`.
Subagent (sidechain) lines keep their subagent, and the subagents' own transcripts, which
Claude Code keeps next to the session's in `<session>/subagents/agent-<id>.jsonl`, are merged in
by time (at most 32 of them, the most recently changed), so a subagent's calls appear where they
happened, under its type; Claude Code's own meta, reminder and
notification lines are skipped, as are lines it cannot read, without stopping the replay. Pauses
follow the real timestamps, capped at `--max-gap` seconds (default 2) and divided by `--speed`
(0.1 to 50; values outside are clamped, and the command says so). Events with no pause between
them are still sent at most about 1,000 a second; the app takes them into a queue of 8,192 and
drops what does not fit, so if its window is hidden or busy during a very fast replay of a long
session, some events may be lost (the command warns when it had to hold back, or sent more than 8,192
within 30 seconds). A transcript that ends mid-call (a session still running) leaves that call
and its turn open, as they were (a subagent's open call leaves only its subagent open); the dry
run says how many calls had no result. File changes come from the transcript, never from the
files as they are today, and a write or edit the transcript records as failed or denied is taken
back (unless another edit of the same file changed it since). The events carry the transcript's
session id, so the replay shows up as that session. The transcript is read as it is sent, so
memory does not grow with its length (a few tens of MB beyond the 64 MiB it may keep for calls
still waiting for their result), and it is only read; nothing in it leaves your machine. Like `demo`, it starts the app if it is not running (`--no-launch` to fail instead).

## Using with Claude Code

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
   [Watching a chat](#watching-a-chat-glassbox-on). The file is marked as GlassBox's; if a skill
   of your own named `glassbox` is already there, it is left alone and `glassbox doctor` says so.
   An older GlassBox version of the file is backed up before it is replaced, and
   `glassbox uninstall --code` removes only GlassBox's own file.

Hooks apply to sessions started after installing. Use `--no-hooks` to register only the tools
(that also skips the `/glassbox` command, which needs the hooks); later installs remember it
until `--hooks`. If the GlassBox Claude Code plugin is enabled, `glassbox install` leaves Claude
Code to it (both would forward every event twice), and if the GlassBox `.mcpb` extension is
installed in Claude Desktop, it does not add a second GlassBox server there.

## Watching a chat: /glassbox on

The hooks see every Claude Code session, but you choose which chats GlassBox shows. In any Claude
Code chat (the terminal or the desktop app's Code tab), type:

```text
/glassbox on
```

GlassBox opens (if it is not running yet) and shows that chat. The command is handled outside
the conversation, by `glassbox-hook` and the app; Claude only answers with the one line the hook
reports ("GlassBox: showing this chat", or what went wrong, such as the app not starting in
time). Claude Code waits for GlassBox's `UserPromptSubmit` hook so that line can reach Claude;
every other GlassBox hook runs in the background. `/glassbox off` stops showing the chat; a bare
`/glassbox` means on. With the Claude Code plugin the command is `/glassbox:glassbox on`.

- **Starting the app.** When `glassbox-hook` sees `/glassbox on` and the app is not running, it
  starts the `glassbox-app` installed next to it, waits up to 3 seconds for it, then sends the
  event. It never starts the app for any other event or for `off`; for every other event the
  hook does one string comparison more than before. Set `GLASSBOX_HOOK_NO_LAUNCH=1` in the
  environment Claude Code runs hooks with to turn this off. A `/glassbox off` typed while the
  app is closed takes the chat off the list of chats GlassBox remembers, so it stays off when
  the app next starts. If two copies of the app start at the same moment, the second hands over
  to the first and exits.
- **After `/clear`.** Claude Code starts a new session in the same chat; GlassBox keeps showing
  it in place of the old one (same folder, within a few seconds), with no new `/glassbox on`.
- **From a terminal.** `glassbox chat on` shows the most recently active Claude Code chat, and
  `glassbox chat on --session <id>` a specific one. `glassbox chat off` stops showing the most
  recently active chat GlassBox shows (or the one given with `--session <id>`; with the app
  closed, that chat is taken off its saved list so it stays off at the next start). `chat on` starts
  the app if needed (`--no-launch` to fail instead); an app it had to start has not seen any
  chat yet, so without `--session` it only starts it and says so. An app older than this CLI
  ignores the request; if nothing changes, update the app.
- **What is always shown.** Only Claude Code hook sessions wait for `/glassbox on`. GlassBox's
  own MCP tools (Claude Desktop), wrapped MCP servers, the usage meter, `glassbox demo` and
  `glassbox replay` are shown as before (usage of a chat GlassBox has seen but that is not
  turned on is left out). The **chats** setting (Settings > Chats) switches between *Only chats
  turned on with /glassbox on* (the default) and *Every Claude Code chat* (the 0.1 behavior).
  With every chat, `/glassbox off` hides a chat until it says `/glassbox on` again.
- **The main window** shows one chat at a time: the one you last turned on, else the most
  recently active one. `/glassbox on` switches to its chat and brings the window forward (the
  HUD stays the HUD and shows it). The session picker in the header lists the chats shown by
  title and switches between them. With no chat turned on, the window says how to turn one on
  (and whether the `/glassbox` command is installed) and lists the chats GlassBox has seen, each
  with a **Show** button. With *Every Claude Code chat*, it shows every chat at once until you
  pick one. The window title, the taskbar icon and the alerts follow every chat shown; a chat
  turned off no longer counts. **Clear** clears the chats' histories too: they do not come back
  from their transcripts, unless you undo the clear.
- **The chat strip** under the header has a chip per chat shown: its state (working, needs you,
  done...), its title and its folder. The chip of the chat in the main window is raised; a chat
  that starts to need you gets an amber outline and one short pulse. Click a chip to show its
  chat. Hover it (or right-click) to **Pop out** the chat, **Turn off** the chat or **Copy
  session id**. Right-click also **Pin**s a chat (pinned chips come first) and **Rename**s it: the
  nickname (up to 40 characters; empty brings the title back) shows on its chip, its overview
  tile, its pop-out and in the session picker, and is kept in `watched-chats.json`. Chips stay
  in the order their chats were turned on; drag one to move it (Esc cancels), and the order is
  kept in `state.json`. `[chats] order = "recent"` in `config.toml` puts the most recently
  active first instead. The strip holds still while the pointer is on it or one of its menus is open,
  scrolls sideways with a trackpad or Shift+wheel, and counts the chips out of view ("+3", a
  click lists them). **+** lists the chats GlassBox has seen but does not show (click one to
  show it) and says how to add one. A tall, narrow window shows a smaller strip under its state card.
- **Switching chats.** Ctrl+Tab and Ctrl+Shift+Tab go to the next and previous chat in the
  strip, Alt+Right and Alt+Left too, and Ctrl+1 to Ctrl+9 pick one (Ctrl+9 the last). A
  deliberate sideways swipe on a trackpad over the main view switches to the next or previous
  chat, once per swipe (not over the code and files panels, which scroll sideways themselves).
  The new chat slides in, unless Reduce Motion is on. Selection keys (J, K, Enter...) go to the
  view under the pointer, else the one you clicked last, else the main view, wherever the pointer is
  in that view while no button has the keyboard focus (Esc drops it). The chat-switching
  keys and swipes work in the main window; a pop-out stays on its own chat.
- **Overview.** The **Overview** chip at the left of the strip shows every chat at once, each as
  a live tile: its state, title and folder, what it is doing, its last tool calls and, when it
  researched in the last few minutes, its latest research step. Click a tile to show that chat;
  each tile has a pop-out button. Narrow windows get fewer columns; past three rows the
  overview scrolls. The header then shows the state of every chat. Opening the overview ends a
  replay. Esc leaves it.
- **Pop-outs.** **Pop out** gives a chat a window of its own (560 x 720 the first time, then the
  size it last had) with a compact header: the chat's state, its title, a pin that keeps the
  window on top of other windows, and **Pop back in**, which closes it and shows the chat in the
  main window. A small pop-out shows the HUD's compact card or ticker; right-click it for the
  pin and **Pop back in**. At most 6 chats can pop out at once; turning a chat off closes its window. Pop-outs open
  at exit reopen where they were (and pinned as they were) after a restart, as their chats
  show up in the first 15 seconds, with `[layout] restore_last` on (at most 6).
- **Remembered.** Chats you turned on stay on across app restarts: the app keeps up to 50 of
  them in `watched-chats.json` in its data folder and forgets a chat after 14 days without
  activity. When a chat is turned on, its history so far is read from its transcript (subagents
  included, the last 1,500 events or so), so it does not start empty; its title comes from the
  title the desktop app gave the chat, else its first prompt, else its folder name.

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

## Using with Claude Desktop

`glassbox install --desktop` adds this to every Claude Desktop config it finds
(`claude_desktop_config.json`; on Windows this includes the Microsoft Store / MSIX location):

```json
"mcpServers": {
  "glassbox": { "command": "<absolute path to glassbox-mcp>", "args": [], "env": {} }
}
```

Fully quit and restart Claude Desktop. Claude then has four tools:

| Tool | What it does |
|---|---|
| `scene_apply` | Build a 3D scene with a batch of ops (boxes, extrusions, cylinders, arrays of thousands of instances, lights, camera). See [docs/SCENE_API.md](docs/SCENE_API.md). |
| `code_show` | Show a file in the code panel (display only). |
| `preview_write` | Write HTML/CSS/JS into a private sandbox folder and show it live in your browser. |
| `status_note` | Show a one-line status in the HUD. |

Ask for it in plain words: *"Build me a small city in GlassBox"*, *"Show the code in GlassBox as
you write it"*, *"Make a landing page and preview it in GlassBox"*. The server's instructions to
Claude only describe the tools; Claude calls them when you ask for GlassBox output. Start the app
first (`glassbox launch`): a tool call does not open it, and when it is closed the tool tells
Claude so. To have the server start the app on its first tool call instead, set
`GLASSBOX_AUTOLAUNCH=1` in the server's `env`. The Claude Desktop entry written by
`glassbox install` and the `.mcpb` extension set it (Claude only calls GlassBox's tools there when
you ask for them); Claude Code sessions do not. The server keeps its own copy of the scene, so a
scene built while the app was closed, or before it restarted, appears on the next tool call after
it is running.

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

## What's new in 0.3

- **Codex.** `glassbox install --codex` adds hooks to Codex (CLI and desktop app) and a
  `$glassbox` skill. Trust the hooks once in Codex (Settings > Hooks, or `/hooks`), then type
  `$glassbox on` in a chat, or pick it from the recent Codex chats in the strip's **+** menu.
  History and web research come from Codex's session log, read only for chats you turned on;
  the subagents a chat spawns show under it. See [docs/AGENTS.md](docs/AGENTS.md#codex).
- **DeepSeek.** Claude Code on DeepSeek's API needs no setup: its chats are badged
  "Claude · DeepSeek" and their cost figures are hidden (GlassBox's prices are Anthropic's).
  DeepSeek Harness (`install --dsh`) is experimental and Codewhale (`install --codewhale`) is
  behind a flag; both are off in `[providers]` (Settings > Providers) until you turn them on.
- **Agent badges.** Every chip, tile and pop-out names its agent ("Claude", "Codex", "DeepSeek
  Harness", "Codewhale").
- **Widgets and layout.** Overview tiles come in three sizes (Small 1×1, Medium 2×1, Large
  2×2 cells): drag a tile to move it, drag its corner grip or use its right-click menu to
  resize. Panels get the same sizes (right-click a panel's title row, or Tab to it and press Enter; Small folds it to a
  header bar with its live line) and can be dragged by the title row to dock left, right, at
  the bottom or as a tab next to another panel; Esc cancels a drag. A panel with nothing to show joins a neighbour as a
  tab until it has content. **Pop out** in the same menu gives a panel (Activity, Code, Scene,
  Research, Terminal, Files) a window of its own that follows the main window's chat; closing
  that window, or its **Dock back in** button, puts the panel back where it was. The Scene in
  its own window is the same 3D view (one scene, one renderer), and the main window always
  keeps one panel. The layout (panels popped out included), the chip order and window positions are kept in
  `state.json` and restored on start (`[layout] restore_last`); Settings > Layout > Reset
  layout goes back to the automatic layout.
- **Customization.** A light theme and a System setting that follows the OS; accent and state
  colours; UI zoom; reduce motion; compact density. Chips can be pinned, renamed and dragged
  into order. Zen mode (Ctrl+Shift+Z; Cmd+Shift+Z on macOS) drops the 3D scene entirely.
- **Settings in `config.toml`.** A commented file you can edit by hand while GlassBox runs; the
  0.2 `settings.json` is migrated on the first start. Every key is listed in
  [docs/CONFIG.md](docs/CONFIG.md).
- **Turned-off chats clear at once** from the title, taskbar badge, status bar, header cost
  and alerts.
- **Research panel.** Failed searches and page reads say what happened in plain English
  ("Not found", "Blocked", "Timed out", "Rate limited", "Site error", "Couldn't reach",
  "Redirected"); the exact error is in the card's hover and its details (click the card). The
  Activity feed's chips for those calls use the same names, with the raw error on hover.
  Sites show as the same pill (letter badge and domain) on cards, in the sources list and on
  the HUD's research line, and sources are grouped by site (`github.com/owner` on code hosts).
  Site icons are opt-in (`[research] site_icons`, Windows only): see [Privacy](#privacy).
- **Tray and notifications.** Alerts can raise an OS notification (Windows toast, Linux D-Bus;
  none on macOS yet) and play a short chime; the tray icon offers Auto-watch new chats, Show
  GlassBox, Zen mode and Quit. A **Jump** button on a chat that needs you brings its terminal,
  editor or app to the front. Platform limits in 0.3: the system's Do Not Disturb is respected
  on Windows only; on macOS the chime is the system's "Tink" (or "Glass") sound; on Linux the
  only sound is the notification's own (so none with `native = false`), and Jump opens Codex
  and VS Code chats through their links but cannot raise other windows (those chats are shown
  in GlassBox instead). The keys are under `[notifications]` and `[chats]` in `config.toml`
  (see [docs/CONFIG.md](docs/CONFIG.md#notifications)).

## Hotkeys

| Keys | Action |
|---|---|
| Ctrl+Alt+Shift+G | Pin the window on top / unpin |
| Ctrl+Alt+Shift+H | Toggle HUD mode (the small translucent overlay) |
| Ctrl+Alt+Shift+P | Open the live preview in your browser (the latest `preview_write` project; if there is none, the active Claude Code session's folder when it has an `index.html`) |
| Ctrl+Alt+Shift+R | Reset (clear sessions and the scene; asks first) |
| F11 | Fullscreen on / off (only while GlassBox has focus; Esc also leaves fullscreen) |
| Ctrl+Shift+Z (Cmd+Shift+Z on macOS) | Zen mode on / off: no 3D scene (only while GlassBox has focus; also the header's cube button and `appearance.zen`) |

In the main window (when it has focus): Ctrl+Tab / Ctrl+Shift+Tab, Alt+Right / Alt+Left and
Ctrl+1..9 switch chats (see [Watching a chat](#watching-a-chat-glassbox-on)).

The Ctrl+Alt+Shift hotkeys are global, so they work while Claude Desktop or your editor has
focus. On macOS they are Ctrl+Option+Shift. They include Shift because Windows sends AltGr as
Ctrl+Alt: a global Ctrl+Alt+letter would swallow AltGr characters such as `]` on Czech or
Hungarian layouts. Change or turn off each one, or all global hotkeys, under `[hotkeys]` in
`config.toml` (Settings > Shortcuts has the switches; see [docs/CONFIG.md](docs/CONFIG.md)). A
hotkey that is not global (turned off system-wide, owned by another app, or on Wayland) still
works while GlassBox has focus, and the status bar says why. Zen mode is not global: on macOS it
is Cmd+Shift+Z, as zoom is Cmd+= / Cmd+- / Cmd+0.

HUD click-through (`advanced.hud_click_through`, off by default) is only turned on while the HUD
hotkey works globally, since it is then the only way back to a clickable window.

## Settings and graphics backend

The app's settings are: 3D quality (Low, Medium, High), always-on-top, start in HUD mode, HUD
opacity, reading edited files from disk to show them in full (up to 2 MiB), following the newest
file in the code panel, the optional usage receiver, which agents GlassBox listens to
(**Providers**), and **Graphics (next start)**. They are
saved to `config.toml` in the data directory (see [Privacy](#privacy)): a commented file you can
also edit by hand. [docs/CONFIG.md](docs/CONFIG.md) lists every key with its default, and the
`state.json` layout file. Edits apply while GlassBox runs (it looks when its window gains focus), and the
app keeps your comments and any keys it does not know when it writes the file. A 0.2
`settings.json` is converted on the first start and kept as `settings.json.v2-backup`. The
remembered layout goes to `state.json` next to it.

`glassbox-app` also accepts command-line flags, which override the saved settings for that run:
`--hud`, `--pinned`, `--quality low|medium|high` and `--graphics auto|gl|native`.

In `config.toml` the setting is `graphics = "auto"`, `"open_gl"` or `"native"` (`"gl"` is read
as `"open_gl"` too).

| Graphics setting | Windows | macOS | Linux |
|---|---|---|---|
| **Auto** (default) | OpenGL | Metal | wgpu's default choice (Vulkan, falling back to OpenGL) |
| **OpenGL** (`open_gl`) | OpenGL | Metal (wgpu has no OpenGL on macOS) | OpenGL |
| **Native** (`native`) | Direct3D 12 | Metal | wgpu's default choice (Vulkan, falling back to OpenGL) |

Why OpenGL is the Windows default: with Direct3D 12 (and Vulkan), enumerating GPUs loads the
user-mode driver stack of **every** GPU in the machine. On a test PC with an Intel iGPU and an
NVIDIA card, Direct3D 12 loaded both (`nvgpucomp64` 110 MB, `nvwgf2umx` 89 MB, `igc-default64`
81 MB, `igd12um64xeh` 61 MB) and GlassBox idled at 315 MB, against 44 MB with OpenGL (see
[Performance and RAM](#performance-and-ram)). OpenGL loads only the driver of the GPU that shows
the window.

The trade-off: an OpenGL window on Windows cannot be per-pixel transparent, so **HUD mode on
OpenGL fades the whole window** (a Win32 layered window with one alpha value, kept at 35% or more
so text stays readable) instead of making only the panel backgrounds see-through. Choose
**Native** if you want per-pixel HUD transparency and can spare the memory. On Linux, forcing
OpenGL gives no HUD transparency at all. Changes to the setting apply at the next start.

The standard wgpu environment variables win over the setting: `WGPU_BACKEND` (for example
`dx12`, `vulkan` or `gl`) picks the API, and `WGPU_POWER_PREF` (`low` or `high`) picks the GPU.
Without `WGPU_POWER_PREF`, the High quality tier prefers the discrete GPU and the other tiers
prefer the integrated one.

## Live preview security model

`preview_write` lets Claude put web pages on your screen, so it is deliberately boxed in:

- Files are written only inside a per-project sandbox in GlassBox's data directory
  (`<data dir>/preview/<project>`). Paths are validated: relative, no `..`, no drive letters,
  only `[A-Za-z0-9._-]` components, at most 64 files of 4 MiB per call.
- The app serves previews from a server bound to `127.0.0.1` only, never to your network. Each
  project gets its own random port (so its own browser origin) and its own random token, and
  requests with a foreign `Host` header are refused, so other web pages, including other
  previews, cannot read it. On Linux the browser is opened with a one-time link, so the token
  never appears on a command line other users could see.
- The app only serves `preview_write` roots that are inside the sandbox; symlinks and traversal
  attempts are rejected.
- **One exception:** when there is no `preview_write` project yet, the preview button /
  Ctrl+Alt+Shift+P serves the active Claude Code session's working folder (if it contains an `index.html`), which
  can include files other than the page itself. Hidden files and folders (`.env`, `.git/`...)
  are never served, also not through symlinks, junctions or Windows short names (`GIT~1`). This
  happens only when you ask for it.
- Nothing is executed on your machine except in your browser's normal web sandbox.

Details: [docs/SECURITY.md](docs/SECURITY.md).

## Optional usage meter

The app can show token and cost totals from Claude Code's OpenTelemetry export. It is off by
default; when you enable the usage receiver in the app's settings, it listens on
`127.0.0.1:4318` (the standard OTLP/HTTP port; if another collector already uses that port the
receiver cannot start). Then start Claude Code with:

```bash
export CLAUDE_CODE_ENABLE_TELEMETRY=1
export OTEL_LOGS_EXPORTER=otlp
export OTEL_EXPORTER_OTLP_PROTOCOL=http/json
export OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318
export OTEL_EXPORTER_OTLP_HEADERS=x-glassbox-key=<key>
```

`<key>` is this install's secret (in `usage-receiver.key` in GlassBox's data directory); the
receiver refuses telemetry without it, so other local users cannot feed it fake numbers. The
setup snippet under Settings > Token and cost usage has it filled in, ready to copy. If another
program holds port 4318, GlassBox says so instead of starting: Claude Code's telemetry (your
account email, session ids) would go to that program.

(PowerShell: `$env:CLAUDE_CODE_ENABLE_TELEMETRY = "1"` and so on.) Only the logs signal is used,
and only OTLP/HTTP **JSON** is accepted (not protobuf).

## Performance and RAM

GlassBox is built to stay out of the way: bounded event buffers, a render loop that sleeps when
nothing changes, and producers that drop events instead of blocking Claude.

**Measured** on Windows 11 with an Intel iGPU + NVIDIA RTX 5060 Ti, GlassBox 0.3.1 release build,
default settings and window. "RAM" is Task Manager's "Memory" column, i.e. the private working
set; the full working set, private bytes, older versions and other backends are in
[docs/PERFORMANCE.md](docs/PERFORMANCE.md), with the methodology.

| Scenario (0.3.1, default OpenGL backend) | RAM (private working set) | CPU (one core) |
|---|---|---|
| Idle (60 s after start) | 47.8 MB | ~0 (the render loop sleeps) |
| Three chats playing, two panels popped out | 51.0 MB (peak 51.8 MB) | ~8% |
| While every demo plays (`glassbox demo`) | 59.0 MB (peak 59.2 MB) | ~6% |
| After every demo | 57.7 MB | ~0 |
| Direct3D 12 backend (`--graphics native`), idle (measured on 0.1) | 314.8 MB | ~0 |

| Other measurements | |
|---|---|
| Hook (`glassbox-hook`), per invocation | ~10 ms wall time, including process start |
| 3D viewport, 100,000 boxes | one 12 ms frame to upload, then ~0.1 ms CPU / ~1 ms GPU per frame |
| Release binaries (0.3.1, Windows x64) | `glassbox-app` 18.3 MB, `glassbox` 2.2 MB, `glassbox-mcp` 797 KB, `glassbox-proxy` 459 KB, `glassbox-hook` 527 KB |

The figures include the system-font fallback's font index (about 2 MB). The 3D view's render
targets are capped at 64 MB, so a fullscreen 4K window renders the scene at a lower resolution
instead of allocating more.

macOS and Linux have not been measured yet (see [Platform status](#platform-status)).

## Privacy

- Everything runs locally. Producers talk to the app over a per-user named pipe (Windows) or a
  Unix socket (macOS, Linux) in a directory only you can access, and both ends check that the
  other belongs to the same user; see [docs/SECURITY.md](docs/SECURITY.md).
- No network access except the optional preview server and OTLP receiver, both bound to
  `127.0.0.1`, and the opt-in site icons below.
- **Site icons are off by default.** With `[research] site_icons = true` (Settings > Research >
  Show site icons), GlassBox asks each site the agent opened (read or visited; not search
  results it only listed) for its `/favicon.ico`: only sites on screen, once per run, on a
  short background thread (never at idle), at most 16 KB each and about 3 s per site, no
  cookies or credentials. Never an IP address or a local or internal name, and never a name
  that resolves to a loopback, private or link-local address (checked before each request,
  redirects included; a DNS answer that changes between that check and the connection is not
  caught). Turning it off stops fetching at once. PNG and ICO icons
  are cached in the data directory's `favicons` folder (at most 200, least recently used
  removed first). This is Windows only in 0.3 (it uses WinHTTP); on macOS and Linux sites keep
  their letter badges.
- No LLM or API calls, no telemetry, no update checks.
- Events live in memory (bounded) and are gone when the app quits. Preview files stay in the
  sandbox until you delete them (`uninstall.ps1 -RemoveData` / `uninstall.sh --remove-data`).
- With "Read edited files from disk" on (the default), the app reads a file Claude Code edited
  (up to 2 MiB) to show it in full. It never writes to your project, and it never opens a
  network or device path (`\\host\share`, `\\?\UNC\...`, `\\.\...`) an agent named.
- The data directory (preview sandbox, `config.toml` and `state.json`) is
  `%LOCALAPPDATA%\GlassBox\GlassBox\data` on Windows,
  `~/Library/Application Support/dev.GlassBox.GlassBox` on macOS and
  `${XDG_DATA_HOME:-~/.local/share}/glassbox` on Linux (override with `GLASSBOX_DATA_DIR`).
  On macOS and Linux it is private to you (mode 0700; the files GlassBox writes there are 0600),
  and the app tightens one an older version created readable by others.

## Troubleshooting

Start with `glassbox doctor`. It checks the binaries, whether the app is reachable, every Claude
Desktop config location, the Claude Code hooks and MCP registration, and prints what to do next.
It exits with status 1 when something is broken. `--skip-claude` skips the
`claude mcp get glassbox` check (which starts the MCP server to test it). Doctor also warns when
the installed binaries (the app included) come from different releases, or when the running app
was started before an update. GlassBox never checks for updates by
itself; `glassbox update --check` asks GitHub's releases API for the latest release when you run
it (its only update check) and tells you whether to download a newer one.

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

Environment variables: `GLASSBOX_SOCKET` (IPC endpoint override), `GLASSBOX_DATA_DIR` (data
directory override), `GLASSBOX_AUTOLAUNCH=1` (MCP server starts the app on its first tool call;
off by default), `GLASSBOX_APP` (MCP server: the `glassbox-app` executable, or its directory, to start when it is
not installed next to `glassbox-mcp`),
`GLASSBOX_HOOK_TIMEOUT_MS` (hook deadline in ms, default 150, clamped to 10..2000),
`GLASSBOX_HOOK_DEBUG=1` (hook prints one diagnostic line to stderr), `GLASSBOX_PROXY_MIRROR=0`
(proxy passes through without mirroring), `GLASSBOX_CLAUDE_DESKTOP_CONFIG` (CLI: use this Claude
Desktop config file only), `CLAUDE_CONFIG_DIR` (Claude Code's config directory, honoured by the
CLI), `WGPU_BACKEND` / `WGPU_POWER_PREF` (app: graphics API and GPU, see
[Settings and graphics backend](#settings-and-graphics-backend)), `RUST_LOG` (app log level,
default `warn`, to stderr).

## Building from source

```bash
cargo build --release          # all binaries in target/release
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

The UI tests render the real app offscreen (no window opens) at 16 window shapes, from 120×80
to 4K at 200% and 3440×1440 ultrawide. They also run a resize storm from 1×1 to 5000×3000, click
through the tabs and menu at the minimum window size, and load hostile content: thousands of
calls, a 20,000-line file, and very long and non-Latin names. Set `GLASSBOX_UI_SNAPSHOT_DIR` to a
folder to save each render as a PNG for review:

```bash
GLASSBOX_UI_SNAPSHOT_DIR=/tmp/glassbox-ui cargo test -p glassbox-app
```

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

On Linux, install the windowing and GPU development packages first, e.g. on Debian/Ubuntu:
`pkg-config libx11-dev libx11-xcb-dev libxcb1-dev libxcursor-dev libxrandr-dev libxi-dev
libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libgl1-mesa-dev libegl1-mesa-dev libvulkan-dev`.

To measure memory and CPU on Windows without a window on screen, run
`scripts/measure-ram.ps1` after `cargo build --release` (see
[docs/PERFORMANCE.md](docs/PERFORMANCE.md)).

Release packaging: `scripts/package-windows.ps1`, `scripts/package-macos.sh` (universal binary,
`.app`, `.dmg`, `.mcpb`) and `scripts/package-linux.sh`, all writing to `dist/`. Tagging `v*`
runs them in CI and publishes a GitHub release.

## Project layout

```
crates/
  glassbox-core/       wire protocol, local IPC, event model, normaliser, scene schema,
                       MCP tool schemas, bounded model, layout engine, highlighter, paths,
                       transcript converter, /glassbox command and watched chats
  glassbox-viewport/   wgpu 3D renderer (instanced meshes, selection outline, lighting tiers)
  glassbox-app/        the eframe window, panels, HUD, hotkeys, preview server, OTLP receiver
  glassbox-hook/       Claude Code hook (tiny, never blocks)
  glassbox-mcp/        stdio MCP server with the GlassBox tools
  glassbox-proxy/      byte-exact MCP stdio proxy with mirroring
  glassbox-cli/        the `glassbox` command
scripts/               installers and packaging scripts
packaging/             macOS Info.plist, app icons, MCPB manifest, Claude Code plugin
docs/                  ARCHITECTURE, PROTOCOL, SCENE_API, PERFORMANCE, SECURITY
.claude-plugin/        Claude Code plugin marketplace
```

## License

MIT. See [LICENSE](LICENSE).
