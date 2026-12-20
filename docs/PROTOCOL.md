# Wire protocol

Producers (`glassbox-hook`, `glassbox-mcp`, `glassbox-proxy`, `glassbox demo`, the app's own OTLP
receiver) talk to the app with **newline-delimited JSON**: one `Envelope` object per line,
terminated by `\n`. The source of truth is `glassbox_core::protocol`.

## Transport

| Platform | Endpoint |
|---|---|
| Windows | Named pipe `\\.\pipe\glassbox-<SID>` (the current user's security identifier). Its security descriptor is owned by that user and grants access only to that user and SYSTEM; clients refuse a pipe owned by anyone else. |
| macOS / Linux | Unix domain socket `glassbox.sock` in a private, owner-checked directory (mode 0700) named after the effective uid only: `/run/user/<uid>/glassbox/` when `/run/user/<uid>` exists and is owned by the user (a systemd login session), otherwise `/tmp/glassbox-<uid>/`. No environment variable goes into the path (MCP clients such as Claude Desktop start servers without `TMPDIR` or `XDG_RUNTIME_DIR`), so every process of the user finds the same socket. Producers that find nothing there also try `/tmp/glassbox-<uid>/glassbox.sock` and the paths GlassBox 0.3.1 and earlier used (`$XDG_RUNTIME_DIR/glassbox-<user>.sock`, `$TMPDIR/glassbox-<uid>/glassbox.sock`), so they still reach an app started before an upgrade. Both ends check that the peer has the same uid. Abstract-namespace sockets are not used. |

`GLASSBOX_SOCKET` overrides the endpoint (a pipe name on Windows, a socket path elsewhere), e.g.
to run two instances side by side or in tests.

## Framing

- UTF-8 JSON, one object per line. JSON encoders escape newlines inside strings, so the framing is
  unambiguous. A trailing `\r` is tolerated.
- Maximum frame: **32 MiB** (`MAX_FRAME_BYTES`). Larger lines are skipped up to their newline.
- Empty lines are ignored. Frames that are not valid envelopes are counted as rejected.
- A connection may carry any number of envelopes. Producers may connect once per envelope (the
  hook) or keep a connection open (MCP server, proxy, demo); order is preserved per connection.

## Envelope

```json
{
  "v": 1,
  "src": "hook",
  "ts_ms": 1765370000000,
  "server": "blender",
  "dir": "client_to_server",
  "pid": 4242,
  "payload": { }
}
```

| Field | Type | Meaning |
|---|---|---|
| `v` | integer | Wire version, currently `1` (`WIRE_VERSION`). Other versions are rejected. |
| `src` | string | `hook`, `mcp`, `proxy`, `otel`, `demo` or `control`. |
| `ts_ms` | integer | Producer timestamp, ms since the Unix epoch. |
| `server` | string, optional | `proxy`: the wrapped server's name. `mcp`: the MCP client's name (`clientInfo.name`). `demo`: `"GlassBox demo"` for tool payloads. |
| `dir` | string, optional | `proxy` only: `client_to_server` or `server_to_client`. |
| `pid` | integer, optional | Producer process id (tells concurrent producers apart). Defaults to `0` when absent. |
| `payload` | any JSON | The raw payload. Bytes that were not valid JSON are sent as a JSON string rather than dropped. |

## Sources and payloads

| `src` | Producer | `payload` |
|---|---|---|
| `hook` | `glassbox-hook` | The Claude Code hook input exactly as Claude Code wrote it to stdin (has `hook_event_name`, `session_id`, `cwd`, ...). Oversized input: see contract 8. |
| `mcp` | `glassbox-mcp` | `{"tool": "<name>", "arguments": {...}}` (`McpToolPayload`), already validated against the tool schema. |
| `proxy` | `glassbox-proxy` | One raw JSON-RPC message exchanged with the wrapped server, or a synthetic lifecycle message (contract 1). |
| `otel` | the app's OTLP receiver | One OTLP/HTTP JSON `ExportLogsServiceRequest` body. |
| `demo` | `glassbox demo` | A Claude Code hook payload or a `McpToolPayload` (contract 5). |
| `control` | CLI / second app instance | `{"cmd": "focus"}`, `{"cmd": "reset"}`, `{"cmd": "ping"}` or `{"cmd": "watch", "session": "<id>", "on": true}` (`glassbox chat on\|off`; without `session`, `on` means the most recently active Claude Code chat, shown or not, and `off` the most recently active chat shown: `glassbox_core::watch::watch_target`). A receiver ignores a `cmd` it does not know, so an older app ignores `watch`. |

## Cross-crate contracts

These are the agreements between producers and the normaliser (`glassbox_core::normalize`).

### 1. Proxy lifecycle

Besides mirroring traffic, `glassbox-proxy` sends two synthetic envelopes with
`dir = server_to_client`:

```json
{"glassbox_proxy_event": "start", "command": "<display string of the wrapped command>"}
{"glassbox_proxy_event": "exit", "code": 0}
```

`code` is an integer or `null` (killed by a signal). When the wrapped command could not be
started, the exit payload also has `"error": "<message>"` (and the proxy exits with 127).
Mirroring, including these two events, is off with `--no-mirror` or `GLASSBOX_PROXY_MIRROR=0`.
The normaliser maps them to `SessionStart` / `SessionEnd` for session `proxy:<server>`. The exit
event is always the proxy's last envelope; lines still queued for the app when the proxy exits
get a bounded time to be written and are then dropped, so the exit event is never held up.

A response that is not mirrored whole (a line over 8 MiB, or one dropped because the app fell
behind) is replaced, when its id can be read from the start of the line, by a marker in the
response's direction:

```json
{"glassbox_proxy_event": "dropped", "id": 7, "error": false, "bytes": 10485760, "reason": "too large"}
```

`reason` is `"too large"` or `"mirror busy"`. The normaliser ends the call with that id. A
response that arrives before its request is kept for 10 s (by envelope timestamps), so the
request still ends at once when it arrives.

When a proxy's connection to the app closes without an exit event (the proxy was killed
outright), the app's IPC server delivers one in its place, from the same `server` and `pid`:
`{"glassbox_proxy_event": "exit", "code": null, "lost": true}`.

