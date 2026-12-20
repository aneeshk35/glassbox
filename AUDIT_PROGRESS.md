# Audit progress (fix/audit-77-overnight)

Items from AUDIT-2026-12-19.md (evidence and scenarios there). Status: `[ ]` open, `[x]` fixed, `[~]` partial, `[EXTERNAL]` needs an action only the owner can take.

| # | Status | Commit | Item | Note |
|---|---|---|---|---|
| 1 | [ ] | | MCP server steers every Claude session | |
| 2 | [ ] | | Copy buttons never reach system clipboard | |
| 3 | [ ] | | Links in Research panel/feed do nothing | |
| 4 | [ ] | | Secrets shown unredacted | |
| 5 | [ ] | | macOS/Linux socket path mismatch for Claude Desktop | |
| 6 | [ ] | | Preview pages share one origin | |
| 7 | [ ] | | Preview hidden-file block bypass (8.3 names, symlinks) | |
| 8 | [ ] | | Disk re-read follows UNC paths (NTLM leak) | |
| 9 | [ ] | | OTLP receiver on 4318 unauthenticated/squattable | |
| 10 | [ ] | | Linux preview token visible; folders world-readable | |
| 11 | [ ] | | Needs-you cleared by unrelated events | |
| 12 | [ ] | | Needs-you never expires; redraws every second | |
| 13 | [ ] | | Esc/interrupt shows Working then Quiet, never stopped | |
| 14 | [ ] | | No-match grep/diff/test ends turn in red Error | |
| 15 | [x] | b3ffd78 | Codex exit code read from command output | exit code only from Codex's header |
| 16 | [x] | b3ffd78 | Late subagent event revives finished subagent | stopped subagents remembered; late hooks don't restart them |
| 17 | [x] | b3ffd78 | Codewhale calls without id show twice/spin | id-less calls paired via per-tool FIFO |
| 18 | [x] | b3ffd78 | DeepSeek Harness edits: no diffstat, no revert | file target reads path/file_path/filePath |
| 19 | [ ] | | Proxy can lose server-exited event after burst | |
| 20 | [ ] | | Proxied calls with huge/dropped responses spin forever | |
| 21 | [ ] | | Killed proxy never ends server session | |
| 22 | [ ] | | Scene not resent after app restart; resync wipes other chat's scene | |
| 23 | [ ] | | /glassbox on cold-start timeout; busy-app wrong replies | |
| 24 | [ ] | | chat off with app closed leaves chat saved | |
| 25 | [ ] | | Screen readers get nothing | |
| 26 | [ ] | | Clear dialog: Enter on Cancel clears everything | |
| 27 | [ ] | | Ctrl+Alt hotkeys block AltGr, can't be turned off | |
| 28 | [ ] | | Leaving HUD loses maximized; start_in_hud overwrites size | |
| 29 | [ ] | | Esc in fullscreen also exits fullscreen | |
| 30 | [ ] | | Mouse-only controls | |
| 31 | [ ] | | HUD click-through advertised but off by default | |
| 32 | [ ] | | Shortcut labels wrong on macOS | |
| 33 | [ ] | | Every event redraws UI, even hidden chats | |
| 34 | [ ] | | Timeline replay O(n^2) | |
| 35 | [ ] | | Memory caps exceed 160 MB; events stored twice | |
| 36 | [ ] | | History backfill rereads whole transcripts; Codex follow stalls | |
| 37 | [ ] | | Watch list fsync on UI thread every 60 s | |
| 38 | [ ] | | RAM never measured on default mac/Linux backends | |
| 39 | [ ] | | Wayland hotkeys/pin/placement silently fail; click-through trap | |
| 40 | [ ] | | macOS pinned/HUD not over full-screen apps | |
| 41 | [ ] | | Timestamps in UTC | |
| 42 | [ ] | | No app icon | |
| 43 | [ ] | | Linux build needs newest glibc | |
| 44 | [ ] | | macOS DMG install leaves two copies | |
| 45 | [ ] | | Never-run builds publish as normal releases; macOS Intel not in CI | |
| 46 | [ ] | | Unsigned Windows exes; no SmartScreen guidance; Zone.Identifier kept | |
| 47 | [ ] | | macOS Gatekeeper instructions outdated | |
| 48 | [ ] | | Needs VC++ runtime | |
| 49 | [ ] | | Uninstall leaves dangling hooks; uninstaller not kept | |
| 50 | [ ] | | Uninstaller kills Claude Desktop's MCP servers | |
| 51 | [ ] | | Uninstall removes hooks loosely; SECURITY.md DeepSeek wrong | |
| 52 | [ ] | | Wrapped Desktop servers never repointed | |
| 53 | [ ] | | Upgrade resets --stream-text / --no-hooks | |
| 54 | [ ] | | Failed reinstall leaves no Claude Code tools | |
| 55 | [ ] | | Plugin + installer double hooks; .mcpb + --desktop two servers | |
| 56 | [ ] | | Relative install dir in PATH | |
| 57 | [ ] | | Hook commands break on ( ) & ^ @ paths | |
| 58 | [ ] | | claude run from relative PATH entry | |
| 59 | [ ] | | No Start menu entry / autostart | |
| 60 | [ ] | | Codex hooks silently untrusted after upgrade; Codex configured unasked | |
| 61 | [ ] | | No update notice | |
| 62 | [ ] | | /glassbox skill claims success on failure | |
| 63 | [ ] | | No Codex in-app guidance; wrong Codex config advice | |
| 64 | [ ] | | Installer next steps skip the essential steps | |
| 65 | [ ] | | Demo button only copies; errors say run cargo | |
| 66 | [ ] | | Stale README facts | |
| 67 | [ ] | | No screenshot, long README, empty first run, raw release notes | |
| 68 | [ ] | | Install links 404 while private | |
| 69 | [ ] | | HUD transparency fades whole window on Windows | |
| 70 | [ ] | | Release runs no tests / no CI wait / no tag-version check | |
| 71 | [ ] | | Release permissions, mutable action tags, unsigned checksums | |
| 72 | [ ] | | panic=abort disables crash guards | |
| 73 | [ ] | | CI JSON check passes on invalid JSON | |
| 74 | [ ] | | GPU tests pass without GPU; no pixel compare; feature unification hides #2/#3/#25 | |
| 75 | [ ] | | Untested: install scripts, MCP auto-launch, MSRV, RAM budgets | |
| 76 | [ ] | | Flaky timing tests | |
| 77 | [ ] | | API docs fail to build | |
