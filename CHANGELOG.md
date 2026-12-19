# Changelog

All notable changes to GlassBox are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.3.2] - Unreleased

### Fixed

- **`glassbox install` finds Claude Code's native install.** When `claude` is not on `PATH`,
  `install`, `uninstall` and `doctor` also look in `~/.local/bin`, where Claude's native installer
  puts it without always adding it to `PATH`, so the GlassBox tools get registered with Claude
  Code instead of only printing the command to run.

## [0.3.1] - 2026-12-18

### Added

- **Recent Codex chats in the strip's "+" menu.** Besides the chats a hook has shown, the menu
  lists up to 12 more Codex chats changed in the past week (archived ones left out), found on
  disk when the menu opens (on a background thread, kept for 30 seconds; nothing at idle) from
  file metadata, each session log's first line and Codex's chat names, never a prompt or a
  message. Picking one turns it on
  as `$glassbox on` does. None are listed with `codex = false` under `[providers]`.
- **Codex subagents.** The threads a Codex chat spawns show as its subagent activity, as Claude
  Code's subagents do: their session logs are merged into the chat's history by time and
  followed live with it (at most 16 per chat and 32 in all). A subagent's task and messages are no longer
  shown as the chat's prompt and messages.
- **Settings > Providers (agents):** a switch for Claude Code, Codex, DeepSeek Harness
  (experimental) and Codewhale (experimental), each with a one-line hint. It writes
  `[providers]` in `config.toml` and applies at once, as editing the file does.
- **Panel pop-outs.** A panel's title-row menu has **Pop out**: Activity, Code, Scene,
  Research, Terminal or Files gets a window of its own, beside the main window, showing the main
  window's chat. Closing the window (or its **Dock back in** button, or its menu) docks the
  panel back where it was. Which panels are popped out, where each docks back to and where its
  window was are kept in `state.json` (`"popped_out"` is no longer reserved) and restored with
  `[layout] restore_last`; Reset layout brings them all back. The Scene popped out is the same
  3D view (one scene, one renderer, no extra GPU memory). The main window keeps one panel
  (where Zen mode would leave it none, one docks back).

### Changed

