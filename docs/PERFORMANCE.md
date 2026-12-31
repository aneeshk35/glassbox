# Performance and RAM

GlassBox's goal is to be something you can leave open all day next to Claude: low memory, near
zero CPU when idle, and no effect on Claude's speed.

## Design choices that keep it light

- **Native, no web view.** egui immediate-mode UI over wgpu; one process, no browser engine.
- **OpenGL by default on Windows.** See [Graphics backend and memory](#graphics-backend-and-memory).
- **Sleeps when idle.** The UI only repaints on input, on new events, or while an animation is
  running (`ViewportResponse::needs_repaint`).
- **Bounded everything.** Ring buffer of 5,000 events; caps on tool calls (2,000), terminal
  entries (200), transcript entries (400), tracked files (500, 2 MiB each), scene objects
  (100,000). Queues between threads are bounded and drop rather than grow. The byte caps add up
  within the active budget: see [Memory caps](#memory-caps).
- **Instanced rendering.** Arrays of identical shapes are drawn with GPU instancing; meshes are
  cached per shape and re-uploaded only when an object's revision changes.
- **Quality tiers.** Low (flat shading), Medium (lighting, fog, outline), High (light shafts,
  glow) so integrated GPUs stay cool.
- **Few idle threads per preview root.** Each served folder has its own port (a browser origin of
  its own, see [SECURITY.md](SECURITY.md)), and each port costs six idle threads: `tiny_http`'s
  accept thread and the four connection threads it keeps, plus GlassBox's acceptor that hands
  requests to four shared workers. So at most 8 roots are open (52 threads at most, measured at 6
  per root on Windows), and adding a root closes those unused for 30 minutes. The usage receiver,
  when on, is one more such server (six threads).
- **Tiny producers.** The hook is size-optimised and exits within its deadline; the MCP server and
  proxy forward without parsing more than they must.

## Memory caps

Every model the app keeps is bounded in bytes as well as in counts. The worst case below assumes
every byte cap is full at once and counts every copy, as if nothing were shared:

| What holds payload | Cap (constant) | Worst case |
|---|---|---|
| Global model: event log | `MAX_RETAINED_EVENT_BYTES` (glassbox-core `model.rs`) | 16 MiB |
| Global model: transcript and terminal text derived from it | `MAX_TRANSCRIPT_TOTAL_BYTES` + `MAX_TERMINAL_TOTAL_BYTES` | 2 + 2 MiB |
| Global model: file contents and edit snippets | `MAX_RETAINED_FILE_BYTES` | 10 MiB |
| Chat shards: at most 8 live (`MAX_LIVE_SHARDS`), each 3 MiB of event log, 0.375 + 0.375 MiB of text, 1 MiB of files | `SHARD_EVENT_BYTES`, `SHARD_FILE_BYTES` (glassbox-app `chats.rs`) | 8 × 4.75 = 38 MiB |
| Pictures from Blender: global model, and those only chat shards still hold | `MAX_PICTURE_BYTES`, `SHARD_PICTURES_BUDGET` | 8 + 4 MiB |
| A clear's undo copy (kept for at most 60 s) | `UNDO_CLEAR_MAX_BYTES` (glassbox-app `app.rs`) | 12 MiB |
| **Total** (`PAYLOAD_CEILING_BYTES`) | | **92 MiB (96.5 MB)** |

GlassBox 0.3.1 used about 60 MB with every demo played (see the results below), when it held
little payload; the 0.3.2 baseline has not been re-measured yet, so the margin below is an
estimate until it is. 60 MB + 96.5 MB = about 157 MB, which leaves 3 MB of the 160 MB active budget (16 MB while no agent
uses Blender) for
allocator slack and for the smaller derived state that is bounded by counts rather than bytes
(tool calls with inputs of at most 4 KiB each, diffs of at most 400 lines per file, turns, plans,
the scene). That sum is for the
panels. The looks peak higher (up to 95 MB, see [0.4: the looks](#04-the-looks)), so with a look on
and every cap full at once it would pass the budget, at about 192 MB; no measured run came near
its caps. A compile-time check in `app.rs` fails the build if the caps ever add up to more than
92 MiB. Shards that a view draws are never evicted, so the shards' shared budget
(`SHARDS_EVENT_BUDGET`, 12 MiB) does not lower the worst case; the table counts each live shard at
its own caps. In 0.3.1 and earlier the same sum was about 250 MiB (64 MiB of event log and 64 MiB of files
in the global model alone).

Pictures from Blender are kept as the PNG or JPEG files they came as, shared between the global model
and the chat's shard. One at a time is decoded for the screen, at most 1600 × 1600 (10 MB); while it
is decoded it takes 4 bytes a pixel for a moment (33 MB for a 4K render). The texture goes when its
panel is hidden, its card closed or its chat left. With no picture on show nothing is decoded, and
one that stands still costs no frames.

**Shared, not copied.** The largest payload, a written file's content (`FileWrite`, up to 2 MiB),
is reference-counted (`SharedText`): the global model's event log, the chat's shard, a timeline
replay and a clear's undo copy all point at the same bytes. The other payloads (prompts, assistant
text, command output, edits, tool inputs) are bounded per event and copied into the chat's shard;
the table counts both copies. Each model's table of files keeps its own copy of the content it
shows (edits change it), within the file caps above.

**Not in the total:** scrubbing the timeline builds a replay of the model a view shows. For a
chat's view that is at most one more shard (4.75 MiB); for the every-chat view it is at most one
more global model (30 MiB, less the written files it shares), and only while the timeline is away
from live.

## What to measure

| Scenario | How to produce it |
|---|---|
| **Idle** | Start the app (`glassbox launch`), wait 60 s, no events. |
| **Code streaming** | `glassbox demo --scenario code --speed 1`, measured during the Write/Edit steps. |
| **3D streaming** | `glassbox demo --scenario city --speed 1`, measured while the batches arrive and animate. |

Report for each: resident memory after 10 s steady state and the peak, and average CPU % of one
core over 30 s. On Windows, report the **private working set** (Task Manager's "Memory" column)
as the headline number and the full working set alongside it: the full working set also counts
shared pages such as mapped driver DLLs. Note the GPU, display resolution and scale factor, window
size and the quality tier, since the viewport's cost scales with pixels.

## Methodology per OS

Use a release build (`cargo build --release`) and close other GPU-heavy apps.

### Windows

```powershell
glassbox launch
Start-Sleep 10
# Private working set (Task Manager "Memory"), working set and private bytes (MB),
# sampled once a second for 30 s:
1..30 | ForEach-Object {
  $p = Get-Process glassbox-app
  $pws = (Get-Counter '\Process(glassbox-app)\Working Set - Private').CounterSamples[0].CookedValue
  "{0:N1} MB private ws, {1:N1} MB ws, {2:N1} MB private bytes, cpu {3:N2}s" -f ($pws/1MB), ($p.WorkingSet64/1MB), ($p.PrivateMemorySize64/1MB), $p.CPU
  Start-Sleep 1
}
```

Without a visible window: [`scripts/measure-ram.ps1`](../scripts/measure-ram.ps1) starts the app
on a separate Windows desktop that is never displayed (it still renders with the real GPU driver,
at the default 1280×760 size), samples the same three numbers, plays `glassbox demo` scenarios and
stops the app. The results below were taken with it.

`PrivateMemorySize64` is *private bytes* (committed private memory, resident or not), which is
larger than the private working set. CPU %: the change in `$p.CPU` (seconds) over the interval,
divided by the interval. Task Manager's "Details" tab (Memory (active private working set), CPU)
is an acceptable cross-check; Windows Performance Recorder for deeper dives.

### macOS

```bash
glassbox launch; sleep 10
PID=$(pgrep -x glassbox-app)
for i in $(seq 30); do ps -o rss=,%cpu= -p "$PID"; sleep 1; done   # RSS in KiB
footprint "$PID"                                                    # physical footprint
```

Activity Monitor's "Memory" column is the physical footprint; prefer it over RSS for comparisons
with other macOS apps.

[`scripts/measure-ram.sh`](../scripts/measure-ram.sh) does all of this for macOS and Linux, like
`measure-ram.ps1` on Windows: it starts the app on an endpoint and data folder of its own, samples
the physical footprint and RSS once a second idle and while `glassbox demo` scenarios play, prints
a table and exits 1 when a phase goes over the budget (`--no-budget` only reports). It opens a
real window.

### Linux

```bash
glassbox launch; sleep 10
PID=$(pgrep -x glassbox-app)
pidstat -r -u -p "$PID" 1 30          # RSS and CPU per second (sysstat)
grep -E 'VmRSS|VmHWM' /proc/$PID/status
```

Note the session type (X11 or Wayland) and the GPU driver. `scripts/measure-ram.sh` reports
RssAnon + RssShmem (memory only the app holds, the closest to Windows' private working set) next
to RSS, lists the graphics libraries the process mapped, and runs itself under `xvfb-run` when
there is no display.

The [RAM workflow](../.github/workflows/ram.yml) runs both scripts weekly (and on demand) on
GitHub's macOS, Linux and Windows runners with the default backend (Metal; Vulkan on Mesa's
software lavapipe under Xvfb; on Windows Direct3D 12 on WARP, since the runner has no OpenGL 3.3
driver). Software renderers hold more than a GPU driver does, so its Linux and Windows numbers are
a regression check rather than what users see. For the same reason only the macOS run fails over
the idle and active budgets; Linux and Windows run with `--no-budget` / `-NoBudget` (report only)
until their software renderers have a baseline of their own. Run the workflow by hand with
`budget: all` to check every runner, or `budget: none` to only report.

### Producers

The hook's cost is per event; measure wall time per invocation:

```bash
echo '{"hook_event_name":"Stop","session_id":"x"}' > /tmp/stop.json
hyperfine --warmup 5 'glassbox-hook < /tmp/stop.json'    # app running, and again with it closed
```

## Results

**Measured on:** Windows 11, Intel integrated GPU + NVIDIA GeForce RTX 5060 Ti, release build
(`cargo build --release`), GlassBox 0.1.0 with the current UI (including the system-font fallback),
default settings (Medium quality), default 1280×760 window, with `scripts/measure-ram.ps1`. The
OpenGL backend rendered on the NVIDIA GPU (`nvoglv64`). Each value is the last of the one-second
samples in that phase; "peak" is the highest. CPU is % of one core over the phase.

### App memory and CPU

| Scenario (OpenGL, the default) | Private working set | Working set | Private bytes | CPU |
|---|---|---|---|---|
| Idle, 60 s after start | **44.5 MB** | 91.1 MB | 93.7 MB | 0.1% (the render loop sleeps) |
| While the code demo streams (`--scenario code`) | **53.3 MB** (peak 53.8) | 108.6 MB | 110.0 MB | 5.3% |
| After the code demo | **53.3 MB** | 108.6 MB | 110.2 MB | ~0% |
| While the 3D city streams (`--scenario city`, after the code demo) | **56.4 MB** (peak 56.5) | 111.8 MB | 126.6 MB | 3.1% |
| After the city demo | **56.5 MB** | 111.9 MB | 118.9 MB | 0% |
| While the full demo plays (`--scenario all`, fresh start) | **56.8 MB** (peak 57.1) | 104.7 MB | 120.4 MB | 2.6% |
| After the full demo | **56.8 MB** | 104.7 MB | 120.4 MB | 0% |
| After 20 full demo sessions back to back (`--speed 50`) | **64.6 MB** | 112.6 MB | 137.0 MB | 0% |
| HUD mode (`--hud`), idle | **43.5 MB** | 89.6 MB | 78.6 MB | 0% |
| HUD mode, while the city streams | **43.9 MB** (peak 44.4) | 90.5 MB | 75.1 MB | 0.1% |
| HUD mode, after the city demo | **44.0 MB** | 90.5 MB | 75.3 MB | 0% |

These are with the redesigned UI (turn cards, inspector, glance pill, alerts, onboarding). Idle is
unchanged from before the redesign (44.3 MB); with activity the app holds 5 to 9 MB more, mostly
turn cards, the inspector and markdown layout caches. The HUD no longer draws the 3D view, so it
stays near its idle footprint while a scene builds. Before the redesign: 51.6 MB after the full
demo, 55.8 MB after 20 demos and 49.0 MB in HUD mode after the city demo.

### 0.2: several chats, pop-outs and the Research panel

Same machine and method, GlassBox 0.2 (the `multichat` work), measured 2026-12-16 with
`./scripts/measure-ram.ps1 -Demos chats,research -PopOuts 2`. The app ran on its own IPC endpoint
(`GLASSBOX_SOCKET`) and data folder (`GLASSBOX_DATA_DIR`), so live hook traffic from Claude Code on
the same machine could not reach it. The `chats` demo plays three Claude Code chats, each turned
on with `/glassbox on`; two of them pop out into windows of their own (`-PopOuts 2`; the script
counted 6 visible windows of the app against 4 without pop-outs).

| Scenario | Private working set | Working set | Private bytes | CPU |
|---|---|---|---|---|
| Idle, 60 s after start | **47.7 MB** | 103.6 MB | 100.4 MB | 0.00% |
| While the three chats play, two popped out | **51.3 MB** (peak 51.3) | 107.2 MB | 119.6 MB | 16.3% |
| After the chats | **50.7 MB** | 106.7 MB | 119.3 MB | 0.00% |
| While the research demo plays | **50.9 MB** (peak 51.4) | 106.9 MB | 118.6 MB | 4.2% |
| After the research demo | **51.2 MB** | 107.2 MB | 115.2 MB | 0.00% |
| Shared endpoint, after `chats`, `research` and `all` with live hook traffic | **61.4 MB** | 118.2 MB | 160.3 MB | 0.9% |

Both budgets hold: idle under 60 MB, active under 160 MB. While the chats play, CPU is higher than
the 0.1 single-chat demos because three windows draw. On the shared endpoint, the app also received
hook events from other Claude Code chats running on the machine at the time. Those chats were not
turned on, so nothing was drawn for them, but parsing their envelopes cost about 1% CPU.

### 0.3: the same scenarios, plus every demo

Same machine and method, GlassBox 0.3.0 (release build, hidden desktop, own endpoint and data
folder), measured 2026-12-17 with `-Demos chats,research -PopOuts 2` and `-Demos all -PopOuts 0`.
The 0.3 additions (provider seam, Codex and DeepSeek readers, config file and layout state,
notifier, tray, research pills) cost no idle memory.

| Scenario | Private working set | Working set | Private bytes | CPU |
|---|---|---|---|---|
| Idle, 60 s after start | **47.9 MB** | 105.7 MB | 101.2 MB | 0.05% |
| While the three chats play, two popped out | **51.5 MB** (peak 51.6) | 109.4 MB | 118.9 MB | 9.9% |
| After the chats | **51.4 MB** | 109.3 MB | 118.8 MB | 0.16% |
| While the research demo plays | **51.5 MB** (peak 51.8) | 109.3 MB | 117.8 MB | 2.8% |
| After the research demo | **51.5 MB** | 109.3 MB | 116.2 MB | 0.00% |
| While every demo plays (`all`) | **59.0 MB** (peak 59.0) | 109.0 MB | 131.2 MB | 6.7% |
| After every demo | **59.0 MB** | 109.3 MB | 128.6 MB | 0.16% |

Both budgets hold. CPU while chats play fell from 16% to about 10%.

The after-activity CPU needs care to read. `Get-Process` charges CPU time in 15.6 ms ticks, so a
single short frame a second reads as anything from 0% to 1.6% depending on where it lands. Up to
0.3 the status bar's events-per-second sparkline asked for a frame every second for a full minute
after the last event (0.2 had it too: the same ~100 Mcycles per 10 s, by
`QueryProcessCycleTime`). It now ticks only while events arrive, plus one last frame. After
activity the UI thread draws nothing: under 1 Mcycle per 10 s. The 0.00-0.16% left comes from two
background threads that use the same few cycles at idle. A kittest regression test
(`quiet_after_chats_and_research_wants_no_frames`) plays the chats and research demos with two
pop-outs and fails if the app keeps waking afterwards.

### 0.3.1: Codex history, panel pop-outs

Same machine and method, GlassBox 0.3.1 (release build, hidden desktop, own endpoint and data
folder), measured 2026-12-18 with `-Demos chats,research -PopOuts 2` and `-Demos all -PopOuts 0`.

| Scenario | Private working set | Working set | Private bytes | CPU |
|---|---|---|---|---|
| Idle, 60 s after start | **47.8 MB** | 104.7 MB | 99.2 MB | 0.00% |
| While the three chats play, two popped out | **51.0 MB** (peak 51.8) | 108.0 MB | 114.6 MB | 8.4% |
| After the chats | **50.9 MB** | 107.9 MB | 114.4 MB | 0.00% |
| While the research demo plays | **51.0 MB** (peak 51.2) | 108.0 MB | 114.7 MB | 3.4% |
| After the research demo | **51.0 MB** | 108.0 MB | 114.7 MB | 0.00% |
| While every demo plays (`all`) | **59.0 MB** (peak 59.2) | 109.1 MB | 133.3 MB | 6.4% |
| After every demo | **57.7 MB** | 108.1 MB | 132.7 MB | 0.00% |

Both budgets hold, and nothing grew from 0.3.0: the Codex history readers, the provider settings
and the panel pop-out machinery cost no idle memory. Every quiet phase read 0.00% CPU (0.3.0: up
to 0.16%, within the tick noise described above).

### 0.4: the looks

Same machine, release build of the 0.4.0 work in progress, hidden desktop, own endpoint and data
folder, one copy at a time, OpenGL, measured 2026-12-23. "Peak" is the highest private working set
while every demo plays (`--scenario all --speed 2`), "after" is 40 s later. Default 1280×760
window at 100% display scaling.

| Look | Idle | Peak | After | CPU after |
|---|---|---|---|---|
| Panels | **48.7 MB** | 59.6 MB | 59.6 MB | 0.00% |
| Field Recorder | **48.6 MB** | 72.5 MB | 69.8 MB | 0.00% |
| Little Town | **48.9 MB** | 68.6 MB | 66.8 MB | 0.00% |
| Metro | **48.7 MB** | 59.5 MB | 58.7 MB | 0.16% |
| Aquarium | **48.7 MB** | 74.0 MB | 74.0 MB | 0.00% |
| Departures | **48.5 MB** | 71.2 MB | 61.1 MB | 0.00% |
| Stained Glass | **48.5 MB** | 80.1 MB | 78.4 MB | 0.16% |
| Loud Poster | **48.6 MB** | 93.9 MB | 66.0 MB | 0.16% |
| Sheet Music | **48.7 MB** | 67.1 MB | 65.8 MB | 0.16% |

- **Idle is before any chat.** With a chat shown, a look holds about what "after" says.
- **A larger window costs little.** Maximised on a 1920×1080 screen at 160% zoom, the highest peak
  was 95.3 MB (Loud Poster); Stained Glass reached 89.6 MB.
- **The HUD:** 44.8 MB idle; peak 46.7 MB for the plain HUD, 51.8 MB Loud Poster, 56.6 MB Little
  Town, 60.1 MB Stained Glass.
- **The graphics driver sometimes holds about 50 MB more.** Some runs of the same program, the
  plain panels included, read about 50 MB higher from the start or from the first large picture on
  (panels idle at 100 MB; Little Town, Aquarium and Stained Glass peaking at 121 to 127 MB).
  It comes and goes between runs with nothing changed, seen mostly with several copies open. Added
  to the highest peak above it makes about 145 MB, still inside the 160 MB budget.
- **With pictures from Blender** (2026-12-31: two demos and eight 1.4 MB renders): 60 MB with the
  panels, 60 to 73 MB with a look, and 131 MB in the one run (Stained Glass) that held the driver's
  50 MB.
- **Trying every look in one sitting costs more.** Going three times through all eight levelled off
  at 134 to 150 MB, and going back to the panels gave little of it back until a restart; 65 MB
  staying on the panels. In a maximised window with three long chats open the same tour read 165 to
  181 MB, over the budget.

### Graphics backend and memory

| Backend (Windows) | Private working set, idle | Working set, idle |
|---|---|---|
| OpenGL (default: `Auto` / `--graphics gl`) | **44.5 MB** | 91.1 MB |
| Direct3D 12, all adapters (`--graphics native`) | 314.8 MB | 390.5 MB |
| Direct3D 12, rendering on the NVIDIA adapter | 156.5 MB | not measured |
| Vulkan (`WGPU_BACKEND=vulkan`), low-power preference | 256.5 MB | not measured |
| Vulkan (`WGPU_BACKEND=vulkan`), high-performance preference | 113.7 MB | not measured |

Why the difference: Direct3D 12 adapter enumeration loads the user-mode driver stack of every GPU
in the machine, whichever one ends up rendering. On this hybrid machine the D3D12 process held
`nvgpucomp64` (110 MB), `nvwgf2umx` (89 MB), `igc-default64` (81 MB) and `igd12um64xeh` (61 MB).
OpenGL loads only the driver of the GPU that drives the window, so `Auto` uses OpenGL on Windows.

The cost of OpenGL on Windows is HUD transparency: the swapchain is opaque, so HUD mode fades the
whole window with a Win32 layered window (`SetLayeredWindowAttributes`, one alpha for the whole
window, floored at 35%) instead of per-pixel transparency. This is a wgpu limit, not a setting:
wgpu 30's OpenGL backend reports only an opaque composite alpha mode (its WGL pixel format has no
alpha channel), and on Windows only Direct3D 12 presenting through DirectComposition
(`DxgiFromVisual`, which GlassBox selects for `native`) offers a premultiplied one. Vulkan on
Windows costs as much memory as Direct3D 12 (see the table above). `--graphics native` (or the
**Graphics API (next start)** setting) switches back to Direct3D 12 with per-pixel transparency. On
macOS `Auto` is Metal; on Linux `Auto` is wgpu's default choice (Vulkan, falling back to OpenGL).
`WGPU_BACKEND` and `WGPU_POWER_PREF` override the setting.

### Producers, viewport and binaries

| Measurement | Result |
|---|---|
| Hook invocation (wall time, incl. process start) | ~10 ms |
| 3D viewport with 100,000 boxes | one ~12 ms frame to upload the instances, then ~0.1 ms CPU and ~1 ms GPU per frame |
| Idle CPU (app) | ~0 |

| Release binary (Windows x64) | 0.4.0 (in progress) | 0.3.1 | 0.1.0 |
|---|---|---|---|
| `glassbox-app` | 35.1 MB | 18.3 MB | 12.43 MB |
| `glassbox` (CLI) | 2.8 MB | 2.2 MB | 1.53 MB |
| `glassbox-mcp` | 1.1 MB | 797 KB | 763 KB |
| `glassbox-proxy` | 0.6 MB | 459 KB | 448 KB |
| `glassbox-hook` | 0.6 MB | 527 KB | 288 KB |

The looks account for most of the app's growth: about 4.5 MB is their fonts and preview pictures,
the rest mostly code (the looks and the SVG renderer that draws their pictures). Building the looks
for size instead of speed saved only 1.2 MB, so they are built for speed.

### Not measured yet

- macOS and Linux on real machines (the [RAM workflow](../.github/workflows/ram.yml) measures
  them on CI runners; see [Linux](#linux)). On Linux, `Auto` lets wgpu enumerate every Vulkan
  adapter, which cost 256 MB idle on a hybrid Windows laptop; if it does the same on Linux,
  `--graphics gl` is the way out.
- The Direct3D 12 single-adapter and Vulkan rows above are from before the current UI.
