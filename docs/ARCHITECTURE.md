# Architecture

GlassBox is one GUI process (`glassbox-app`) fed by small, short-lived or stdio-bound producer
processes. Producers forward **raw** payloads; all interpretation happens in the app, so a change
in Claude Code's hook format needs an app update, not a reinstall of the hook.

Since 0.3 the same hook binary also serves Codex (CLI and desktop app), DeepSeek Harness (`dsh`)
and Codewhale, each run as `glassbox-hook --client <name>` and stamped with its provider. For
Codex chats turned on, the app also reads Codex's own session log (its "rollout") for what the
hooks do not carry (web searches, messages, token use).

```
 Claude Code, Codex,               Claude Desktop                      other MCP server
 dsh, Codewhale (hooks)            (MCP client)                        (stdio)
      |                              |            \                        ^
      | stdin JSON                   | stdio       \ stdio                 | stdio (byte-exact)
      v                              v              v                      |
 +--------------+            +---------------+   +------------------+      |
 | glassbox-hook|            | glassbox-mcp  |   | glassbox-proxy   |------+
 | (one process |            | scene_apply   |   | --name X -- cmd  |
 |  per event,  |            | code_show     |   | mirrors each     |
 |  <=150 ms)   |            | preview_write |   | JSON-RPC line    |
 +------+-------+            | status_note   |   +--------+---------+
        |                    +-------+-------+            |
        | Envelope{src:hook}         | Envelope{src:mcp}  | Envelope{src:proxy}
        |                            |                    |
        +-------------+--------------+--------------------+     glassbox demo -> Envelope{src:demo}
                      |  local IPC: named pipe \\.\pipe\glassbox-<SID> (Windows)
                      |             Unix socket in /run/user/<uid>/glassbox/ or /tmp/glassbox-<uid>/
                      |  newline-delimited JSON, one Envelope per line
                      v
 +------------------------------------------------------------------------------------+
 | glassbox-app                                                                       |
 |                                                                                    |
 |  ipc accept thread --> reader thread per connection (<= 64)                        |
 |         | decode + validate (<= 32 MiB/frame)                                      |
 |         v try_send (bounded; full = drop + count)                                  |
 |  ingest thread: provider filter, chat gate, Normalizer (stateful: sessions,        |
 |    subagents, JSON-RPC ids); tails a turned-on Codex chat's rollout mid-turn       |
 |  backfill threads (<= 2): a chat's history from its transcript / rollout           |
 |  rollout-find threads (<= 16): a Codex chat known by id alone, its rollout         |
 |         | Vec<Event>                                                               |
 |         v bounded channel, request_repaint()                                       |
 |  UI thread (eframe): Model::push (ring buffer) -> derived state -> panels           |
 |         |                         |                                                |
 |         v                         v                                                |
 |  layout engine           glassbox-viewport (wgpu callback: instanced meshes)       |
 |                                                                                    |
 |  preview server thread (tiny_http, 127.0.0.1 only) serves <data>/preview/<project> |
 |  optional OTLP/HTTP JSON receiver thread (127.0.0.1 only) -> Envelope{src:otel}     |
 |  tray icon; notification thread (toasts / D-Bus); opt-in site-icon fetch thread    |
 +------------------------------------------------------------------------------------+
```

## Processes and threads