- **`glassbox doctor` tells Codex hooks trusted for an older GlassBox command line from hooks
  not trusted yet.** Codex stops running a hook that changed until it is trusted again, though
  its old trust stays recorded; doctor counted that as trusted. Install now notes the trust
  Codex had for the hooks it changes (`codex-trust.json` in GlassBox's data folder) and says to
  trust them again; doctor then says "re-trust them after upgrading" (until they are trusted
  again, or an install puts back the hooks Codex trusted). GlassBox still never writes Codex's
  trust.
- **Activity feed: plain-English failures.** With `[research] friendly_errors` on (the
  default), the feed's chip of a failed web search or page read is named as in the Research
  panel ("Not found", "Blocked", "Rate limited", "Couldn't reach"…) instead of "404" or
  "failed"; the raw status and error are on the chip's hover. Unchanged when off.

### Fixed

- **A popped-out panel comes to the front when asked for.** "Show in Research" on a feed chip,
  a jump to a tool call or a file shown in the Code panel selected it in the panel's own window
  but left that window behind the main one; the window is now brought forward.
- **The cost meter no longer wakes an idle window once a minute.** It asked for a frame at every
  minute boundary for up to 20 minutes after the last usage report; it now ticks only while the
  newest report is fresh (its live dot), with a last frame when the dot goes out, and the next
  event or input rolls its sparkline on.
- **Every animation frame goes through the frame clock.** The window's tier crossfade, the
  activity cards' fold, the plan's check stroke, the panel tabs' underline slide and the panel
  icon's glow asked egui for repaints of their own; they now ask the app's frame clock, so they
  respect its frame caps and look the same. A plan step that is no longer done (its check was
  never drawn) stops asking for frames to stroke that unseen check out.

## [0.3.0] - 2026-12-17

### Added

- **Codex (CLI and desktop app).** `glassbox install --codex` (or a plain `install` when
  `$CODEX_HOME` exists) registers `glassbox-hook --client codex` in `$CODEX_HOME/hooks.json`
  and writes the `$glassbox` skill to `~/.agents/skills/glassbox/SKILL.md`. `$glassbox on|off`
  is answered by the hook, which blocks the prompt (no model call). The user trusts the hooks
  once in Codex; GlassBox never writes that trust, and `glassbox doctor` reports it. History,
  web searches and page opens come from the chat's rollout log (`.jsonl` and `.jsonl.zst`),
  read only for chats turned on and tailed only while such a chat works. `apply_patch` is read
  as per-file edits.
- **DeepSeek.** Claude Code on DeepSeek's API is detected from the host of
  `ANTHROPIC_BASE_URL` (only `api.deepseek.com`; the URL itself is never forwarded) or a
  `deepseek-*` model, badged "Claude · DeepSeek", and its Anthropic-priced cost figures are
  hidden. DeepSeek Harness (`install --dsh`, experimental) connects through its Claude Code
  hook bridge; Codewhale (`install --codewhale`) through its environment-variable hooks. Both
  are off until turned on in `[providers]`.
- **A provider badge** on chips, tiles and pop-outs. `[providers]` turns an agent off.
- **Overview tiles in three sizes** (Small, Medium, Large), moved by dragging and resized by a
  corner grip or the right-click menu, packed into a grid. Panels get the same sizes and dock
  left, right, at the bottom or as a tab; empty panels join a neighbour as a tab.
- **`config.toml`**, a commented settings file edited in place (comments and unknown keys
  kept), applied while the app runs; the 0.2 `settings.json` is migrated and kept as
  `settings.json.v2-backup`. **`state.json`** keeps the layout, chip order and window
  positions (restored with `[layout] restore_last`; pop-outs open at exit reopen). Every key
  is in [docs/CONFIG.md](docs/CONFIG.md).
- **Customization:** light theme and a System theme that follows the OS; accent, background
  tint and state colours; UI zoom; reduce motion; density. Chips can be pinned, renamed and
  dragged into order (`[chats] order`). Zen mode (Ctrl+Shift+Z, Cmd+Shift+Z on macOS,
  `appearance.zen`) does not create the 3D scene at all.
- **Notifications and tray.** "Needs you" (and, opt-in, long turns finishing) can raise a
  native notification (Windows toast, Linux D-Bus; none on macOS yet) and play a short chime
  (`[notifications] chime`: off, subtle or system), coalesced per chat and never for the chat
  already in front. A turn that fails (opt-in, `[notifications] failed`) only glows the window
  edge (and flashes the taskbar on Windows): no notification, no chime. The system's Do Not
  Disturb is respected on Windows only. On macOS the chime is a built-in system sound ("Tink"
  for subtle, "Glass" for system); on Linux it is the notification's sound hint, so there is no
  sound with `native = false`, and subtle and system sound the same. A tray icon offers
  Auto-watch new chats (`[chats] auto_watch_new`, which turns new chats on as if
  `/glassbox on` had been typed, and never brings back a chat you turned off), Zen mode, Show
  GlassBox and Quit. `glassbox uninstall` removes the notification registration.
- **Jump to chat.** A chat that needs you gets a Jump button (chip hover, tile, pop-out header
  and the alert menu) that brings its terminal, VS Code window, Codex thread or Claude Desktop to
  the front, falling back to flashing it on the taskbar. On Linux it opens Codex and VS Code
  chats through their links only; windows are not raised there, and other chats are shown in
  GlassBox instead. The hook records where a chat runs (the process chain, kept in memory
  only).
- **Research: plain-English failures** (`[research] friendly_errors`, on by default). A failed
  search or page read is named Blocked, Not found, Timed out, Rate limited, Site error,
  Couldn't reach, Redirected or Failed, from a pure classifier in `glassbox-core`
  (`friendly.rs`) tested against real error strings from Claude Code, Codex and common MCP
  servers. The raw error, status line and URL move to the card's hover and its details (click
  the card to keep them open).
- **Research: site pills.** Sites show as a pill (letter badge and domain) on cards, in the
  sources list and on the HUD's research line. Sources are grouped by registrable domain
  (`docs.rs`, `bbc.co.uk`), with the owner on code hosts (`github.com/rust-lang`)
  (`sites.rs`).
