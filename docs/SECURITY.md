# Security

GlassBox sees a lot: your prompts, the code Claude writes, commands and their output. This
document describes who can talk to it, what it exposes, and what the installer changes on your
machine.

## Threat model

**In scope**

- Other local users on the same machine reading or injecting GlassBox events.
- Web pages (in any browser on the machine) reaching GlassBox's localhost servers.
- Content Claude writes through `preview_write` trying to escape the preview sandbox.
- Malformed or hostile payloads from producers (a wrapped MCP server can send anything).
- The installer damaging the user's Claude configuration.

**Out of scope**

- Malware already running as your user. It can read your Claude configs, transcripts and files
  directly; GlassBox does not add a meaningful new capability for it.
- The security of the MCP servers you choose to wrap: the proxy passes their bytes through
  unchanged and does not sandbox them.
- Claude's own behaviour (prompt injection etc.). GlassBox only displays what happens.

## Local IPC

- **Windows:** a named pipe `\\.\pipe\glassbox-<SID>`, named after your account's security
  identifier. The app creates it with an explicit security descriptor that is owned by you and
  grants access only to you and SYSTEM, so other users can neither connect nor inject events.
  Before sending anything, producers check that the pipe's owner is their own account and refuse
  it otherwise. If another user creates a pipe with that name while the app is not running, the
  producers will not talk to it and the app reports the endpoint as taken.
- **macOS / Linux:** a Unix domain socket in `$XDG_RUNTIME_DIR` (a 0700 per-user directory) or,
  when that is unset, in a private `glassbox-<uid>` directory under the temp directory. That
  directory is created with mode 0700, its owner is checked, and a symlink in its place is
  refused. The socket is never placed directly in a shared directory such as `/tmp`. Both ends
  check the peer's user id (`SO_PEERCRED` / `getpeereid`) and drop connections from other users
  unread. Abstract-namespace sockets are deliberately not used, since any local user could
  connect to them. A lock file next to the socket stops a second app from replacing a live
  socket.
- `GLASSBOX_SOCKET` overrides the endpoint; the same owner and peer checks still apply.
- Frames are capped at 32 MiB, connections at 64, and every queue is bounded, so a misbehaving
  producer cannot exhaust the app's memory. Invalid frames are counted and dropped; the decoder
  never panics on malformed input.
- Producers never block on the app: a hung or malicious app cannot stall Claude.

## Preview server

`preview_write` lets Claude create web pages that GlassBox shows in your browser.

- **Writes are sandboxed.** `glassbox-mcp` writes only under
  `<data dir>/preview/<project>`, where `<project>` is reduced to `[A-Za-z0-9_-]` (at most 64
  characters). Every file path is validated: relative, 1..16 components of `[A-Za-z0-9._-]`, no
  empty, `.` or `..` components, no drive letters or absolute paths. At most 64 files of 4 MiB
  each per call.
- **Served on loopback only.** The app's preview server binds `127.0.0.1` on a random port, never
  `0.0.0.0`, so other machines on your network cannot reach it.
- **Unguessable URLs.** Every URL contains a 128-bit random token generated per app run; a wrong
  or missing token is a plain 404. Requests whose `Host` header is not `127.0.0.1:<port>` or
  `localhost:<port>` are refused (DNS-rebinding defence). Responses carry `Cache-Control:
  no-store`, `X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`, so the token
  does not leak through `Referer`.
- **Serves registered roots only.** `preview_write` roots announced over IPC are accepted only if
  they are inside the preview sandbox. Requests are resolved inside their root; `..`, backslashes,
  drive prefixes and paths that resolve outside it (including through symlinks) are refused, and
  so is any path with a hidden component (`.env`, `.git/`, `.ssh/`...). No directory listings; files over 32 MiB are refused. Only GET/HEAD are served.
- **Exception, on your request only:** when no `preview_write` project exists yet, the preview
  button / Ctrl+Alt+P serves the active Claude Code session's working directory (if it has an
  `index.html`) as a root, under the same token, loopback and Host rules. Everything inside that
  directory except hidden files and folders, not only the web page, is then reachable at the
  tokenised URL for the rest of the app's run.
