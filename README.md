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
     TODO: a short GIF of the demo playing. -->

## Quick start in 3 steps

1. **Install.** Download the build for your system from the
   [releases page](https://github.com/aneeshk35/glassbox/releases) and run its installer (details
   in [Install](#install)). It connects GlassBox to Claude Code and Claude Desktop; add `-Codex`
   (Windows) or `--codex` (macOS, Linux) to connect Codex too.
2. **See it work.** Run `glassbox demo`: the app opens and plays a scripted session. If
   `glassbox` is not on your `PATH`, use the full path the installer printed.
3. **Watch your own chat.** Start a new Claude Code session and type `/glassbox on`. GlassBox
   shows only the chats you turn on. In Codex (installed with `-Codex` / `--codex`, or later
   with `glassbox install --codex`), trust GlassBox's hooks once (Settings > Hooks, or `/hooks`),
   then type `$glassbox on`.

## Contents

- [What it shows](#what-it-shows)
- [Install](#install)
- [Using it with Claude Code](#using-it-with-claude-code)
- [Using it with Claude Desktop](#using-it-with-claude-desktop)
- [Using it with Codex](#using-it-with-codex)
- [The demo](#the-demo)
- [What it cannot see](#what-it-cannot-see)
- [Privacy](#privacy)
- [Troubleshooting](#troubleshooting)
- [More documentation](#more-documentation)
- [License](#license)

## What it shows

- Native Rust + egui + wgpu. No Electron, no web view inside the app, small memory footprint
  (about 48 MB when idle on Windows; see [Performance and RAM](docs/USAGE.md#performance-and-ram)).
- Everything stays on your machine. No accounts, no telemetry, no LLM or API calls.
- Never slows Claude down: producers drop events rather than wait for the app.

The window has six panels:

- **Activity**: your prompts, Claude's replies and every tool call, newest first, with subagents
  and notifications.
- **Code**: the file Claude is writing or editing, highlighted and typed out as it lands.
- **Terminal**: shell commands and their output.
- **Research**: web searches and page reads, with their sources grouped by site.
- **Files**: every file the session touched; pick one to show it in the code panel.
- **Scene**: 3D scenes Claude builds with the `scene_apply` tool, rising block by block.

A **timeline** along the bottom scrubs back through the session. **HUD mode** shrinks GlassBox
to a small translucent overlay you can keep on top of your editor. The layout adapts to any
window: fullscreen, a tall strip, a wide band or a small corner window. A strip of chips under the
header shows each chat you are watching; the **Overview** shows them all at once.

**Looks** replace the panels with one picture of the work: a pocket tape recorder, a toy town, a
metro map, an aquarium, a departures board, a stained-glass window, loud posters or sheet music.
Each has options of its own and a small form for the HUD; pick one with the palette button.

Full tour of the window, panels, hotkeys and settings: [docs/USAGE.md](docs/USAGE.md).

## Install

All installers are per-user and need no administrator rights. They copy the GlassBox programs
into one folder and connect GlassBox to Claude Desktop and Claude Code. Every config file they
change is backed up first, next to the original. Every option is in
[docs/INSTALL.md](docs/INSTALL.md).

**Windows.** Download `GlassBox-<version>-windows-x64.zip` from the
[releases page](https://github.com/aneeshk35/glassbox/releases), extract it, and run:

```powershell
powershell -ExecutionPolicy Bypass -File .\install.ps1 -AddToPath
```

Add `-Codex` to connect Codex too, or `-Autostart` to start GlassBox when you sign in. Start the
app from the Start menu (**GlassBox**) or with `glassbox launch`. The Windows programs are not
code-signed yet: if Windows shows "Windows protected your PC", click **More info > Run anyway**,
and if GlassBox stays empty, see [Troubleshooting](#troubleshooting). To remove it, run
`uninstall.ps1` from `%LOCALAPPDATA%\Programs\GlassBox\bin`.

**macOS** (experimental). Download `GlassBox-<version>-macos-universal.dmg` (Apple Silicon and
Intel), open it, and run the installer from Terminal:

```bash
"/Volumes/GlassBox <version>/install.sh"
```

The app is not notarized. If macOS refuses to open it, go to **System Settings > Privacy &
Security** and click **Open Anyway**. To remove it, run `~/.local/bin/glassbox-uninstall`.

**Linux** (experimental). Needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12 or later):

```bash
tar xzf GlassBox-<version>-linux-x64.tar.gz
./GlassBox-<version>-linux-x64/install.sh
```

On Wayland there are no global hotkeys and no always-on-top; an X11 session has no such limits.
Claude Desktop has no official Linux build; Claude Code works fully. To remove it, run
`~/.local/bin/glassbox-uninstall`.

The macOS and Linux builds have not yet been run on real machines by the authors; please report
rough edges. [docs/INSTALL.md](docs/INSTALL.md) also covers checking a download against
`SHA256SUMS.txt`, installing from source, the Claude Desktop extension (`.mcpb`) and the Claude
Code plugin.

## Using it with Claude Code

The installer adds a small hook to Claude Code, registers GlassBox's tools, and adds a
`/glassbox` command. Hooks apply to sessions started after installing.

In any Claude Code chat (the terminal or the desktop app's Code tab), type:

```text
/glassbox on
```

GlassBox opens if it is not running and shows that chat. `/glassbox off` stops showing it. Your
choice is remembered across restarts. Turn on as many chats as you like: each gets a chip in the
strip under the header, and Ctrl+Tab or Ctrl+1 to Ctrl+9 switch between them. From a terminal,
`glassbox chat on` shows the most recently active chat.

The hooks cost no extra tokens: they only report what Claude Code already does. With the
Claude Code plugin instead of the installer, the command is `/glassbox:glassbox on`.

More: [Watching a chat](docs/USAGE.md#watching-a-chat-glassbox-on) and
[what the installer changes in Claude Code](docs/INSTALL.md#what-glassbox-install-sets-up-in-claude-code).

## Using it with Claude Desktop

After installing, fully quit Claude Desktop (from the tray icon or menu bar, not just the window)
and start it again. Claude then has four GlassBox tools: `scene_apply` (3D scenes), `code_show`
(show a file), `preview_write` (a live web page in your browser) and `status_note` (a one-line
status). Ask in plain words:

- *"Build me a small city in GlassBox"*
- *"Show the code in GlassBox as you write it"*
- *"Make a landing page and preview it in GlassBox"*

Claude Desktop does not let GlassBox see your conversation, only calls to GlassBox's own tools.
These tool calls cost output tokens, because Claude writes their arguments. To see the traffic of
your other MCP servers too, wrap them with `glassbox wrap` (see
[Wrapping other MCP servers](docs/INSTALL.md#wrapping-other-mcp-servers)).

More: [Using with Claude Desktop](docs/USAGE.md#using-with-claude-desktop) and the
[3D scene format](docs/SCENE_API.md).

## Using it with Codex

Install with `-Codex` (Windows) or `--codex` (macOS, Linux), or run `glassbox install --codex`
later. Trust GlassBox's hooks once in Codex (Settings > Hooks, or `/hooks`), then type
`$glassbox on` in a chat, or pick it from the recent Codex chats in the strip's **+** menu.

DeepSeek: Claude Code on DeepSeek's API needs no setup. DeepSeek Harness and Codewhale are
experimental and off until you turn them on. Details for every agent:
[docs/AGENTS.md](docs/AGENTS.md).

## The demo

```bash
glassbox demo
```

starts the app and plays a scripted session: a Claude Code session writes and tests a landing
page, a research subagent searches the web, a small city rises in the 3D view, and three more
chats work side by side. `--scenario code|city|agents|research|chats` plays one part and
`--speed 2` plays it faster. Then check your setup:

```bash
glassbox doctor
```

You can also replay a real Claude Code session from its transcript with `glassbox replay`; see
[Replaying a recorded session](docs/USAGE.md#replaying-a-recorded-session).

## What it cannot see

- **Claude Desktop chat text.** There is no hook or API for it; GlassBox sees only calls to its
  own tools and to MCP servers you wrapped.
- **Code as it is generated.** Tool calls arrive complete. The typing animation is a fast replay
  of the finished file, not a live view of Claude thinking.
- **Other agents.** Only Claude Code, Claude Desktop, Codex, DeepSeek Harness and Codewhale.
  Cowork, aider, Continue, OpenCode and Cline are not supported.
- **Events while the app is closed.** They are dropped. Start the app with `glassbox launch`,
  or let `/glassbox on` start it.

The full list: [Honest limitations](docs/USAGE.md#honest-limitations).

## Privacy

- Everything runs on your machine. The parts talk to each other over a private per-user
  channel that only your account can use.
- No accounts, no telemetry, no LLM or API calls, and no automatic update checks.
- The only network listeners are the live preview server and the optional usage meter, both
  reachable only from your own machine (`127.0.0.1`). Site icons in the Research panel are off
  unless you turn them on.
- Events are kept in memory only and are gone when the app quits.
- GlassBox may read a file Claude edited to show it in full; it never writes to your project.

Details, including where settings are stored: [Privacy in detail](docs/USAGE.md#privacy-in-detail)
and [docs/SECURITY.md](docs/SECURITY.md).

## Troubleshooting

Start with `glassbox doctor`: it checks the install, the app and each agent's setup, and says
what to do next.

1. **Nothing appears for Claude Code.** Hooks apply only to sessions started after installing,
   and GlassBox shows only chats you turned on: start a new session and type `/glassbox on`.
2. **Claude Desktop does not show the GlassBox tools.** Quit it completely (tray icon or menu bar
   > Quit; closing the window is not enough) and start it again.
3. **The app is not running.** Run `glassbox launch`. To have it start at sign-in, re-run the
   installer with `-Autostart` (Windows) or `--autostart` (macOS, Linux).
4. **Windows blocks GlassBox, or it stays empty.** Smart App Control or SmartScreen blocked the
   unsigned programs. See
   [the Windows section of TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md#common-problems).
5. **The window is black or blank, or will not start.** Try the other graphics backend:
   `glassbox-app --graphics native` (or `--graphics gl`), then make it permanent in the settings.

More problems, undoing an install by hand, and every environment variable:
[docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

## More documentation

| Document | What is in it |
|---|---|
| [docs/INSTALL.md](docs/INSTALL.md) | Every install option, uninstalling, verifying downloads, the `.mcpb` extension, the Claude Code plugin, wrapping MCP servers |
| [docs/USAGE.md](docs/USAGE.md) | The window and panels, watching chats, hotkeys, settings and graphics backend, live preview security, usage meter, performance, privacy, limitations |
| [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) | Common problems and environment variables |
| [docs/AGENTS.md](docs/AGENTS.md) | Codex, DeepSeek and the other agents GlassBox can watch |
| [docs/CONFIG.md](docs/CONFIG.md) | Every `config.toml` key |
| [docs/SCENE_API.md](docs/SCENE_API.md) | The 3D scene format for `scene_apply` |
| [docs/SECURITY.md](docs/SECURITY.md) | Security model |
| [docs/PERFORMANCE.md](docs/PERFORMANCE.md) | Memory and CPU measurements and method |
| [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) | Building from source, tests, packaging, project layout |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [docs/PROTOCOL.md](docs/PROTOCOL.md) | How the parts fit together and talk |
| [CHANGELOG.md](CHANGELOG.md) | What changed in each release |

## License

MIT. See [LICENSE](LICENSE). The release builds include open-source Rust crates and the Inter
and JetBrains Mono fonts (SIL Open Font License 1.1); their licenses are in
[THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).

Contributions are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md).
