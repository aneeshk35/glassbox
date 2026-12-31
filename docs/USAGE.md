# Using GlassBox

The full guide to the app: what it can see, the window and its panels, watching chats, the demo
and replay, hotkeys, settings, the live preview, the usage meter, performance, privacy and
limits. The short version is in the [README](../README.md). Installing is in
[INSTALL.md](INSTALL.md), problems in [TROUBLESHOOTING.md](TROUBLESHOOTING.md), and every
`config.toml` key in [CONFIG.md](CONFIG.md).

- [What you can see](#what-you-can-see)
- [The window](#the-window)
- [Panels, tiles and layout](#panels-tiles-and-layout)
- [Watching a chat: /glassbox on](#watching-a-chat-glassbox-on)
- [Codex and DeepSeek](#codex-and-deepseek)
- [Using with Claude Desktop](#using-with-claude-desktop)
- [The demo](#the-demo)
- [Replaying a recorded session](#replaying-a-recorded-session)
- [Research panel](#research-panel)
- [Tray and notifications](#tray-and-notifications)
- [Hotkeys](#hotkeys)
- [Looks](#looks)
- [Settings and graphics backend](#settings-and-graphics-backend)
- [Live preview security model](#live-preview-security-model)
- [Optional usage meter](#optional-usage-meter)
- [Performance and RAM](#performance-and-ram)
- [Privacy in detail](#privacy-in-detail)
- [Honest limitations](#honest-limitations)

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
| 3D scenes | When Claude calls GlassBox's `scene_apply` (the GlassBox MCP server is registered with Claude Code too) | When Claude calls `scene_apply` | No geometry (e.g. Blender MCP sends Python code, which is shown as code, with its [pictures](#pictures-from-blender)) |
| Live web preview | Via `preview_write` | Via `preview_write` | No |
| Session start / end | Yes | Start on the first tool call; no end event | Server start / exit |
| Extra tokens spent | **None** (passive) | Yes: tool calls are Claude output | **None** (passive) |

Wrapping MCP servers is set up with `glassbox wrap`; see
[INSTALL.md](INSTALL.md#wrapping-other-mcp-servers).

## The window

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

## Panels, tiles and layout

- **Overview tiles** come in three sizes (Small 1×1, Medium 2×1, Large 2×2 cells): drag a tile to
  move it, drag its corner grip or use its right-click menu to resize.
- **Panels** get the same sizes (right-click a panel's title row, or Tab to it and press Enter;
  Small folds it to a header bar with its live line) and can be dragged by the title row to dock
  left, right, at the bottom or as a tab next to another panel; Esc cancels a drag. A panel with
  nothing to show joins a neighbour as a tab until it has content.
- **Pop out** in the same menu gives a panel (Activity, Code, Scene, Research, Terminal, Files) a
  window of its own that follows the main window's chat; closing that window, or its **Dock back
  in** button, puts the panel back where it was. The Scene in its own window is the same 3D view
  (one scene, one renderer), and the main window always keeps one panel.
- **Remembered.** The layout (panels popped out included), the chip order and window positions
  are kept in `state.json` and restored on start (`[layout] restore_last`); Settings > Advanced > Panels >
  Reset layout goes back to the automatic layout.

## Pictures from Blender

GlassBox shows what Blender sends back while an agent works in it: screenshots of its window and
the renders it saves. The newest one shows in the **Scene** panel; the arrows in the panel's bar
step back through the earlier ones, and a button switches between the pictures and a scene built
with `scene_apply`. With a look on, the picture lies on a card over it: click it to enlarge or
shrink it, or close it until the next one comes. The card steps aside while an agent needs you.

They are pictures, not the model: you cannot turn the scene around in GlassBox.

To let Claude work in Blender, install the add-on and the MCP server from
[Blender Lab](https://www.blender.org/lab/mcp-server/) (Blender 5.1 or newer; the add-on needs
**Allow Online Access** in Blender's preferences and runs while Blender is open), then add the
server to Claude Code under the name `blender`:

```bash
claude mcp add --scope user blender -- blender-mcp
```

GlassBox takes a server for Blender's by the word "blender" in its name. For Claude Desktop, add the
server to its config and run `glassbox wrap blender` so GlassBox can see it.

- PNG and JPEG are shown, up to 8 MB and 9 megapixels each (a 4K render fits; a progressive JPEG
  up to 4 megapixels). The last 24 are kept, at most 8 MB together, in memory only: they are gone
  when you close GlassBox or clear the chat. A chat read back from its transcript has its
  screenshots but not its renders.
- A render is read from the path the call names, when it was written during that call. Turning off
  **Read edited files from disk** turns this off too.
- When the agent opens one of those renders itself, that is the same picture, shown once.
- Screenshots from other tools (browsers, your desktop) are not kept or shown, in the same chat
  either. A command counts as Blender's when it runs the `blender` program, not when it only
  mentions it.

## Looks

A look replaces the panels with one picture that shows what the agent is doing. Pick one with the
palette button in the header or under **Settings > Look**; **Panels** is the default and brings
the feed, the code and the terminal back. The chats and their events stay the same, all of it
local, with no extra AI calls. A look shows one chat and not the Scene panel, so **All chats in
one feed** and **Zen mode** leave the **⋯** menu while one is on.

| Look | What it is | How to read it |
|---|---|---|
| **Field Recorder** | A pocket tape recorder on a desk | The screen's colour is the kind of work, each paper line is a step, each plug-in module is a helper. |
| **Little Town** | A toy island town | Every file is a building that grows with the lines added; helpers arrive by boat. |
| **Metro** | A city metro map that draws itself | Every stop is a step, helpers are branch lines, the blue sign says what happens now. |
| **Aquarium** | A fish tank in 3D | The big fish is the agent, corals are files, small fish are helpers. |
| **Departures** | A split-flap board in a station hall | The top row is now, the rows below are the steps, trains are helpers. |
| **Stained Glass** | A church window | Every step lights a pane; side windows are helpers. |
| **Loud Poster** | Cut-paper posters | A new poster slams in for each step; ticket stubs keep the results. |
| **Sheet Music** | An engraved score | Every step is a note, every helper a staff of its own. |

What all of them do:

- **Needs you** is the loudest thing on screen, in a colour used for nothing else, with the
  command or question and an **Open chat** button. GlassBox only watches, so you answer in the
  chat itself.
- **Look back** by dragging the timeline or clicking a step; **Back to now** returns to live.
- **Real content**: the code being written, the command and its output, the files and the closing
  words come from the chat as they are. Secrets are hidden as in the panels.
- **A small key** says what the colours and shapes mean; once you know, turn off **Explain the
  picture** in the look's options.
- **Options**: every look has its own (colours, sky, water, paper...) and all share motion (Full,
  Calm or Still), text size and whether to show the current task or the whole chat. **Reset this
  look** puts it back. [CONFIG.md](CONFIG.md#looks) lists them all.

The HUD wears the look as well, in three sizes (One line, Normal, Large); turn that off
with **Use this look for the small overlay too**. A window smaller than 560 x 340 shows the panels until it is larger.
When nothing happens a look stands still and draws nothing.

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
What the skill file behind the command contains is in
[INSTALL.md](INSTALL.md#what-glassbox-install-sets-up-in-claude-code).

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
  HUD stays the HUD and shows it). The chat strip switches between them, and **⋯** > **All chats
  in one feed** mixes them (with the panels; not there while a [look](#looks) is on); a window too small for the strip has a picker in its header instead. With no chat turned on, the window says how to turn one on
  (and whether the `/glassbox` command is installed) and lists the chats GlassBox has seen, each
  with a **Show** button. With *Every Claude Code chat*, it shows every chat at once until you
  pick one. The window title, the taskbar icon and the alerts follow every chat shown; a chat
  turned off no longer counts, and it leaves the title, taskbar badge, status bar, header cost
  and alerts at once. **Clear** clears the chats' histories too: they do not come back
  from their transcripts, unless you undo the clear.
- **The chat strip** under the header has a chip per chat shown: its state (working, needs you,
  done...), its title and its folder. The chip of the chat in the main window is raised; a chat
  that starts to need you gets an amber outline and one short pulse. Click a chip to show its
  chat. Hover it (or right-click) to **Pop out** the chat, **Turn off** the chat or **Copy
  session id**. Right-click also **Pin**s a chat (pinned chips come first) and **Rename**s it: the
  nickname (up to 40 characters; empty brings the title back) shows on its chip, its overview
  tile and its pop-out, and is kept in `watched-chats.json`. Chips stay
  in the order their chats were turned on; drag one to move it (Esc cancels), and the order is
  kept in `state.json`. `[chats] order = "recent"` in `config.toml` puts the most recently
  active first instead. The strip holds still while the pointer is on it or one of its menus is open,
  scrolls sideways with a trackpad or Shift+wheel, and counts the chips out of view ("+3", a
  click lists them). **+** lists the chats GlassBox has seen but does not show (click one to
  show it) and says how to add one. A tall, narrow window shows a smaller strip under its state card.
- **Agent badges.** Every chip, tile and pop-out names its agent ("Claude", "Codex", "DeepSeek
  Harness", "Codewhale").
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
  replay. Esc leaves it. Tile sizes are under [Panels, tiles and layout](#panels-tiles-and-layout).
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

## Codex and DeepSeek

- **Codex.** `glassbox install --codex` adds hooks to Codex (CLI and desktop app) and a
  `$glassbox` skill. Trust the hooks once in Codex (Settings > Hooks, or `/hooks`), then type
  `$glassbox on` in a chat, or pick it from the recent Codex chats in the strip's **+** menu.
  History and web research come from Codex's session log, read only for chats you turned on;
  the subagents a chat spawns show under it. See [AGENTS.md](AGENTS.md#codex).
- **DeepSeek.** Claude Code on DeepSeek's API needs no setup: its chats are badged
  "Claude · DeepSeek" and their cost figures are hidden (GlassBox's prices are Anthropic's).
  DeepSeek Harness (`install --dsh`) is experimental and Codewhale (`install --codewhale`) is
  behind a flag; both are off in `[providers]` (Settings > Advanced > More agents) until you turn them on.

## Using with Claude Desktop

After `glassbox install --desktop` (see
[INSTALL.md](INSTALL.md#what-glassbox-install-sets-up-in-claude-desktop)), fully quit and restart
Claude Desktop. Claude then has four tools:

| Tool | What it does |
|---|---|
| `scene_apply` | Build a 3D scene with a batch of ops (boxes, extrusions, cylinders, arrays of thousands of instances, lights, camera). See [SCENE_API.md](SCENE_API.md). |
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
notification lines are skipped, as are lines it cannot read, without stopping the replay.

Pauses follow the real timestamps, capped at `--max-gap` seconds (default 2) and divided by
`--speed` (0.1 to 50; values outside are clamped, and the command says so). Events with no pause
between them are still sent at most about 1,000 a second; the app takes them into a queue of
8,192 and drops what does not fit, so if its window is hidden or busy during a very fast replay
of a long session, some events may be lost (the command warns when it had to hold back, or sent
more than 8,192 within 30 seconds).

A transcript that ends mid-call (a session still running) leaves that call
and its turn open, as they were (a subagent's open call leaves only its subagent open); the dry
run says how many calls had no result. File changes come from the transcript, never from the
files as they are today, and a write or edit the transcript records as failed or denied is taken
back (unless another edit of the same file changed it since). The events carry the transcript's
session id, so the replay shows up as that session. The transcript is read as it is sent, so
memory does not grow with its length (a few tens of MB beyond the 64 MiB it may keep for calls
still waiting for their result), and it is only read; nothing in it leaves your machine. Like
`demo`, it starts the app if it is not running (`--no-launch` to fail instead).

## Research panel

Failed searches and page reads say what happened in plain English ("Not found", "Blocked",
"Timed out", "Rate limited", "Site error", "Couldn't reach", "Redirected"); the exact error is in
the card's hover and its details (click the card). The Activity feed's chips for those calls use
the same names, with the raw error on hover. Sites show as the same pill (letter badge and
domain) on cards, in the sources list and on the HUD's research line, and sources are grouped by
site (`github.com/owner` on code hosts). Site icons are opt-in (`[research] site_icons`, Windows
only): see [Privacy in detail](#privacy-in-detail).

## Tray and notifications

Alerts can raise an OS notification (Windows toast, Linux D-Bus; none on macOS yet) and play a
short chime; the tray icon offers Auto-watch new chats, Show GlassBox, Zen mode and Quit. A
**Jump** button on a chat that needs you brings its terminal, editor or app to the front.

Platform limits in 0.3: the system's Do Not Disturb is respected on Windows only; on macOS the
chime is the system's "Tink" (or "Glass") sound; on Linux the only sound is the notification's
own (so none with `native = false`), and Jump opens Codex and VS Code chats through their links
but cannot raise other windows (those chats are shown in GlassBox instead). The keys are under
`[notifications]` and `[chats]` in `config.toml` (see [CONFIG.md](CONFIG.md#notifications)).

## Hotkeys

| Keys | Action |
|---|---|
| Ctrl+Alt+Shift+G | Pin the window on top / unpin |
| Ctrl+Alt+Shift+H | Toggle HUD mode (the small translucent overlay) |
| Ctrl+Alt+Shift+P | Open the live preview in your browser (the latest `preview_write` project; if there is none, the active Claude Code session's folder when it has an `index.html`) |
| Ctrl+Alt+Shift+R | Reset (clear sessions and the scene; asks first) |
| F11 | Fullscreen on / off (only while GlassBox has focus; Esc also leaves fullscreen) |
| Ctrl+Shift+Z (Cmd+Shift+Z on macOS) | Zen mode on / off: no 3D scene (only while GlassBox has focus; also `appearance.zen` and, with the panels rather than a look, the header's **⋯** menu) |

In the main window (when it has focus): Ctrl+Tab / Ctrl+Shift+Tab, Alt+Right / Alt+Left and
Ctrl+1..9 switch chats (see [Watching a chat](#watching-a-chat-glassbox-on)).

The Ctrl+Alt+Shift hotkeys are global, so they work while Claude Desktop or your editor has
focus. On macOS they are Ctrl+Option+Shift. They include Shift because Windows sends AltGr as
Ctrl+Alt: a global Ctrl+Alt+letter would swallow AltGr characters such as `]` on Czech or
Hungarian layouts. Change or turn off each one, or all global hotkeys, under `[hotkeys]` in
`config.toml` (Settings > Advanced > Shortcuts has the switches; see [CONFIG.md](CONFIG.md)). A
hotkey that is not global (turned off system-wide, owned by another app, or on Wayland) still
works while GlassBox has focus, and the status bar says why. Zen mode is not global: on macOS it
is Cmd+Shift+Z, as zoom is Cmd+= / Cmd+- / Cmd+0.

HUD click-through (`advanced.hud_click_through`, off by default) is only turned on while the HUD
hotkey works globally, since it is then the only way back to a clickable window.

## Settings and graphics backend

Settings (**⋯** > **Settings**, or the gear in a narrow window) opens with what most people change: the
[look](#looks), theme, accent and zoom; which chats show; which agents GlassBox listens to; the
notifications; where the small overlay sits; and hiding secrets. **Advanced**, closed until you
open it, has the rest: the panels, the state colours, the 3D scene and graphics (including
**Graphics API (next start)**), the overlay's opacity and click-through, quiet times, research,
the experimental agents, the usage receiver, the shortcuts, **Extra numbers in the header and the
status bar** (agents, tools and files in the header, the event rate in the status bar) and the
diagnostics. They are
saved to `config.toml` in the data directory (see [Privacy in detail](#privacy-in-detail)): a
commented file you can also edit by hand. [CONFIG.md](CONFIG.md) lists every key with its
default, and the `state.json` layout file. Edits apply while GlassBox runs (it looks when its
window gains focus), and the app keeps your comments and any keys it does not know when it
writes the file. A 0.2 `settings.json` is converted on the first start and kept as
`settings.json.v2-backup`. The remembered layout goes to `state.json` next to it.

Appearance: a light theme and a System setting that follows the OS; accent and state colours; UI
zoom; reduce motion; compact density. Chips can be pinned, renamed and dragged into order. Zen
mode (Ctrl+Shift+Z; Cmd+Shift+Z on macOS) drops the 3D scene entirely.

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

Details: [SECURITY.md](SECURITY.md).

## Optional usage meter

The app can show token and cost totals from Claude Code's OpenTelemetry export. It is off by
default; when you enable the usage receiver under Settings > Advanced > Token and cost usage, it listens on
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
setup snippet under Settings > Advanced > Token and cost usage has it filled in, ready to copy. If another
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
[PERFORMANCE.md](PERFORMANCE.md), with the methodology.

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

macOS and Linux have not been measured yet (see
[Platform status](INSTALL.md#platform-status)).

## Privacy in detail

- Everything runs locally. Producers talk to the app over a per-user named pipe (Windows) or a
  Unix socket (macOS, Linux) in a directory only you can access, and both ends check that the
  other belongs to the same user; see [SECURITY.md](SECURITY.md).
- No network access except the optional preview server and OTLP receiver, both bound to
  `127.0.0.1`, and the opt-in site icons below.
- **Site icons are off by default.** With `[research] site_icons = true` (Settings > Advanced > Research >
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
- No LLM or API calls, no telemetry, no automatic update checks (`glassbox update --check` asks
  GitHub's releases API only when you run it).
- Events live in memory (bounded) and are gone when the app quits. Preview files stay in the
  sandbox until you delete them (`uninstall.ps1 -RemoveData` / `uninstall.sh --remove-data`).
- With "Read edited files from disk" on (the default), the app reads a file Claude Code edited
  (up to 2 MiB) to show it in full. It never writes to your project, and it never opens a
  network or device path (`\\host\share`, `\\?\UNC\...`, `\\.\...`) an agent named. A mapped
  network drive (`Z:`) looks like a local drive and is still read; turn the setting off if that
  matters.
- The data directory (preview sandbox, `config.toml` and `state.json`) is
  `%LOCALAPPDATA%\GlassBox\GlassBox\data` on Windows,
  `~/Library/Application Support/dev.GlassBox.GlassBox` on macOS and
  `${XDG_DATA_HOME:-~/.local/share}/glassbox` on Linux (override with `GLASSBOX_DATA_DIR`).
  On macOS and Linux it is private to you (mode 0700; the files GlassBox writes there are 0600),
  and the app tightens one an older version created readable by others.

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
  script Claude sent, the server's reply and the pictures Blender sends back; it cannot render the
  Blender scene itself.
- **Hooks see only the agents GlassBox connects to:** Claude Code, Codex, DeepSeek Harness and
  Codewhale (see [AGENTS.md](AGENTS.md)). Other agents and IDE integrations (aider,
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
