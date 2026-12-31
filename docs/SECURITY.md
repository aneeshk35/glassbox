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
- **macOS / Linux:** a Unix domain socket in a private directory named after your uid only:
  `/run/user/<uid>/glassbox/` when your login session has `/run/user/<uid>`, otherwise
  `/tmp/glassbox-<uid>/` (see [PROTOCOL.md](PROTOCOL.md)). That directory is created with mode
  0700, its owner is checked, and a symlink in its place is refused. Another local user who
  creates `/tmp/glassbox-<uid>` first can stop the app from starting there (it reports the
  endpoint as taken; set `GLASSBOX_SOCKET`), but cannot read or inject events. The socket is never placed directly in a shared directory such as `/tmp`. Both ends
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
  each per call. On macOS and Linux the sandbox and project folders are created owner-only
  (0700), and tightened to 0700 if an older version left them readable.
- **Served on loopback only.** The app's preview server binds `127.0.0.1` on random ports, never
  `0.0.0.0`, so other machines on your network cannot reach it.
- **One origin per root.** Every served folder (each `preview_write` project, and a session
  folder you open) gets its own listener on its own random port, which makes it a separate
  browser origin, and its own 128-bit random token. A page from one root can neither read another
  root's responses (same-origin policy) nor name its URL (it does not know that token). A wrong
  or missing token is a plain 404. Requests whose `Host` header is not `127.0.0.1:<port>` or
  `localhost:<port>` for that root's own port are refused (DNS-rebinding defence). Responses carry
  `Cache-Control: no-store`, `X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`,
  so the token does not leak through `Referer`. At most 8 roots are kept; the oldest one's port
  is closed when a 9th is added, and adding one also closes those unused for 30 minutes (no
  request, no live-reload page open). Opening a closed root again serves it on a new port with a
  new token.
- **No token on the command line (Linux and BSD).** A process's command line can be read by other
  local users there, so the browser is started with a one-time link (`/l/<code>`, no token)
  that redirects to the real URL on first use and expires after 60 seconds. On Windows and macOS
  the URL is passed to the browser directly.
- **Serves registered roots only.** `preview_write` roots announced over IPC are accepted only if
  they are inside the preview sandbox. Requests are resolved inside their root; `..`, backslashes,
  drive prefixes and paths that resolve outside it (including through symlinks) are refused, and
  so is any path with a hidden component (`.env`, `.git/`, `.ssh/`...) or a name shaped like a
  Windows 8.3 short name (`ENV~1`, `GIT~1`), which can be an alias of a hidden one. The resolved
  (canonical) path is checked again, so a symlink or junction inside the root that points at a
  hidden file or folder is refused too. No directory listings; files over 32 MiB are refused.
  Only GET/HEAD are served.
- **Exception, on your request only:** when no `preview_write` project exists yet, the preview
  button / Ctrl+Alt+Shift+P serves the active Claude Code session's working directory (if it has an
  `index.html`) as a root, on its own port with its own token, under the same loopback and Host
  rules. Everything inside that directory except hidden files and folders, not only the web page,
  is then reachable at that root's tokenised URL until the app exits or the root is evicted.
  Pages from `preview_write` projects run on other origins and cannot read it.
- **No server-side execution.** Files are served as static content; scripts run only in the
  browser's normal web sandbox, on that root's own `127.0.0.1:<port>` origin, which holds no
  other root's data. The only change the server makes is to HTML responses: it inserts a small
  live-reload script that listens on `/__events/<token>` (Server-Sent Events, same token rules)
  and reloads the page when Claude writes new files.
- Preview content is untrusted (Claude may have been prompt-injected). Treat it like any web page
  you did not write. It cannot reach GlassBox's IPC endpoint, which is not HTTP.

## App auto-launch

`glassbox-mcp` does not start `glassbox-app` unless you opt in with `GLASSBOX_AUTOLAUNCH=1` in
the server's environment (the Claude Desktop entry `glassbox install` writes, and the `.mcpb`
extension, set it; the Claude Code registration does not); without it, a tool call while the app is closed only reports that
GlassBox is not running. With the opt-in it starts the app at most once per server process, and
only when the app is not reachable. It starts the sibling binary when there is
one; otherwise (a `.mcpb` install) it tries `GLASSBOX_APP`, then the **absolute** entries of
`PATH`, then the installers' default locations. Relative `PATH` entries are skipped, because they
would resolve against Claude's working directory, which may be a repository you just opened.

## Optional OTLP receiver

Off unless enabled in the app. When on, it binds `127.0.0.1:4318`, accepts only OTLP/HTTP JSON
`POST`s (`/v1/logs`; `/v1/metrics` and `/v1/traces` are acknowledged and discarded) with a 4 MiB
body cap and a loopback `Host` header, and only extracts usage counters from the logs.