- **Research: site icons, opt-in** (`[research] site_icons`, off by default; Windows only).
  Fetches `https://<site>/favicon.ico` for sites the agent opened (not search results it only
  listed) that are on screen, on a short-lived background thread per batch (never at idle or on
  the UI thread), through WinHTTP: 16 KB cap, about 3 s per site, no cookies or credentials,
  public host names only, and only when every address the name resolves to is public
  (redirects followed by hand, each target checked the same way; DNS rebinding between the
  check and the connection is not caught). Turning it off drops the queue and stops the running batch. PNG and ICO are decoded with decoders
  already in the build; up to 200 icons are cached under the data folder's `favicons`, least
  recently used removed first. macOS and Linux keep letter badges.
- [docs/AGENTS.md](docs/AGENTS.md) (Codex, Claude Code on DeepSeek, DeepSeek Harness,
  Codewhale) and [docs/CONFIG.md](docs/CONFIG.md).

### Changed

- **"Done" alerts are off after upgrading from 0.2.** In 0.2, `alert_done` (on by default) only
  glowed and flashed the taskbar; in 0.3, `[notifications] done` also raises an OS notification
  for every long turn. The migration therefore writes `done = false` (the 0.3 default) whatever
  `settings.json` said, since 0.2 saved its default as if chosen. Turn it back on in Settings >
  Notifications or `config.toml`.
- **An app started from inside an agent no longer inherits the agent's environment.** When the
  hook (`/glassbox on`), the MCP server, or the CLI run from an agent's shell tool starts the
  app, it drops the agent's variables and credentials (`ANTHROPIC_*`, `CLAUDE*` except
  `CLAUDE_CONFIG_DIR` and `CLAUDE_CODE_GIT_BASH_PATH`, `OPENAI_*`, `CODEX_*` except
  `CODEX_HOME`, `DEEPSEEK_*`, `*_API_KEY`, `*_TOKEN`, `*_SECRET`, AWS and Google credentials),
  so the VS Code, Codex or browser that Jump to chat starts does not get them either. These
  names cannot be told apart from the user's own, so such an app also drops a `GITHUB_TOKEN` or
  `OPENAI_API_KEY` you set yourself. An app you start yourself (Explorer, a desktop entry,
  autostart, `glassbox launch` in your own terminal) keeps its environment as it is.
- **A plain `glassbox uninstall` also disconnects DeepSeek Harness and Codewhale** when
  GlassBox's files or hook entries are there (only GlassBox's own; nothing else is touched), so
  the uninstall scripts remove everything 0.3 adds.
- **Version 0.3.0 everywhere:** `--version`, the `glassbox doctor` header, Settings' About
  line, the MCP server's `serverInfo` and the plugin and `.mcpb` manifests (0.2 builds still
  said 0.1.0), so a stale `glassbox-hook` on `PATH` can be told apart.
- **Turned-off chats clear at once** from the title, taskbar badge, status bar, header cost and
  loop alerts.
- The Research rollup counts distinct sites rather than distinct host names.
- Colours come from a runtime palette (dark and light), with contrast tests on both.

## [0.2.0] - not released on its own (shipped in 0.3.0)

### Added

- **`/glassbox on` in a Claude Code chat** shows that chat in GlassBox; `/glassbox off` stops.
  `glassbox install --code` writes the `glassbox` skill to `~/.claude/skills/glassbox/SKILL.md`
  (or under `$CLAUDE_CONFIG_DIR`). The file is marked as GlassBox's: a skill of the user's own
  with the same name is never overwritten or removed, an older GlassBox version is backed up
  before it is replaced, `--dry-run` shows the file, `glassbox uninstall --code` removes only
  GlassBox's file and `glassbox doctor` reports it. The Claude Code plugin ships the same skill
  (`/glassbox:glassbox on`).
- **`glassbox-hook` starts the app on `/glassbox on`** when it is not running (the sibling
  `glassbox-app`, detached), waits up to 3 s and then sends the event. No other event starts
  anything or costs more than a string comparison. `GLASSBOX_HOOK_NO_LAUNCH=1` turns it off.
- **`glassbox chat on|off [--session ID]`**: the same from a terminal (without `--session`, `on`
  takes the most recently active Claude Code chat and `off` the most recently active chat shown).
  It sends the new `watch` control message; an older app ignores it.