Only the proxy itself makes these events: a mirrored line (from the wrapped server or its
client) that has a top-level `glassbox_proxy_event` key is forwarded with that key renamed to
`glassbox_proxy_event_forwarded`, so a server cannot end its own session, fail calls in flight or
turn off the lost-proxy exit by printing one.

### 2. `preview_write` augmentation

`glassbox-mcp` writes preview files itself (into
`glassbox_core::paths::preview_sandbox_for(project)`) and forwards the call with two extra
argument fields:

```json
{"tool": "preview_write", "arguments": {
  "files": [{"path": "index.html", "content": "..."}],
  "project": "default", "entry": "index.html",
  "_root": "<absolute path of the sandbox project dir>",
  "_open": true
}}
```

`_open` is resolved by the server: the explicit `open` if given, else `true` on the first write
of that project in this server process. The normaliser emits one `FileWrite` per file (`path` =
the relative path, `preview_root` = `_root`) and one `PreviewUpdate{root: _root, entry (default
"index.html"), open: _open}`.

### 3. MCP sessions

`src = mcp` envelopes belong to session `mcp:<envelope pid>`. Its label is `Envelope.server` (the
MCP client's `clientInfo.name`, e.g. `claude-ai`) or `MCP client` when unknown. There is no
end-of-session envelope: the session simply stops receiving calls when the server exits. Tool
calls are reported as `mcp__glassbox__<tool>`.

After the app was unreachable, envelopes were dropped, or the server's connection to the app was
re-opened (the app restarted, even with no envelope lost), `glassbox-mcp` resends its whole scene
as one or more ordinary `scene_apply` envelopes, so the app needs no special snapshot message.
The app keeps one scene for all chats, so the snapshot only touches this server's objects:
`remove` for ids it removed in batches the app may have missed (with `"missing_ok": true`: the
app may never have had them, so an unknown id there is skipped without an error; an older app
ignores the field and reports it), then `add` (which replaces an
existing id) for every object it has, its lights, and its camera and selection if it set them.
It starts with `clear` only when one of those missed batches itself contained `clear`.

### 4. No double application of GlassBox tool calls

When Claude Code calls GlassBox's own MCP tools (tool names matching
`^mcp__(plugin_[^_]+_)?glassbox__`), the call reaches the app twice: through the hook
(`PreToolUse` / `PostToolUse`) and through `glassbox-mcp`. The normaliser emits only
`ToolStart` / `ToolEnd` for the hook copy and **never** scene, file-write or preview events from
it; those come only from `src = mcp`, so nothing is applied twice.

### 5. Demo payloads

`src = demo` payloads are either a raw Claude Code hook payload (has `hook_event_name`) or a
`McpToolPayload` (has `tool`). They are normalised like `hook` / `mcp` respectively, with
`Origin::Demo`.

### 6. Environment variables

