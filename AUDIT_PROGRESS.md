# Audit progress (fix/audit-77-overnight)

Items from AUDIT-2026-12-19.md (evidence and scenarios there). Status: `[ ]` open, `[x]` fixed, `[~]` partial, `[EXTERNAL]` needs an action only the owner can take.

| # | Status | Commit | Item | Note |
|---|---|---|---|---|
| 1 | [x] | 9598afe | MCP server steers every Claude session | neutral MCP instructions; no auto-launch unless GLASSBOX_AUTOLAUNCH=1 |
| 2 | [x] | 65027db | Copy buttons never reach system clipboard | eframe clipboard feature enabled |
| 3 | [x] | 65027db | Links in Research panel/feed do nothing | eframe links feature enabled (http/https only) |
| 4 | [x] | 9888ebd | Secrets shown unredacted | core redact module at normalize choke point; [privacy] redact_secrets on by default |
| 5 | [x] | 6cb25e4 | macOS/Linux socket path mismatch for Claude Desktop | unix endpoint depends only on uid; connect tries old 0.3.1 paths too |
| 6 | [x] | 891958c | Preview pages share one origin | one loopback port + token per preview root |
| 7 | [x] | 891958c | Preview hidden-file block bypass (8.3 names, symlinks) | canonical-path re-check, 8.3-shaped names refused, symlink escape blocked |
| 8 | [x] | 6cb25e4 | Disk re-read follows UNC paths (NTLM leak) | no re-read of UNC/device/\\?\/NT/\/net paths (mapped drives still allowed, documented) |
| 9 | [x] | 891958c | OTLP receiver on 4318 unauthenticated/squattable | receiver requires per-install x-glassbox-key header; squatted port reported |
| 10 | [x] | 6cb25e4 | Linux preview token visible; folders world-readable | Linux one-time preview link; data folder 0700/files 0600, tightened on start |
| 11 | [x] | f9c79ec | Needs-you cleared by unrelated events | NeedsYou tied to the waiting call/agent; parallel events don't clear it |
| 12 | [x] | f9c79ec | Needs-you never expires; redraws every second | NeedsYou idles after 10 min silence; ticker stops |
| 13 | [~] | f9c79ec | Esc/interrupt shows Working then Quiet, never stopped | Claude Code interrupt + Codex turn_aborted end the turn as interrupted (other interrupt paths unverified) |
| 14 | [x] | f9c79ec | No-match grep/diff/test ends turn in red Error | shared quiet_failure: no-match grep/diff/test and interrupts don't set Error |
| 15 | [x] | b3ffd78 | Codex exit code read from command output | exit code only from Codex's header |
| 16 | [x] | b3ffd78 | Late subagent event revives finished subagent | stopped subagents remembered; late hooks don't restart them |
| 17 | [x] | b3ffd78 | Codewhale calls without id show twice/spin | id-less calls paired via per-tool FIFO |
| 18 | [x] | b3ffd78 | DeepSeek Harness edits: no diffstat, no revert | file target reads path/file_path/filePath |
| 19 | [x] | 5880236 | Proxy can lose server-exited event after burst | exit event jumps the backlog, bounded flush |
| 20 | [x] | 5880236 | Proxied calls with huge/dropped responses spin forever | dropped/oversized responses end the call; requests mirrored before responses |
| 21 | [x] | 5880236 | Killed proxy never ends server session | app ends a proxy session whose connection closed without exit |
| 22 | [x] | 9598afe | Scene not resent after app restart; resync wipes other chat's scene | scene resent after app restart; resync scoped to the chat's own objects |
| 23 | [x] | 0476f7f | /glassbox on cold-start timeout; busy-app wrong replies | UserPromptSubmit waits (10 s) for /glassbox on; chat commands get 3 s deadline |
| 24 | [x] | 0476f7f | chat off with app closed leaves chat saved | chat off with app closed removes the chat from the saved list |
| 25 | [x] | 65027db | Screen readers get nothing | AccessKit enabled; idle until an AT connects |
| 26 | [x] | 43c299b | Clear dialog: Enter on Cancel clears everything | Enter on focused Cancel no longer clears |
| 27 | [x] | 37d422d | Ctrl+Alt hotkeys block AltGr, can't be turned off | defaults Ctrl+Alt+Shift+letter; [hotkeys] per-action chords/off + global switch; Settings > Shortcuts |
| 28 | [x] | 43c299b | Leaving HUD loses maximized; start_in_hud overwrites size | HUD restores maximized/fullscreen; start_in_hud keeps saved geometry |
| 29 | [x] | 43c299b | Esc in fullscreen also exits fullscreen | Esc closes topmost thing before leaving fullscreen |
| 30 | [x] | 43c299b | Mouse-only controls | feed keys work without hover; panel pop-out/dock via keyboard menu |
| 31 | [x] | 37d422d | HUD click-through advertised but off by default | HUD described as translucent overlay; click-through documented as opt-in |
| 32 | [x] | 37d422d | Shortcut labels wrong on macOS | macOS labels show Cmd/Option |
| 33 | [x] | 6fdede5 | Every event redraws UI, even hidden chats | only the ingest thread wakes the UI, once per batch with news |
| 34 | [x] | 6fdede5 | Timeline replay O(n^2) | replay advances incrementally; rebuild only on backward seek |
| 35 | [x] | 8c31842 | Memory caps exceed 160 MB; events stored twice | caps total 80 MiB (was ~250); file content shared, not copied; const assert |
| 36 | [x] | 82e8185 | History backfill rereads whole transcripts; Codex follow stalls | Codex rollouts read from their end; log find off the ingest thread; head cache for re-reads |
| 37 | [x] | 6fdede5 | Watch list fsync on UI thread every 60 s | watch list saved off the UI thread, only when changed |
| 38 | [EXTERNAL] | 8c31842 | RAM never measured on default mac/Linux backends | measure-ram.sh + weekly ram.yml ready; needs a CI run (Actions billing) or a Mac/Linux machine to measure |
| 39 | [x] | 37d422d | Wayland hotkeys/pin/placement silently fail; click-through trap | Wayland detected: no global hotkeys, no click-through, pin disabled with explanation |
| 40 | [x] | ce80859 | macOS pinned/HUD not over full-screen apps | pinned/HUD join all Spaces + full-screen auxiliary (safe objc2; untested on a real Mac) |
| 41 | [x] | ce80859 | Timestamps in UTC | unix local time via jiff (TZ or /etc/localtime) |
| 42 | [x] | ce80859 | No app icon | icons generated from the in-code badge; wired into macOS bundle, Linux .desktop, Windows exe |
| 43 | [x] | 2508ef5 | Linux build needs newest glibc | Linux release built in ubuntu:22.04 container + GLIBC<=2.34 check (unverified until Actions runs) |
| 44 | [x] | 65913c0 | macOS DMG install leaves two copies | one canonical macOS app location, in-place upgrade, exact DMG volume path |
| 45 | [x] | 2508ef5 | Never-run builds publish as normal releases; macOS Intel not in CI | macOS x86_64 CI job; mac/Linux labelled experimental; suffixed tags prerelease |
| 46 | [EXTERNAL] | 65913c0 | Unsigned Windows exes; no SmartScreen guidance; Zone.Identifier kept | Unblock-File + SmartScreen/SAC docs + optional signtool step; needs a code-signing certificate |
| 47 | [EXTERNAL] | 65913c0 | macOS Gatekeeper instructions outdated | Open Anyway / xattr docs, install.sh clears quarantine; notarization needs Apple Developer account |
| 48 | [x] | 2508ef5 | Needs VC++ runtime | crt-static Windows release + import-table check |
| 49 | [x] | 65913c0 | Uninstall leaves dangling hooks; uninstaller not kept | uninstall stops if config cleanup fails; uninstaller kept with the binaries |
| 50 | [x] | 65913c0 | Uninstaller kills Claude Desktop's MCP servers | uninstaller never kills proxies; asks to quit Claude Desktop |
| 51 | [x] | ed4d528 | Uninstall removes hooks loosely; SECURITY.md DeepSeek wrong | exact hook-command matching; SECURITY.md corrected |
| 52 | [x] | ed4d528 | Wrapped Desktop servers never repointed | wrap/install repoint wrappers at a moved proxy |
| 53 | [x] | ed4d528 | Upgrade resets --stream-text / --no-hooks | upgrade keeps --stream-text/--no-hooks (new --hooks/--no-stream-text) |
| 54 | [x] | ed4d528 | Failed reinstall leaves no Claude Code tools | checks claude mcp get first, restores on failure, warning not fatal |
| 55 | [x] | ed4d528 | Plugin + installer double hooks; .mcpb + --desktop two servers | skips Claude Code setup when plugin enabled; skips server when .mcpb present |
| 56 | [x] | 65913c0 | Relative install dir in PATH | -InstallDir resolved to absolute path |
| 57 | [x] | ed4d528 | Hook commands break on ( ) & ^ @ paths | Codewhale cmd /C quoting for odd paths (Codex already fine) |
| 58 | [x] | ed4d528 | claude run from relative PATH entry | relative PATH entries skipped |
| 59 | [x] | 65913c0 | No Start menu entry / autostart | Start menu shortcut + opt-in autostart on all OSes (no Apps & Features entry) |
| 60 | [x] | ed4d528 | Codex hooks silently untrusted after upgrade; Codex configured unasked | Codex set up only with --codex or on upgrade; re-trust notice |
| 61 | [x] | 035b940 | No update notice | doctor compares app version (--version + running app's app-version file) and offers update --check |
| 62 | [x] | 0476f7f | /glassbox skill claims success on failure | hook reports the real outcome; skill relays it |
| 63 | [x] | 0476f7f | No Codex in-app guidance; wrong Codex config advice | Codex replies fixed; in-app hints mention $glassbox on |
| 64 | [x] | 51bc736 | Installer next steps skip the essential steps | installers end with /glassbox on, Codex trust + $glassbox on, full-path commands |
| 65 | [x] | 51bc736 | Demo button only copies; errors say run cargo | onboarding copies full-path commands; release-aware missing-binary advice |
| 66 | [x] | 51bc736 | Stale README facts | README numbers/panels/graphics fixed; config accepts gl/opengl |
| 67 | [~] | b5b9a12 | No screenshot, long README, empty first run, raw release notes | 250-line landing README, reference moved to docs/, screenshot, quick start, notes from CHANGELOG; demo GIF needs a real-screen recording |
| 68 | [EXTERNAL] | 51bc736 | Install links 404 while private | private-repo note + real releases link; going public is the owner's call |
| 69 | [ ] | 51bc736 | HUD transparency fades whole window on Windows | wgpu limit (GL has no alpha; DX12 alpha only via DirectComposition); documented |
| 70 | [x] | 2508ef5 | Release runs no tests / no CI wait / no tag-version check | release preflight tag==version, runs full CI via workflow_call |
| 71 | [x] | 2508ef5 | Release permissions, mutable action tags, unsigned checksums | least-privilege perms, SHA-pinned actions, verify docs; provenance only once public |
| 72 | [x] | 65027db | panic=abort disables crash guards | release unwinds; panic_guard::catch + abort-outside-guards hook |
| 73 | [x] | 2508ef5 | CI JSON check passes on invalid JSON | manifest JSON check fails on invalid JSON |
| 74 | [x] | 0ff0c0b | GPU tests pass without GPU; no pixel compare; feature unification hides #2/#3/#25 | GPU tests print 'skipped: no adapter' (fail with GLASSBOX_REQUIRE_GPU=1); blank-render, a11y-name and same-machine pixel checks |
| 75 | [x] | 658d801 | Untested: install scripts, MCP auto-launch, MSRV, RAM budgets | CI covers install scripts, MSRV, MCP auto-launch e2e (new test) and RAM budgets (ram.yml); first CI run pending (Actions blocked) |
| 76 | [x] | 5880236 | Flaky timing tests | timing tests bounded relative to machine load / event-based waits |
| 77 | [x] | 51bc736 | API docs fail to build | rustdoc -D warnings passes |