- **The app shows the chats turned on, one at a time.** Claude Code hook sessions wait for
  `/glassbox on` (or `glassbox chat on`); until then their events reach no model and the app
  only notes the chat as seen. `/glassbox on` makes that chat the main window's chat and brings
  the window forward (a HUD stays a HUD and switches to it); `/glassbox off` takes it away.
  Turned-on chats are kept in `watched-chats.json` and come back after a restart. Each chat has
  its own model (at most 2,000 events, 16 MiB of event log and 4 MiB of files; at most 8 live
  at once and 48 MiB of event log together, rebuilt when shown) that starts with the chat's
  history read from its transcript on a background thread. The window title, taskbar icon and
  alerts follow every chat shown (not one turned off). The header's session picker lists the
  chats by title.
- **A chat strip under the header**: a chip per chat shown (state, title, folder), the main
  window's raised, a pulse and an amber outline when a chat starts to need you, a "+N" count of
  the chips out of view, and Pop out / Turn off / Copy session id on hover or right-click. It
  holds its order while the pointer is on it. **+** lists the chats seen but not shown (Show
  this chat) and how to add one. Tall, narrow windows get a compact strip.
- **Switching chats**: click a chip; Ctrl+Tab / Ctrl+Shift+Tab, Alt+Right / Alt+Left and
  Ctrl+1..9 (9 = the last); or a deliberate sideways trackpad swipe over the main view (more
  than 120 points, mostly sideways, once per swipe, not over panels that scroll sideways). The
  new chat slides in unless Reduce Motion is on. Selection keys go to the view under the
  pointer, else the one clicked last, else the main view.
- **Overview**: every chat as a live tile (state, what it is doing, its last calls and its
  latest research step); a click shows the chat, each tile can pop out; fewer columns in narrow
  windows, scrolling past three rows.
- **Pop-outs**: a chat in a window of its own (560 x 720 first, then the size it last had this
  run), with its state, title, a pin to keep it on top and Pop back in. Small pop-outs show the
  HUD's compact card or ticker. At most 6; turning a chat off closes its window. They share the
  app's frame clock, so an idle app still draws nothing. Pop-outs are not reopened after a
  restart in this version.
- **Settings > Chats**: *Only chats turned on with /glassbox on* (the default) or *Every Claude
  Code chat* (the 0.1 behavior: the main window shows every chat at once until you pick one).
- **An empty state** when no chat is turned on: how to turn one on, and the chats GlassBox has
  seen, each with a Show button. Onboarding has a row for the `/glassbox` command.
- **`glassbox demo --scenario chats`** (also part of `all`): three Claude Code chats, each turned
  on with `/glassbox on`, working at once; one waits on a permission prompt, one searches the web.