- **No server-side execution.** Files are served as static content; scripts run only in the
  browser's normal web sandbox, on a `127.0.0.1` origin that holds no other data. The only change
  the server makes is to HTML responses: it inserts a small live-reload script that listens on
  `/t/<token>/__events` (Server-Sent Events, same token rules) and reloads the page when Claude
  writes new files.
- Preview content is untrusted (Claude may have been prompt-injected). Treat it like any web page
  you did not write. It cannot reach GlassBox's IPC endpoint, which is not HTTP.

## App auto-launch

`glassbox-mcp` starts `glassbox-app` at most once per server process, and only when the app is
not reachable (`GLASSBOX_AUTOLAUNCH=0` turns this off). It starts the sibling binary when there is
one; otherwise (a `.mcpb` install) it tries `GLASSBOX_APP`, then the **absolute** entries of
`PATH`, then the installers' default locations. Relative `PATH` entries are skipped, because they
would resolve against Claude's working directory, which may be a repository you just opened.

## Optional OTLP receiver

Off unless enabled in the app. When on, it binds `127.0.0.1:4318`, accepts only OTLP/HTTP JSON
`POST`s (`/v1/logs`; `/v1/metrics` and `/v1/traces` are acknowledged and discarded) with a 4 MiB
body cap and a loopback `Host` header, and only extracts usage counters from the logs.

## What the installer changes

`glassbox install` / `uninstall` / `wrap` / `unwrap` edit at most these files:

| File | Change |
|---|---|
| `claude_desktop_config.json` (every location that exists, including the MSIX one) | adds / removes `mcpServers.glassbox`; `wrap` rewrites chosen server entries to run through `glassbox-proxy` (keeping `env` and other fields), `unwrap` restores them |
| `~/.claude/settings.json` (or `$CLAUDE_CONFIG_DIR/settings.json`) | adds / removes GlassBox hook handlers (identified by a command containing `glassbox-hook`) |
| `~/.claude.json` | **never edited directly**; GlassBox runs `claude mcp add/remove --scope user glassbox` |

Safeguards:

- **Backups.** Before writing, the original is copied to `<file>.glassbox-backup-<unix-ms>`
  next to it (the 10 newest backups per file are kept).
- **Atomic writes.** A temp file in the same directory is written, flushed and renamed over the
  original; a crash cannot leave a half-written config.
- **Never repairs.** A file that is not valid JSON (or whose top level is not an object, or where
  `mcpServers` / `hooks` has an unexpected type) is reported and left untouched.
- **Minimal, idempotent edits.** Key order and unknown keys are preserved; running the same
  command twice changes nothing the second time (no write, no backup).
- **Dry run.** `--dry-run` prints the exact unified diff without writing.
- **Exact removal.** `uninstall` removes only GlassBox's entries; other tools' hooks and servers
  stay as they were.
- **No elevation.** Installers are per-user and never need administrator rights. The Windows
  installer adds to the *user* PATH only when `-AddToPath` is given; the uninstaller removes only
  its own directory from it.

### Wrapped servers

A wrapped server runs as `glassbox-proxy --name <name> -- <original command...>` with the same
`env`. The proxy is a byte-exact pass-through; if GlassBox is not running, mirroring is skipped
and the server works as before. Credentials passed in a server's `env` are not mirrored (env is
not part of the JSON-RPC stream), but anything the server sends or receives over stdio (tool
arguments and results) is shown in GlassBox, and therefore visible on your screen. Use
`glassbox unwrap <name>` for servers whose traffic you do not want displayed, or
`GLASSBOX_PROXY_MIRROR=0` to pause mirroring.

## Hook behaviour

The Claude Code hook is registered with `async: true` and a 5 s timeout, runs in exec form (no
shell, no quoting of the path), reads its input with a size cap, gives up after
`GLASSBOX_HOOK_TIMEOUT_MS` (default 150 ms), and always exits 0 without printing anything, so it
can never block, alter or deny a Claude Code action.

## Reporting a vulnerability

Please open a private security advisory on the GitHub repository rather than a public issue.