- **Per-install secret.** Loopback TCP is open to every local account, so every request must
  carry `x-glassbox-key: <key>` (Claude Code sends it from `OTEL_EXPORTER_OTLP_HEADERS`, which
  the setup snippet in Settings > Advanced > Token and cost usage includes). The key is 128 random bits in
  `<data dir>/usage-receiver.key` (0600 on macOS/Linux), kept across runs. Requests without it
  get `401` and are never read, so another user cannot inject usage records. Settings counts
  them ("N requests without this install's key"), and the first one raises a notice once a run,
  so a setup copied before the key existed is not mistaken for "no data yet".
- **Squatting.** The port is fixed because Claude Code's exporter is configured once. If another
  program already holds `127.0.0.1:4318` when you turn the receiver on, GlassBox does not start
  and says so plainly (in Settings and as a notice): Claude Code would be sending its telemetry,
  which includes your account email and session ids, and the key, to that program. While GlassBox
  is closed, or the receiver is off, any local user could bind the port and receive those
  exports; on a shared machine set the variables only in the shell you start `claude` from
  rather than in `~/.claude/settings.json`.

## What the installer changes

`glassbox install` / `uninstall` / `wrap` / `unwrap` edit at most these files (and, for
`uninstall`, one registry key):

| File | When | Change |
|---|---|---|
| `claude_desktop_config.json` (every location that exists, including the MSIX one) | `install`, `uninstall` (plain or `--desktop`), `wrap`, `unwrap` | adds / removes `mcpServers.glassbox`; `wrap` rewrites chosen server entries to run through `glassbox-proxy` (keeping `env` and other fields), `unwrap` restores them |
| `~/.claude/settings.json` (or `$CLAUDE_CONFIG_DIR/settings.json`) | `install`, `uninstall` (plain or `--code`) | adds / removes GlassBox hook handlers (identified by their exact command: the path of a `glassbox-hook` binary and nothing else; a hook that only mentions `glassbox-hook`, such as `~/bin/glassbox-hook-logger.sh`, is not GlassBox's) |
| `~/.claude/skills/glassbox/SKILL.md` (or under `$CLAUDE_CONFIG_DIR`) | `install`, `uninstall` (plain or `--code`) | writes / removes the `/glassbox` skill; a `glassbox` skill that is not GlassBox's is left alone |
| `~/.claude.json` | `install`, `uninstall` (plain or `--code`) | **never edited directly**; GlassBox runs `claude mcp add/remove --scope user glassbox` |
| `$CODEX_HOME/hooks.json` (default `~/.codex/hooks.json`) | `install --codex`, and a plain `install` only when GlassBox's Codex hooks are already there (an upgrade); `uninstall` (plain or `--codex`) | adds / removes GlassBox's handlers (`glassbox-hook --client codex`), one matcher group per event; other hooks are kept |
| `~/.agents/skills/glassbox/SKILL.md` | as `$CODEX_HOME/hooks.json` | writes / removes the `$glassbox` skill for Codex; a `glassbox` skill that is not GlassBox's is left alone |
| `$DSH_HOME/glassbox/hooks.json` and `$DSH_HOME/glassbox/glassbox.patch.yml` (default `~/.dsh`) | `install --dsh`; `uninstall --dsh`, and a plain `uninstall` (what the uninstall scripts run) when GlassBox's files are there | writes / removes GlassBox's hooks file and profile patch for DeepSeek Harness (removed only when they are GlassBox's); GlassBox never runs `dsh` itself, it prints the commands |
| `~/.codewhale/config.toml` | `install --codewhale`; `uninstall --codewhale`, and a plain `uninstall` when GlassBox's entries are there | appends / removes GlassBox's `[[hooks.hooks]]` entries (named `glassbox:<event>`); comments and other entries are kept |
| `HKCU\Software\Classes\AppUserModelId\GlassBox.App` (Windows registry) | plain `uninstall` | removed, only when the app's `notifications-registered` marker says the app created it (see below); the marker and the app's `glassbox.ico` go with it |

`install` also keeps two small notes in GlassBox's own data folder (see below):
`install-choices.json`, present only while you chose `--no-hooks` (so an upgrade keeps that
choice; `uninstall --code` removes it), and `codex-trust.json`, the Codex trust hashes an install
made stale (for `doctor`).

Codex asks you to trust new or changed hooks once (Settings > Hooks, or `/hooks`). GlassBox
**never writes that trust**: it does not touch Codex's `config.toml`, it only reads its
`[hooks.state]` so that `glassbox doctor` can say whether the hooks were trusted.

### What the app writes

The app writes only to its data folder (`%LOCALAPPDATA%\GlassBox\GlassBox\data` on Windows,
`~/Library/Application Support/dev.GlassBox.GlassBox` on macOS,
`${XDG_DATA_HOME:-~/.local/share}/glassbox` on Linux, or `GLASSBOX_DATA_DIR`), plus one
registry key on Windows:

| Item | What it is |
|---|---|
| `config.toml` | Your preferences ([docs/CONFIG.md](CONFIG.md)); a 0.2 `settings.json` is migrated and kept as `settings.json.v2-backup` |
| `state.json` | The remembered layout and window positions |
| `watched-chats.json` | The chats turned on (id, folder, title, provider, nickname, pin) |
| `app-version` | The running app's version, written when it starts and removed when it quits, so `glassbox doctor` can tell an app started before an update |
| `favicons/` | Site icons, only when `[research] site_icons` is on (at most 200) |
| `preview/` | `preview_write` projects (see above) |
| `usage-receiver.key` | The usage receiver's secret (see "Optional OTLP receiver"), created the first time the receiver or its setup is shown |
| `glassbox.ico`, `notifications-registered` | Windows only, written the first time a notification is shown: the icon and the marker `glassbox uninstall` reads |
| `HKCU\Software\Classes\AppUserModelId\GlassBox.App` | Windows only, same time: a display name and the icon path, so Windows attributes the notifications to GlassBox |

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

The Claude Code hook is registered with `async: true` and a 5 s timeout (`UserPromptSubmit`:
synchronous, 10 s), runs in exec form (no shell, no quoting of the path), reads its input with a
size cap, gives up after `GLASSBOX_HOOK_TIMEOUT_MS` (default 150 ms), and always exits 0. It
prints nothing except, for the `/glassbox on|off` prompt, one `additionalContext` line saying
what happened, so it can never block, alter or deny a Claude Code action.

The other agents run the same binary with `--client <name>`, and there it **does block one
kind of prompt by design**: the chat command (`$glassbox on|off`, `/glassbox on|off`), which is
for GlassBox and not for the model. Every other event is only forwarded.

- **Codex** runs hook commands through its shell (`cmd /C` on Windows, `sh -c` elsewhere); the
  command is the quoted absolute path of `glassbox-hook` plus `--client codex`. Most events are
  registered `async`. `UserPromptSubmit` is synchronous with a 10 s timeout (long enough to
  start the app and hand it the command): for a chat command the hook prints
  `{"decision":"block","reason":"GlassBox: ..."}` on stdout and exits 0, and Codex shows the
  reason instead of sending the prompt to the model. `SessionEnd`, which Codex always runs
  synchronously, has a 1 s timeout. Codex runs none of these until you trust them.
- **DeepSeek Harness** (`--client dsh`) and **Codewhale** (`--client codewhale`) get a 10 s
  timeout; for a chat command the hook exits 2 (the agent drops the prompt) with a one-line
  reply on stderr (dsh) or stdout (Codewhale). Codewhale's `message_submit` hook runs in the
  foreground; its other hooks run in the background.

## Outbound network requests

GlassBox makes no network requests of its own except one opt-in: with `[research] site_icons`
on (off by default; Windows only in 0.3), the app asks each site shown in the Research panel for
`https://<site>/favicon.ico`, so those sites see a request from your computer. Only public host
names are contacted (never an IP address, `localhost` or a local name), redirects are followed
by GlassBox itself and checked the same way, at most 16 KB per icon, no cookies or credentials.
Details: [docs/CONFIG.md](CONFIG.md#research).

GlassBox never checks for updates by itself. `glassbox update --check` is the one command that
does, and only when you run it: it runs the system's `curl` once (HTTPS only) for
`https://api.github.com/repos/<owner>/<repo>/releases/latest` and prints whether a newer release
exists; nothing is downloaded or installed. `glassbox doctor` compares the versions of the
installed binaries offline (`glassbox --version`, `glassbox-hook --version`,
`glassbox-proxy --version`).

The app re-reads a file after an agent edits it (`read_files_from_disk`). The path comes from the
agent's tool call, possibly one its sandbox refused, so the app never opens a UNC, `\\?\` or
`\\.\` path, an NT `\??\` path or a DOS device name (Windows would connect to the named host
over SMB or WebDAV and offer your NTLM credentials), or a path under the `/net` automounter. A drive letter mapped to a network share (`Z:`) cannot
be told apart from a local drive and is still read; turn off "Read edited files from disk"
(`read_files_from_disk = false`) if that matters.

Pictures from Blender (a Blender tool's screenshots, and PNG or JPEG files a Blender call names and
has just written, read under the same rules and the same switch) are kept in memory only, at most
24 and 8 MB together (plus at most 4 MB that only one chat's view still has). They are never written to disk, exported or part of an event's text.
Secrets in the text of a picture cannot be masked. Other tools' screenshots are dropped as before.
Blender's MCP server runs the Python an agent writes, with your user's rights; GlassBox only
watches it.

## Reporting a vulnerability

Please report it privately through
[GitHub's private vulnerability reporting](https://github.com/aneeshk35/glassbox/security/advisories/new)
rather than in a public issue.
