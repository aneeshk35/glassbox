# Audit progress (fix/audit-77-overnight)

Items from AUDIT-2026-12-19.md (evidence and scenarios there). Commit: the item's fix commit (or its first … last fix commits). Status: `[ ]` open, `[x]` fixed, `[~]` partial, `[EXTERNAL]` needs an action only the owner can take.

| # | Status | Commit | Item | Note |
|---|---|---|---|---|
| 1 | [x] | 8854807 … 08b66b3 | MCP server steers every Claude session | neutral MCP instructions; no auto-launch unless GLASSBOX_AUTOLAUNCH=1 |
| 2 | [x] | 65027db | Copy buttons never reach system clipboard | eframe clipboard feature enabled |
| 3 | [x] | 65027db | Links in Research panel/feed do nothing | eframe links feature enabled (http/https only) |
| 4 | [x] | b3fbdcf … dffa54f | Secrets shown unredacted | core redact module at normalize choke point; [privacy] redact_secrets on by default |
| 5 | [x] | 3bb09d5 | macOS/Linux socket path mismatch for Claude Desktop | unix endpoint depends only on uid; connect tries old 0.3.1 paths too |
| 6 | [x] | 66e8e59 | Preview pages share one origin | one loopback port + token per preview root |
| 7 | [x] | 66e8e59 | Preview hidden-file block bypass (8.3 names, symlinks) | canonical-path re-check, 8.3-shaped names refused, symlink escape blocked |
| 8 | [x] | bd78337 | Disk re-read follows UNC paths (NTLM leak) | no re-read of UNC/device/\\?\/NT/\/net paths (mapped drives still allowed, documented) |
| 9 | [x] | 891958c | OTLP receiver on 4318 unauthenticated/squattable | receiver requires per-install x-glassbox-key header; squatted port reported |
| 10 | [x] | 66e8e59 … 6cb25e4 | Linux preview token visible; folders world-readable | Linux one-time preview link; data folder 0700/files 0600, tightened on start |
| 11 | [x] | f9c79ec | Needs-you cleared by unrelated events | NeedsYou tied to the waiting call/agent; parallel events don't clear it |
| 12 | [x] | f9c79ec | Needs-you never expires; redraws every second | NeedsYou idles after 10 min silence; ticker stops |
| 13 | [~] | f9c79ec | Esc/interrupt shows Working then Quiet, never stopped | interrupt during a tool (Claude Code) and Codex turn_aborted end the turn; Esc while Claude is only writing text fires no hook (would need live transcript polling, against the idle budget) |
| 14 | [x] | f9c79ec | No-match grep/diff/test ends turn in red Error | shared quiet_failure: no-match grep/diff/test and interrupts don't set Error |
| 15 | [x] | 4ce7a46 | Codex exit code read from command output | exit code only from Codex's header |
| 16 | [x] | 4ce7a46 | Late subagent event revives finished subagent | stopped subagents remembered; late hooks don't restart them |
| 17 | [x] | b3ffd78 | Codewhale calls without id show twice/spin | id-less calls paired via per-tool FIFO |
| 18 | [x] | b3ffd78 | DeepSeek Harness edits: no diffstat, no revert | file target reads path/file_path/filePath |
| 19 | [x] | 04cc70e | Proxy can lose server-exited event after burst | exit event jumps the backlog, bounded flush |
| 20 | [x] | 04cc70e | Proxied calls with huge/dropped responses spin forever | dropped/oversized responses end the call; requests mirrored before responses |
| 21 | [x] | 04cc70e | Killed proxy never ends server session | app ends a proxy session whose connection closed without exit |
| 22 | [x] | 9598afe | Scene not resent after app restart; resync wipes other chat's scene | scene resent after app restart; resync scoped to the chat's own objects |
| 23 | [x] | 663afb5 | /glassbox on cold-start timeout; busy-app wrong replies | UserPromptSubmit waits (10 s) for /glassbox on; chat commands get 3 s deadline |
| 24 | [x] | c32df3c | chat off with app closed leaves chat saved | chat off with app closed removes the chat from the saved list |
| 25 | [x] | 65027db | Screen readers get nothing | AccessKit enabled; idle until an AT connects |
| 26 | [x] | 7a7afe8 | Clear dialog: Enter on Cancel clears everything | Enter on focused Cancel no longer clears |
| 27 | [x] | 08fcf07 … 37d422d | Ctrl+Alt hotkeys block AltGr, can't be turned off | defaults Ctrl+Alt+Shift+letter; [hotkeys] per-action chords/off + global switch; Settings > Shortcuts |
| 28 | [x] | 7a7afe8 | Leaving HUD loses maximized; start_in_hud overwrites size | HUD restores maximized/fullscreen; start_in_hud keeps saved geometry |
| 29 | [x] | 6619f26 | Esc in fullscreen also exits fullscreen | Esc closes topmost thing before leaving fullscreen |
| 30 | [x] | 43c299b | Mouse-only controls | feed keys work without hover; panel pop-out/dock via keyboard menu |
| 31 | [x] | 08fcf07 | HUD click-through advertised but off by default | HUD described as translucent overlay; click-through documented as opt-in |
| 32 | [x] | 08fcf07 … 37d422d | Shortcut labels wrong on macOS | macOS labels show Cmd/Option |
| 33 | [x] | 5d3c742 | Every event redraws UI, even hidden chats | only the ingest thread wakes the UI, once per batch with news |
| 34 | [x] | b61be7a … 6fdede5 | Timeline replay O(n^2) | replay advances incrementally; rebuild only on backward seek |
| 35 | [x] | 0b4ed8b … dffa54f | Memory caps exceed 160 MB; events stored twice | caps total 80 MiB (was ~250); file content shared, not copied; const assert |
| 36 | [x] | 8e7897c … 82e8185 | History backfill rereads whole transcripts; Codex follow stalls | Codex rollouts read from their end; log find off the ingest thread; head cache for re-reads |
| 37 | [x] | 850d44c | Watch list fsync on UI thread every 60 s | watch list saved off the UI thread, only when changed |
| 38 | [EXTERNAL] | 49c9521 | RAM never measured on default mac/Linux backends | measure-ram.sh + weekly ram.yml ready; needs a CI run (Actions billing) or a Mac/Linux machine to measure |
| 39 | [x] | 08fcf07 | Wayland hotkeys/pin/placement silently fail; click-through trap | Wayland detected: no global hotkeys, no click-through, pin disabled with explanation |
| 40 | [x] | 1913f2c | macOS pinned/HUD not over full-screen apps | pinned/HUD join all Spaces + full-screen auxiliary (safe objc2; untested on a real Mac) |
| 41 | [x] | 1913f2c | Timestamps in UTC | unix local time via jiff (TZ or /etc/localtime) |
| 42 | [x] | ce80859 | No app icon | icons generated from the in-code badge; wired into macOS bundle, Linux .desktop, Windows exe |
| 43 | [x] | c686879 | Linux build needs newest glibc | Linux release built in ubuntu:22.04 container + GLIBC<=2.34 check (unverified until Actions runs) |
| 44 | [x] | 7e7a056 … 65913c0 | macOS DMG install leaves two copies | one canonical macOS app location, in-place upgrade, exact DMG volume path |
| 45 | [x] | d8ff8e2 … 2508ef5 | Never-run builds publish as normal releases; macOS Intel not in CI | macOS x86_64 CI job; mac/Linux labelled experimental; suffixed tags prerelease |
| 46 | [EXTERNAL] | 169f1c5 … 65913c0 | Unsigned Windows exes; no SmartScreen guidance; Zone.Identifier kept | Unblock-File + SmartScreen/SAC docs + optional signtool step; needs a code-signing certificate |
| 47 | [EXTERNAL] | 7e7a056 … 65913c0 | macOS Gatekeeper instructions outdated | Open Anyway / xattr docs, install.sh clears quarantine; notarization needs Apple Developer account |
| 48 | [x] | f6cb4b9 … c686879 | Needs VC++ runtime | crt-static Windows release + import-table check |
| 49 | [x] | 169f1c5 … 65913c0 | Uninstall leaves dangling hooks; uninstaller not kept | uninstall stops if config cleanup fails; uninstaller kept with the binaries |
| 50 | [x] | 169f1c5 … 65913c0 | Uninstaller kills Claude Desktop's MCP servers | uninstaller never kills proxies; asks to quit Claude Desktop |
| 51 | [x] | 41c0d8d | Uninstall removes hooks loosely; SECURITY.md DeepSeek wrong | exact hook-command matching; SECURITY.md corrected |
| 52 | [x] | 8b22186 | Wrapped Desktop servers never repointed | wrap/install repoint wrappers at a moved proxy |
| 53 | [x] | 9eaad70 | Upgrade resets --stream-text / --no-hooks | upgrade keeps --stream-text/--no-hooks (new --hooks/--no-stream-text) |
| 54 | [x] | 9eaad70 | Failed reinstall leaves no Claude Code tools | checks claude mcp get first, restores on failure, warning not fatal |
| 55 | [x] | 9eaad70 … ed4d528 | Plugin + installer double hooks; .mcpb + --desktop two servers | skips Claude Code setup when plugin enabled; skips server when .mcpb present |
| 56 | [x] | 169f1c5 | Relative install dir in PATH | -InstallDir resolved to absolute path |
| 57 | [x] | a5f847c | Hook commands break on ( ) & ^ @ paths | Codewhale cmd /C quoting for odd paths (Codex already fine) |
| 58 | [x] | 41c0d8d | claude run from relative PATH entry | relative PATH entries skipped |
| 59 | [x] | 169f1c5 … 65913c0 | No Start menu entry / autostart | Start menu shortcut + opt-in autostart on all OSes (no Apps & Features entry) |
| 60 | [x] | 9eaad70 … 0a95f98 | Codex hooks silently untrusted after upgrade; Codex configured unasked | Codex set up only with --codex or on upgrade; re-trust notice |
| 61 | [x] | 52d4a49 … 035b940 | No update notice | doctor compares app version (--version + running app's app-version file) and offers update --check |
| 62 | [x] | 663afb5 | /glassbox skill claims success on failure | hook reports the real outcome; skill relays it |
| 63 | [x] | 663afb5 … 0476f7f | No Codex in-app guidance; wrong Codex config advice | Codex replies fixed; in-app hints mention $glassbox on |
| 64 | [x] | 7472a2a | Installer next steps skip the essential steps | installers end with /glassbox on, Codex trust + $glassbox on, full-path commands |
| 65 | [x] | e8cc5da | Demo button only copies; errors say run cargo | onboarding copies full-path commands; release-aware missing-binary advice |
| 66 | [x] | d85a20c … 51bc736 | Stale README facts | README numbers/panels/graphics fixed; config accepts gl/opengl |
| 67 | [~] | 51bc736 … b5b9a12 | No screenshot, long README, empty first run, raw release notes | 250-line landing README, reference moved to docs/, screenshot, quick start, notes from CHANGELOG; demo GIF needs a real-screen recording |
| 68 | [EXTERNAL] | 51bc736 | Install links 404 while private | private-repo note + real releases link; going public is the owner's call |
| 69 | [ ] | 51bc736 | HUD transparency fades whole window on Windows | wgpu limit (GL has no alpha; DX12 alpha only via DirectComposition); documented |
| 70 | [x] | c686879 | Release runs no tests / no CI wait / no tag-version check | release preflight tag==version, runs full CI via workflow_call |
| 71 | [x] | c686879 | Release permissions, mutable action tags, unsigned checksums | least-privilege perms, SHA-pinned actions, verify docs; provenance only once public |
| 72 | [x] | 65027db | panic=abort disables crash guards | release unwinds; panic_guard::catch + abort-outside-guards hook |
| 73 | [x] | d8ff8e2 | CI JSON check passes on invalid JSON | manifest JSON check fails on invalid JSON |
| 74 | [x] | 65027db … 0ff0c0b | GPU tests pass without GPU; no pixel compare; feature unification hides #2/#3/#25 | GPU tests print 'skipped: no adapter' (fail with GLASSBOX_REQUIRE_GPU=1); blank-render, a11y-name and same-machine pixel checks |
| 75 | [x] | d8ff8e2 … 658d801 | Untested: install scripts, MCP auto-launch, MSRV, RAM budgets | CI covers install scripts, MSRV, MCP auto-launch e2e (new test) and RAM budgets (ram.yml); first CI run pending (Actions blocked) |
| 76 | [x] | 5880236 | Flaky timing tests | timing tests bounded relative to machine load / event-based waits |
| 77 | [x] | 00acb5a … 66db3da | API docs fail to build | rustdoc -D warnings passes |

## Review of the merged fixes

After the fixes were merged, six reviewers read the whole merged diff by area, and a skeptic tried
to refute each finding. 36 findings survived (1 high, 10 medium, 25 low). All were fixed in the
`fix(review)` and `docs(review)` commits, except where noted in their commit messages:

- High: the macOS install-scripts CI step expanded an empty array under `set -u` (bash 3.2), which
  would have failed CI and every release.
- Medium: secrets shown unmasked in the Research panel, chat titles and value-only `.env` edits; a
  main-agent permission wait attaching to a subagent's call; the usage receiver's new key failing
  silently for old setups; macOS full-screen blocked while pinned; the CHANGELOG (now the source of
  release notes) missing tonight's changes; the README quick start claiming Codex is connected by
  default.
- Low: redaction false positives in ordinary code, forgeable proxy control events, false scene
  resync errors, hotkey statuses, preview-server threads, installer and packaging edge cases, an
  unpinned workflow, and doc inaccuracies.

A second review round read the review fixes themselves; a skeptic verified 10 findings (no high),
all fixed in the `fix(review2)` commits: redaction had stopped masking tight upper-case
`KEY=value` pairs outside line starts and diffs, multi-line `.env` values leaked, permission waits
could still attach to the wrong call, a macOS pinned window lost "on top" after full-screen, and
three installer edge cases.

A third round read only those fixes; 12 findings survived (5 medium, no high), all fixed in the
`fix(review3)` commits: dotted tokens, YAML maps and `setx` now masked, a stray `.env` quote no
longer masks later output, waits bind the call whose input the prompt shows, and Claude Desktop
always ends with exactly one working GlassBox server (install and doctor agree).

A fourth round (medium-or-worse only) found one: the open-quote line limit let the tail of a
3072/4096-bit PEM key in a `.env` file show. Fixed in cbf97f7; nothing else was reported.

## Final state

Final checks on this branch: `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings`
(Windows, plus Linux and macOS cross targets), `RUSTDOCFLAGS=-D warnings cargo doc --workspace
--no-deps` and `cargo test --workspace`: all pass.