| Component | Lifetime | Threads |
|---|---|---|
| `glassbox-hook` | One process per hook event of Claude Code, Codex (`--client codex`), DeepSeek Harness (`--client dsh`) or Codewhale (`--client codewhale --event <name>`) | main + one sender thread bounded by a deadline (`GLASSBOX_HOOK_TIMEOUT_MS`, default 150 ms). On a `/glassbox on` prompt with no app running, it first starts the sibling `glassbox-app` detached and waits up to 3 s for it (`GLASSBOX_HOOK_NO_LAUNCH=1` turns that off). Exit code and output: see below. |
| `glassbox-mcp` | Lives as long as the MCP client keeps it | stdio JSON-RPC loop + a `BackgroundSender` worker that owns the IPC connection |
| `glassbox-proxy` | Lives as long as the wrapped server | stdin pump, stdout pump, stderr pass-through, child waiter, `BackgroundSender` worker |
| `glassbox-app` | Until the user quits | UI thread, IPC accept thread + one reader per connection, ingest thread, backfill threads (at most 2, while a chat's history loads), rollout-find threads (at most 16, while a Codex chat known by id alone has its rollout looked for), preview server (four workers, plus six idle threads per open root, at most 8 roots), optional OTLP receiver (six threads), hotkey listener, tray icon; started on demand: the notification thread (Windows toasts; short-lived D-Bus senders on Linux), the opt-in site-icon fetch thread (one batch at a time, Windows only), and a reaper for deep-link openers (macOS, Linux) |
| `glassbox` CLI | One command | main (+ bounded output readers when it runs `claude`) |

### The hook's contract per agent

| Client | Registered as | Chat command (`/glassbox on\|off`, `$glassbox on\|off`) | Exit code |
|---|---|---|---|
| Claude Code | exec form, every event `async: true` with a 5 s timeout, except `UserPromptSubmit` (synchronous, 10 s timeout, so the hook can start the app and report back) | forwarded, not blocked; the hook prints `{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"GlassBox: ..."}}` and the `/glassbox` skill makes Claude answer with that one line. Nothing is printed for any other event. | always 0 |
| Codex | shell form (`cmd /C` / `sh -c`), `async` except `UserPromptSubmit` (synchronous, 10 s timeout, so the hook can start the app) and `SessionEnd` (always synchronous in Codex, 1 s) | the hook prints `{"decision":"block","reason":"GlassBox: ..."}` on stdout; Codex shows the reason and does not send the prompt to the model | always 0 |
| DeepSeek Harness (`dsh`) | Claude Code-style hooks file read by dsh's hook bridge, 10 s timeout; no handler is marked `async`, so dsh waits for every event | a one-line reply on stderr, then exit 2: dsh drops the prompt | 2 on the chat command, else 0 |
| Codewhale | `[[hooks.hooks]]` in `~/.codewhale/config.toml`, 10 s timeout; `message_submit` in the foreground, the rest in the background | a one-line reply on stdout, then exit 2: Codewhale drops the prompt | 2 on the chat command, else 0 |

So what each agent waits for: Claude Code, nothing; Codex, `UserPromptSubmit` and `SessionEnd`;
Codewhale, `message_submit`; dsh, every event. A wait on any other event than prompt submit
ends at the hook's deadline (150 ms by default). A prompt-submit hook can take longer: it
answers the chat command, and on `/glassbox on` it may first start the app (up to 3 s), always
within the agent's own timeout. Codex runs none of GlassBox's hooks until the user trusts
them; GlassBox never writes that trust.

## Data flow

1. **Produce.** A producer wraps what it received in an `Envelope` (`v`, `src`, `ts_ms`, `pid`,
   optional `server` / `dir`, raw `payload`) and writes it as one JSON line. See
   [PROTOCOL.md](PROTOCOL.md).
2. **Receive.** The app's reader threads frame lines with a hard size cap, decode them and
   `try_send` them to the ingest channel.
3. **Normalise.** `glassbox_core::normalize::Normalizer` turns each envelope into zero or more
   `Event`s: session start/end, prompts, tool start/end, file writes (with full content), terminal
   output, subagent start/stop, assistant text, scene batches, preview updates, status notes,
   usage, pictures from Blender (`pictures.rs`; the event only points at the bytes, which the model
   holds). It keeps the state needed to pair `PreToolUse`/`PostToolUse` and JSON-RPC requests with
   responses.
4. **Fold.** The UI thread pushes events into `glassbox_core::model::Model`: a ring buffer of
   events plus bounded derived state (sessions, tool calls, files, terminal, transcript, scene).
   `Model::replay_until(seq)` rebuilds derived state for the timeline scrubber when it moves
   back; `Model::replay_advance` applies only the newer events when it moves forward (playback).
5. **Render.** The layout engine assigns panel rectangles from the window size; panels read the
   model; the viewport renders the `SceneState` with instancing and per-object spawn animations.
   The panels, inspector and timeline of a window form a *view* (`glassbox-app/src/view.rs`):
   `view_ui` draws one from the model it is handed and its own `ViewState` (session, selection,
   scroll, tabs, replay), under an egui id scope of its own, so several views can show at once.
   Only the main window's view shows the 3D scene; elsewhere the layout gives its slot to
   another panel (`LayoutInput::scene_available`).

## Back-pressure policy

GlassBox must never slow Claude down. Every stage prefers dropping to waiting:

| Stage | Policy |
|---|---|
| Hook | Sends on a helper thread and exits after its deadline whether or not the send finished. Configured `async: true` for Claude Code, so Claude Code does not wait for it, except for `UserPromptSubmit` (once per prompt, never per tool call). Codex waits for its synchronous `UserPromptSubmit` and `SessionEnd`, Codewhale for `message_submit`, and dsh for every event (its hooks file marks nothing `async`); apart from prompt submit, each wait ends at the hook's deadline (see "The hook's contract per agent"). |
| MCP server / proxy | `BackgroundSender::send` only enqueues into a bounded queue; when full, the envelope is dropped and counted. The worker reconnects at most every 750 ms. The proxy's stdio pass-through never waits on GlassBox. |
| App IPC | At most 64 concurrent connections; frames over 32 MiB are skipped; decoded envelopes go to the ingest channel with `try_send` (dropped and counted when full). |
| Model | Ring buffer of 5,000 events; at most 2,000 tool calls, 200 terminal entries, 400 transcript entries, 500 files (2 MiB of content each). Oldest entries are evicted. |
| Scene | At most 100,000 objects, 20,000 instances per `array`, 8 lights, 256 extrusion points, 2,000 ops per call; coordinates clamped to +/-100,000. |
| CLI demo | One connection, writes in script order; fails fast if the app goes away. |
| MCP scene | `glassbox-mcp` keeps a shadow `SceneState`; when the app was unreachable, envelopes were dropped or the connection was re-opened (app restart), it resends its whole scene (chunked `scene_apply` batches of `remove` for its own missed removals and `add` for its objects, no `clear`, so other chats' objects stay) on the next tool call. |

The app's status bar shows how many envelopes were received and rejected or dropped.

## Wire protocol summary

- Transport: a per-user local socket (named pipe on Windows, Unix domain socket elsewhere),
  overridable with `GLASSBOX_SOCKET`.
- Framing: UTF-8 JSON, one object per line, `\n` terminated (embedded newlines are escaped by the
  JSON encoder). Maximum frame 32 MiB.
- Version: `"v": 1`. Frames with another version are rejected.
- Sources: `hook`, `mcp`, `proxy`, `otel`, `demo`, `control`.

Full details, payload shapes and the cross-crate contracts are in [PROTOCOL.md](PROTOCOL.md).

## Crates

| Crate | Role |
|---|---|
| `glassbox-core` | Everything shared: protocol, IPC, events, normaliser, scene schema and state, MCP tool schemas, model, layout, highlighter, paths. No GUI dependencies. New in 0.3: `provider` (which agent and backend a chat runs on, tool kinds), `logs` (the session-log adapter contract, Claude Code's transcripts), `codex` (Codex rollouts as hook-shaped payloads), `codex_live` (following a turned-on Codex chat's rollout), `apply_patch` (Codex's patch format as per-file edits), `deepseek` (dsh sessions, Codewhale's environment-variable hooks), `jump` (where a chat runs and how to bring it forward), `friendly` (plain-English research failures), `sites` and `favicon` (site names and the pure parts of site icons), `tiles`, `layout::dock` and `winplace` (tile packing, panel docks, window positions). |
| `glassbox-viewport` | The wgpu renderer for `SceneState`, used through an egui paint callback. Runs on whichever backend the app picked: OpenGL by default on Windows (lowest memory), Direct3D 12 / Metal / Vulkan otherwise; see "Settings and graphics backend" in [USAGE.md](USAGE.md#settings-and-graphics-backend). |
| `glassbox-app` | The eframe application. New in 0.3: `config` (`config.toml`, edited in place) and `ui_state` (`state.json`), `place` (window positions, reopening pop-outs), `dock_ui` (dragging and sizing panels), `notify` (when to alert) over `desktop` (what each OS can do: notifications, chime, Do Not Disturb, deep links, raising windows), `tray`, `favicons` (the opt-in site-icon fetcher and cache), `badge` (provider badges). New in 0.3.1: `panel_popout` (a main-view panel in a window of its own, drawn from the main view's state; the Scene shares the one renderer). |
| `glassbox-looks` | The eight [looks](USAGE.md#looks). `story` turns the model into what a look draws (steps, files, helpers, the question, the closing words); `host` runs one look (fonts, timing, looking back, which frames it still needs); `kit` has the drawing tools (paths, pictures baked from SVG, big letters, code and terminal cards, off-screen wgpu targets); `looks/<id>` are the looks, each behind a Cargo feature. `examples/render.rs` draws any of them to PNG files without a window. The app side is `look_view` in `glassbox-app`. |
| `glassbox-hook`, `glassbox-mcp`, `glassbox-proxy` | Producers. Small dependency trees, fast start-up. |
| `glassbox-cli` | Installer, wrapper, doctor, demo, launcher. Pure JSON-editing functions plus thin command handlers. New in 0.3: `codex` (Codex's `hooks.json` and `$glassbox` skill; doctor reads its trust state) and `deepseek` (`install --dsh` / `--codewhale`). |

## Installed layout

All five binaries are siblings in one directory (`%LOCALAPPDATA%\Programs\GlassBox\bin`,
`GlassBox.app/Contents/MacOS`, or `~/.local/bin`). Each binary finds the others with
`glassbox_core::paths::sibling_binary`, which is how `glassbox-mcp` starts the app on demand and
how the CLI knows which paths to write into Claude's configs. A Claude Desktop extension
(`.mcpb`) installs `glassbox-mcp` on its own; it then looks for the app through `GLASSBOX_APP`,
the absolute `PATH` entries and the installers' default locations instead.
