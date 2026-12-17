# Architecture

GlassBox is one GUI process (`glassbox-app`) fed by small, short-lived or stdio-bound producer
processes. Producers forward **raw** payloads; all interpretation happens in the app, so a change
in Claude Code's hook format needs an app update, not a reinstall of the hook.

```
 Claude Code                       Claude Desktop                      other MCP server
 (hooks, async)                    (MCP client)                        (stdio)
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
                      |             Unix socket in $XDG_RUNTIME_DIR or $TMPDIR/glassbox-<uid>/
                      |  newline-delimited JSON, one Envelope per line
                      v
 +------------------------------------------------------------------------------------+
 | glassbox-app                                                                       |
 |                                                                                    |
 |  ipc accept thread --> reader thread per connection (<= 64)                        |
 |         | decode + validate (<= 32 MiB/frame)                                      |
 |         v try_send (bounded; full = drop + count)                                  |
 |  ingest thread: Normalizer (stateful: sessions, subagents, JSON-RPC ids)           |
 |         | Vec<Event>                                                               |
 |         v bounded channel, request_repaint()                                       |
 |  UI thread (eframe): Model::push (ring buffer) -> derived state -> panels           |
 |         |                         |                                                |
 |         v                         v                                                |
 |  layout engine           glassbox-viewport (wgpu callback: instanced meshes)       |
 |                                                                                    |
 |  preview server thread (tiny_http, 127.0.0.1 only) serves <data>/preview/<project> |
 |  optional OTLP/HTTP JSON receiver thread (127.0.0.1 only) -> Envelope{src:otel}     |
 +------------------------------------------------------------------------------------+
```

## Processes and threads

| Component | Lifetime | Threads |
|---|---|---|
| `glassbox-hook` | One process per Claude Code hook event | main + one sender thread bounded by a deadline (`GLASSBOX_HOOK_TIMEOUT_MS`, default 150 ms). Always exits 0. On a `/glassbox on` prompt with no app running, it first starts the sibling `glassbox-app` detached and waits up to 3 s for it (`GLASSBOX_HOOK_NO_LAUNCH=1` turns that off). |
| `glassbox-mcp` | Lives as long as the MCP client keeps it | stdio JSON-RPC loop + a `BackgroundSender` worker that owns the IPC connection |
| `glassbox-proxy` | Lives as long as the wrapped server | stdin pump, stdout pump, stderr pass-through, child waiter, `BackgroundSender` worker |
| `glassbox-app` | Until the user quits | UI thread, IPC accept thread + one reader per connection, ingest thread, preview server, optional OTLP receiver, hotkey listener |
| `glassbox` CLI | One command | main (+ bounded output readers when it runs `claude`) |

## Data flow

1. **Produce.** A producer wraps what it received in an `Envelope` (`v`, `src`, `ts_ms`, `pid`,
   optional `server` / `dir`, raw `payload`) and writes it as one JSON line. See
   [PROTOCOL.md](PROTOCOL.md).
2. **Receive.** The app's reader threads frame lines with a hard size cap, decode them and
   `try_send` them to the ingest channel.
3. **Normalise.** `glassbox_core::normalize::Normalizer` turns each envelope into zero or more
   `Event`s: session start/end, prompts, tool start/end, file writes (with full content), terminal
   output, subagent start/stop, assistant text, scene batches, preview updates, status notes,
   usage. It keeps the state needed to pair `PreToolUse`/`PostToolUse` and JSON-RPC requests with
   responses.
4. **Fold.** The UI thread pushes events into `glassbox_core::model::Model`: a ring buffer of
   events plus bounded derived state (sessions, tool calls, files, terminal, transcript, scene).
   `Model::replay_until(seq)` rebuilds derived state for the timeline scrubber.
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
| Hook | Sends on a helper thread and exits after its deadline whether or not the send finished. Configured `async: true`, so Claude Code does not wait for it at all. |
| MCP server / proxy | `BackgroundSender::send` only enqueues into a bounded queue; when full, the envelope is dropped and counted. The worker reconnects at most every 750 ms. The proxy's stdio pass-through never waits on GlassBox. |
| App IPC | At most 64 concurrent connections; frames over 32 MiB are skipped; decoded envelopes go to the ingest channel with `try_send` (dropped and counted when full). |
| Model | Ring buffer of 5,000 events; at most 2,000 tool calls, 200 terminal entries, 400 transcript entries, 500 files (2 MiB of content each). Oldest entries are evicted. |
| Scene | At most 100,000 objects, 20,000 instances per `array`, 8 lights, 256 extrusion points, 2,000 ops per call; coordinates clamped to +/-100,000. |
| CLI demo | One connection, writes in script order; fails fast if the app goes away. |
| MCP scene | `glassbox-mcp` keeps a shadow `SceneState`; when the app was unreachable or envelopes were dropped, it resends the whole scene (chunked `scene_apply` batches starting with `clear`) on the next tool call. |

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
| `glassbox-core` | Everything shared: protocol, IPC, events, normaliser, scene schema and state, MCP tool schemas, model, layout, highlighter, paths. No GUI dependencies. |
| `glassbox-viewport` | The wgpu renderer for `SceneState`, used through an egui paint callback. Runs on whichever backend the app picked: OpenGL by default on Windows (lowest memory), Direct3D 12 / Metal / Vulkan otherwise; see the README's "Settings and graphics backend". |
| `glassbox-app` | The eframe application. |
| `glassbox-hook`, `glassbox-mcp`, `glassbox-proxy` | Producers. Small dependency trees, fast start-up. |
| `glassbox-cli` | Installer, wrapper, doctor, demo, launcher. Pure JSON-editing functions plus thin command handlers. |

## Installed layout

All five binaries are siblings in one directory (`%LOCALAPPDATA%\Programs\GlassBox\bin`,
`GlassBox.app/Contents/MacOS`, or `~/.local/bin`). Each binary finds the others with
`glassbox_core::paths::sibling_binary`, which is how `glassbox-mcp` starts the app on demand and
how the CLI knows which paths to write into Claude's configs. A Claude Desktop extension
(`.mcpb`) installs `glassbox-mcp` on its own; it then looks for the app through `GLASSBOX_APP`,
the absolute `PATH` entries and the installers' default locations instead.