- Core pieces for showing several chats (`glassbox-core`): `chat_cmd` (recognises the command
  typed, in Claude Code's transcript markup, or as the skill's marker line), `watch` (the
  persisted list of watched chats, at most 50, dropped after 14 days idle; the small "seen
  chats" map; which sources need opting in), `launch` (shared by the CLI and the hook), and
  `transcript::backfill` (the last events of a chat's transcript, its title, and dedup of live
  events that arrived meanwhile). Sessions now carry their `transcript_path` and a title.
- **Research details**: web searches, page fetches, browser page visits and reads, and docs or
  search MCP tools keep a small, bounded record of what was asked and what came back (query and
  result links, URL, status and answer), and each subagent is linked to the `Agent` call that ran
  it. `glassbox demo --scenario research` plays a subagent researching the web.

### Changed

- **`glassbox replay` merges subagent transcripts**: `<session>/subagents/agent-<id>.jsonl` files
  (at most 32) are read along with the session's and merged by time, with each subagent's type
  from its `agent-<id>.meta.json`. The transcript converter moved from the CLI to
  `glassbox-core` (`glassbox_core::transcript`) so the app can use it.
- `glassbox demo --scenario all` ends with the `chats` scenario.
- A `WebFetch` that returns an HTTP error now counts as a failed call.

### Fixed

- The first `/glassbox on` that starts the app is no longer lost: the hook waits up to 3 s for
  the new app, and the app listens before its window opens. A second app hands over to the
  running one instead of opening a window that hears nothing.
- `/glassbox off` with the app closed takes the chat off the saved list. `/clear` keeps a
  watched chat watched (the new session takes its place). `glassbox chat on` without
  `--session` with the app closed starts it and says which chat it cannot tell.
- With the GlassBox plugin on, the checklist and the empty state no longer ask for
  `glassbox install`, and say `/glassbox:glassbox on`.
- Turning a chat on again does not read its history again; the per-chat memory budget no longer
  rebuilds shards round and round, and counts transcript and terminal text.
- Pop-outs play their replays, close when the chats setting hides their chat, and keep their
  chat's model. Ctrl+Tab no longer jumps as the strip reorders.
- Research: web search errors show as failures, a failed browser batch fails only at its failed
  action, parallel subagents of different types keep their own `Agent` call, docs tools keep
  their own URL, the every-chat view follows only chats shown that really research, history
  that arrives does not land as new cards, a paused replay asks for no frames, and the overview
  no longer rebuilds its trails every frame.

## [0.1.0] - 2026-12-15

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
- **CLI** (`glassbox`): `install`, `uninstall`, `wrap`, `unwrap`, `list`, `doctor`, `demo`,
  `replay` and `launch`. Every config edit is backed up, written atomically, keeps key order and supports
  `--dry-run`.
- **`glassbox replay <PATH>`**: plays a recorded Claude Code transcript
  (`~/.claude/projects/<project>/<session>.jsonl`) into the app as the hook events it would have
  sent live (prompts, tool calls and results, failures, text, turn ends, subagents), with the
  real pauses capped by `--max-gap` and scaled by `--speed` (0.1 to 50, clamped with a note);
  `--dry-run` counts the events. It converts while it reads and sends, so memory does not grow
  with the transcript: it holds one line (up to 32 MiB; longer lines, and lines of more than
  256k JSON values, are salvaged rather than parsed), that line's steps, and the inputs of calls
  still waiting for their result as JSON text within 64 MiB (measured peaks: 40 to 95 MB on
  hostile synthetic transcripts). It sends at most about 1,000 events a second, and warns when it
  had to hold back or sent more than the app's queue holds (8,192) within 30 seconds. Unknown, malformed and oversized lines never stop it. An ignored UI test
  (`real_transcripts_replay`) replays transcripts named in `GLASSBOX_REPLAY_TRANSCRIPTS`.
  The desktop app's first prompt (behind a `<system-reminder>` block), image-only prompts and
  pasted content replay as prompts; local slash commands, synthetic "No response requested."
  lines and `<tool_use_error>` markup do not show; results carry their recorded durations; a
  transcript that ends mid-call leaves that turn open (and the dry run says so), though a
  subagent's open call holds only its subagent; a subagent's own transcript ends its subagent and
  turn; and replayed file changes come from the recording, never from the file as it is today.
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

### Fixed

- A turn that ends while a call is still open ends that call too ("no result"), so a finished
  session stops spinning and asking for frames; calls that start right after a turn ended,
  without a new prompt, reopen that turn so the feed keeps following them.
- Feed rows stamped in the same millisecond go to the card of the prompt they followed, and
  equal-length replies of one millisecond no longer share a layout (no doubled reply cards);
  `glassbox replay` stamps events at least a millisecond apart.
- The live edge never targets past the end of the feed (it asked for a frame every frame).
- The inspector of a call its turn ended reads "No result" instead of a running timer that asked
  for a frame every frame; every "is this call running" check now goes through one rule.
- A failed or denied `Write` / `Edit` takes back the change it showed when it started when no
  re-read of the file follows (replays, or with file reading off), instead of staying shown as
  applied. Only a change that is still the file's latest is taken back: when parallel edits of
  one file run at once and an earlier one fails after a later one changed the file, the failed
  change stays shown.
- Tool rows keep the file name of paths with spaces (`…/dir/file.ext`), the host and last segment
  of URLs, and the tool name of MCP tools (UUID connector names shortened to 8 characters);
  `cd <dir> &&` prefixes give way to the command; Skill, ToolSearch, TaskStop, SendUserFile,
  AskUserQuestion, Artifact, SendMessage and Workflow rows say what they did.
- Failure reasons show a traceback's exception and a missing command rather than a bare number;
  revert loops read "an edit undid an earlier one" or "reverted N×", and counts read "once" /
  "2 times"; the terminal header says "latest 200 of N" once older commands were let go.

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