| Variable | Used by | Meaning |
|---|---|---|
| `GLASSBOX_SOCKET` | all | IPC endpoint override |
| `GLASSBOX_DATA_DIR` | all | Data directory override (preview sandbox, settings) |
| `GLASSBOX_AUTOLAUNCH` | `glassbox-mcp` | `"1"` (or `true`/`yes`/`on`) starts the app on the first tool call when it is not running; off by default |
| `GLASSBOX_APP` | `glassbox-mcp` | With `GLASSBOX_AUTOLAUNCH=1`: the `glassbox-app` executable (or its directory) to start when it is not a sibling, e.g. in a `.mcpb` install |
| `GLASSBOX_HOOK_TIMEOUT_MS` | `glassbox-hook` | Hook deadline in ms (default 150, clamped to 10..2000) |
| `GLASSBOX_HOOK_DEBUG` | `glassbox-hook` | `"1"` prints one diagnostic line to stderr |
| `GLASSBOX_HOOK_NO_LAUNCH` | `glassbox-hook` | `"1"`: `/glassbox on` does not start the app when it is not running |
| `GLASSBOX_PROXY_MIRROR` | `glassbox-proxy` | `"0"` disables mirroring (pure pass-through) |
| `GLASSBOX_CLAUDE_DESKTOP_CONFIG` | `glassbox` CLI | Use this single Claude Desktop config file |
| `CLAUDE_CONFIG_DIR` | `glassbox` CLI | Claude Code config directory (default `~/.claude`) |

### 7. Installed layout

All binaries (`glassbox`, `glassbox-app`, `glassbox-mcp`, `glassbox-proxy`, `glassbox-hook`) are
siblings in one directory; each finds the others with `glassbox_core::paths::sibling_binary`.
The one exception is a Claude Desktop extension (`.mcpb`), which installs `glassbox-mcp` alone:
to start the app (only with `GLASSBOX_AUTOLAUNCH=1`) it then falls back to `GLASSBOX_APP`, the absolute entries of `PATH` and the
installers' default locations, in that order.

### 8. Oversized hook input

When the hook's stdin is larger than the 32 MiB frame cap (or would encode to a larger frame),
`glassbox-hook` drains and discards it and sends this instead of the raw payload:

```json
{"glassbox_truncated": true, "original_bytes": 40000000, "head": "<first 256 KiB, lossy UTF-8>",
 "hook_event_name": "PostToolUse", "session_id": "...", "tool_name": "Write"}
```

The top-level string fields that could be recovered from the raw bytes (such as
`hook_event_name`, `session_id`, `tool_name`) are copied in, so the event still lands in the right
session. Input that is not valid JSON at all is forwarded as a JSON string.

### 9. Chat origin

At `SessionStart` (and on `/glassbox on`), `glassbox-hook` adds where the chat runs, for "Jump to
chat" (`glassbox_core::jump`):

```json
{"glassbox_origin": {"procs": [[4242, 133500000000000000, "pwsh.exe"]], "window": [65810, 4242, 133500000000000000],
                     "env": {"TERM_PROGRAM": "vscode"}}}
```

`procs` is the hook's parent chain (at most 8; pid, start time, executable name), `window` the
console window's root owner (Windows only), and `env` the terminal markers present (`WT_SESSION`,
`TERM_PROGRAM`, `TMUX_PANE`, `KITTY_WINDOW_ID`, `WEZTERM_PANE`, `ITERM_SESSION_ID`,
`CLAUDE_CODE_ENTRYPOINT`; values capped). The app keeps it per chat in memory only, trusts it only
from the hook, and checks a process's start time again before raising one of its windows.

## Examples

A hook envelope:

```json
{"v":1,"src":"hook","ts_ms":1765370000000,"pid":9120,"payload":{"session_id":"abc123","transcript_path":"/home/me/.claude/projects/x/abc123.jsonl","cwd":"/home/me/x","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"npm test"},"tool_use_id":"toolu_01"}}
```

A proxied request:

```json
{"v":1,"src":"proxy","ts_ms":1765370000123,"server":"blender","dir":"client_to_server","pid":5120,"payload":{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"execute_blender_code","arguments":{"code":"import bpy\n..."}}}}
```

A GlassBox tool call:

```json
{"v":1,"src":"mcp","ts_ms":1765370000456,"server":"claude-ai","pid":7788,"payload":{"tool":"status_note","arguments":{"text":"Laying out the street grid","level":"info"}}}
```

`glassbox demo --print` writes a complete, valid stream of envelopes to stdout, which is a handy
reference and test fixture.
