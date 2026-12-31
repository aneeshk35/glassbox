# Configuration files

GlassBox keeps three files in its data folder:

| File | What it holds | Who writes it |
|---|---|---|
| `config.toml` | Your preferences, commented | You, or the app (Settings) |
| `state.json` | The remembered layout: tile and panel sizes, docks, chip order, window positions | The app only |
| `watched-chats.json` | The chats turned on, with their provider, nickname and pin | The app only |

The data folder is `%LOCALAPPDATA%\GlassBox\GlassBox\data` on Windows,
`~/Library/Application Support/dev.GlassBox.GlassBox` on macOS and
`${XDG_DATA_HOME:-~/.local/share}/glassbox` on Linux. `GLASSBOX_DATA_DIR` overrides it.

Opt-in site icons are cached in a `favicons` folder next to these files (see
[`[research]`](#research)).

## config.toml

The app writes the file on its first start, with every key at its default and a comment where a
value needs one. You can edit it while GlassBox runs: the app reads it again when its window
gains focus (and at most once a second while it is awake for another reason). Nothing polls the
file at idle.

How the file is read and written:

- **Lenient reading.** A file over 256 KB, or one that is not TOML, is ignored (the app keeps
  running on what it had). In a good file, a value of the wrong type or an unknown word keeps
  its default on its own, with a line in the log. Unknown keys are ignored. Numbers outside
  their range are clamped.
- **Edits in place.** When you change something in Settings, only that value is rewritten, with
  its comment. Your other lines, comments and unknown keys stay as you left them. Edits you made
  in the file since the app last read it are merged, not overwritten. Writes are atomic. While
  the file does not parse (say, half-edited), the app does not write it; your Settings changes
  are written once it parses again.
- **Migration.** On the first 0.3 start, a 0.2 `settings.json` becomes `config.toml` and is kept
  as `settings.json.v2-backup`. One value is not carried over: 0.2's `alert_done` only flashed
  the taskbar, while `[notifications] done` also raises an OS notification, so it starts off
  (`false`) after the upgrade.

Every key, with its default:

### Top level

| Key | Default | Meaning |
|---|---|---|
| `version` | `3` | The file's schema version. Leave it as is. |

### `[appearance]`

| Key | Default | Meaning |
|---|---|---|
| `theme` | `"system"` | `system` follows the OS light or dark setting; `dark`; `light`. |
| `accent` | `"#E8833A"` | Accent colour (`#RRGGBB`). |
| `background_tint` | `"#0E1116"` | Window background tint (`#RRGGBB`). |
| `translucency` | `0.0` | Read and kept, but not supported yet: the window stays solid. |
| `zen` | `false` | Zen mode: no 3D scene anywhere (it is not created at all). Ctrl+Shift+Z (Cmd+Shift+Z on macOS) toggles it. |
| `ui_scale` | `1.0` | UI zoom, 0.9 to 1.6. |
| `reduce_motion` | `"auto"` | `auto` follows the OS animation setting; `on`; `off`. |
| `density` | `"comfortable"` | Row density: `comfortable` or `compact`. |
| `look` | `"panels"` | How chats are shown: `panels`, or a look: `deck`, `town`, `metro`, `tank`, `flaps`, `window`, `poster` or `score`. See [`[looks]`](#looks). |
| `look_hud` | `true` | The HUD wears the look too; `false` keeps the capsule. |
| `look_hud_size` | `"normal"` | The HUD's size while it wears a look: `line` (460 x 60), `normal` (460 x 150) or `large` (520 x 300). |
| `extra_numbers` | `false` | The agents, tools and files counters in the header, and the event rate in the status bar. |

### `[appearance.state_colors]`

The colours of a chat's state on chips, tiles and the HUD (`#RRGGBB`).

| Key | Default |
|---|---|
| `working` | `"#E8A33A"` |
| `needs_you` | `"#F2C94C"` |
| `failed` | `"#EB5757"` |
| `done` | `"#3DBA7A"` |

### `[chats]`

| Key | Default | Meaning |
|---|---|---|
| `show` | `"turned_on"` | `turned_on`: only chats turned on with `/glassbox on` (or `$glassbox on`). `every`: every Claude Code chat, as in 0.1. |
| `auto_watch_new` | `false` | Turn on every new chat by itself. The tray's Auto-watch checkbox mirrors it. |
| `order` | `"manual"` | Chip and tile order. `manual`: chats stay in the order you turned them on; drag to reorder. `recent`: most recently active first. |

### `[providers]`

Which agents GlassBox listens to. The events of an agent turned off here are dropped as they
arrive. Settings > Agents has a switch for Claude Code and Codex, and Settings > Advanced > More
agents for the others, written here and applied at once.

| Key | Default | Meaning |
|---|---|---|
| `claude_code` | `true` | Claude Code (on Anthropic's API or another backend such as DeepSeek). |
| `codex` | `true` | Codex CLI and desktop app. Off, the strip's **+** menu also lists no recent Codex chats from disk. |
| `deepseek_harness` | `false` | DeepSeek Harness (`dsh`). Experimental. |
| `codewhale` | `false` | Codewhale (formerly DeepSeek-TUI). Behind this flag in 0.3. |

### `[notifications]`

| Key | Default | Meaning |
|---|---|---|
| `needs_you` | `true` | Alert when a chat needs you (a permission prompt or a question). |
| `done` | `false` | Alert when a long turn finishes (see `done_after_s`). |
| `native` | `true` | `needs_you` and `done` alerts also raise an OS notification (Windows toast, Linux D-Bus; none on macOS in 0.3). |
| `chime` | `"subtle"` | The sound of `needs_you` and `done` alerts: `off`, `subtle` or `system`. Windows: `subtle` is GlassBox's own soft two-tone chime, `system` the system notification sound. macOS: built-in system sounds, "Tink" for `subtle` and "Glass" for `system`. Linux: GlassBox has no sound of its own; the notification asks the notification server for its "new message" sound (`subtle` and `system` sound the same), so there is no sound with `native = false`. Older `true`/`false` values still load. |
| `respect_do_not_disturb` | `true` | No notifications or sounds while Windows' Do Not Disturb or Focus is on (also presentations and full-screen apps). **Windows only in 0.3:** GlassBox does not read the system's setting on macOS or Linux. On macOS its alert sounds still play. On Linux the only sound is the notification's own, so the notification server decides (GNOME and KDE silence notifications under their Do Not Disturb). |
| `failed` | `false` | Alert when a turn ends in an error: inside GlassBox only (the window edge glows and, on Windows, the taskbar flashes). No OS notification and no chime. |
| `done_after_s` | `60` | A turn counts as long, for `done`, when it ran at least this many seconds (0 to 3600). |
| `do_not_disturb` | `false` | GlassBox's own switch: no alerts at all. |

Alerts never take focus. Without native notifications they glow the window edge and, on
Windows, flash the taskbar.

### `[research]`

| Key | Default | Meaning |
|---|---|---|
| `site_icons` | `false` | Show the icon (favicon) of each site the agent opened in the Research panel. See below. |
| `friendly_errors` | `true` | Name failed searches and page reads in plain English. See below. |

**`friendly_errors`.** A failed card says what went wrong in a word or two, and the exact error
moves to the card's hover and its details (click the card to keep them open):

| Raw failure | Shown as |
|---|---|
| 401, 403, 402, 451, a login, paywall, robots.txt or bot check, a blocked domain | Blocked |
| 404, 410 | Not found |
| 408, a timeout | Timed out |
| 429, a quota | Rate limited |
| 5xx | Site error |
| DNS, refused or reset connection, certificate or TLS error | Couldn't reach |
| 3xx, too many redirects, a redirect to another host | Redirected |
| anything else | Failed |

With it on, a page read's status line ("200 · 34 KB") also moves to the hover and the details,
and the Activity feed's chip of a failed search or page read shows the same name ("Not found"
in place of "404", "Couldn't reach" in place of "failed"), with the raw error on its hover.
Set it to `false` to see the raw errors and status lines on the cards, as in 0.2.

**`site_icons`.** Off by default, because fetching an icon means GlassBox contacts the site.
Turned on, GlassBox asks each site the agent opened (a page it read or visited) for
`https://<site>/favicon.ico`:

- Only sites the agent opened. A search result it listed but never opened is not contacted;
  its pill keeps the letter badge unless another page of that site was opened.
- Only sites on screen, each once per run, on a short-lived background thread. Never at idle,
  never on the UI thread.
- Two checks keep the request off your local network. The name: public host names only (never
  an IP address, `localhost`, or a local or internal suffix such as `.local`, `.lan`,
  `.internal`, `.corp`, `.intranet`, `.localdomain` or `.home.arpa`). The address: GlassBox
  resolves the name first and skips it if any address is loopback, private, link-local, shared
  (CGNAT), unique-local, multicast or reserved for documentation. Redirects are followed by
  GlassBox itself (at most 3, `https` only, port 443), and each one gets both checks. One gap
  remains: WinHTTP looks the name up again to connect, so a DNS server that answers with a
  public address for the check and a local one for the connection (DNS rebinding) is not
  caught. A name that does not resolve from this computer (behind a proxy that does the
  lookups, say) gets no icon.
- At most 16 KB per icon, about 3 seconds per site (redirects included), no cookies, no
  credentials.
- Turning the setting off stops fetching right away: sites still waiting are dropped, and a
  fetch already under way stops after the site it is on.
- PNG and ICO only; anything else keeps the letter badge.
- Cached in the `favicons` folder of the data folder: at most 200 icons, the least recently
  used removed first. A site without a usable icon is remembered as such; a site that could not
  be reached is tried again on the next run. Delete the folder to clear the cache.
- **Windows only in 0.3** (it uses WinHTTP, part of Windows). On macOS and Linux the setting has
  no effect and sites keep their letter badges.

### `[privacy]`

| Key | Default | Meaning |
|---|---|---|
| `redact_secrets` | `true` | Mask secrets in everything GlassBox shows: the Activity feed, the terminal and code panels, the Research panel, chat titles, replays and the HUD. Settings > Privacy has the same switch. |

**What is masked.** API keys and tokens of well-known shapes (Anthropic `sk-ant-`, OpenAI `sk-`,
GitHub `ghp_`/`gho_`/`github_pat_`, GitLab `glpat-`, AWS `AKIA`, Slack `xox.-`, Google `AIza`,
Stripe `sk_live_`, npm, Hugging Face, JWTs), `Bearer` and `Basic` credentials, the body of PEM
private keys, passwords in URLs (`postgres://user:•••@host`), the value of a `KEY=VALUE` or
`key: value` pair whose key looks secret (`TOKEN`, `SECRET`, `PASSWORD`, `PASSWD`, `API_KEY`,
`PRIVATE_KEY`, `ACCESS_KEY`, `CREDENTIAL`...) when the value looks like one (see below), and every
value of a file named `.env`, `.env.*` or `*.env` when it is written, edited, read or printed
(`cat .env`); in what a write or an edit puts in such a file, a line that is no `KEY=VALUE` entry
(a bare value) is masked whole. A masked value keeps its well-known prefix where it has one
(`ghp_•••`), so you can still tell what it was.

For a pair with a secret-looking key, a value that reads as code is never masked: a variable
reference (`$DB_PASSWORD`, `${{ secrets.TOKEN }}`), a literal (`true`, a number), a call or an
index (`next_token()`, `os.environ["API_KEY"]`). Otherwise:

* an upper-case key set with a tight `=` (no space around it) has its value masked whatever it
  is: `API_KEY=abc`, `+DB_PASSWORD=abc` in a diff, `--from-literal=DB_PASSWORD=abc`,
  `set "API_KEY=abc"`, `NODE_ENV=prod DB_PASSWORD=a.b`. Away from a line's start, `export`,
  another variable's assignment or a `--flag=`, a code path (`API_KEY=cfg.key`) or a member key
  (`cfg.API_KEY=`, `self->TOKEN=`) is left alone; a dotted token with a random-looking part
  (`SG.<id>.<key>`) is no code path. A keyword argument set to a variable name with no digit
  (`f(SECRET_KEY=secret_key)`) is code and left alone too;
* a spaced `KEY = value` with an upper-case key has it masked when it starts its line (and is no
  code path such as `settings.API_KEY`); in code (`const API_KEY = token`) only as below;
* an upper-case `KEY: value` that starts its line with nothing after the value but a comment
  (`POSTGRES_PASSWORD: supersecret` in a compose file, a Kubernetes secret or a workflow's
  `env:`) has it masked whatever it is, as does a variable set with Windows' `setx KEY value` or
  `[Environment]::SetEnvironmentVariable("KEY", "value")`;
* any other pair (a lower-case key, `key: value`) has it masked when it looks random: a digit
  and a letter, three kinds of character, or, quoted, 16 characters or more. A quoted value set
  with `=` to an upper-case key is masked whatever it is (`const API_KEY = "abc"`).

Masking happens once, as each event arrives (on the ingest thread, never per frame), so the
secrets are not kept in memory either. Turning the setting off applies to new activity only:
what was masked stays masked. It is a heuristic: a secret with no telling shape or key (a bare
password typed into a prompt) is not found, and code that only names a secret
(`token = next_token()`, `password: &str`, `API_KEY = settings.API_KEY`) is left as it is.

### `[looks]`

Options of each [look](USAGE.md#looks), in a table of its own. Only what you changed is written; a
missing or wrong value means the default. For example:

```toml
[looks.town]
season = "autumn"
motion = "calm"
```

<!-- looks: written by the test `the_docs_list_every_look_option` -->

**Every look:**

| Key | Values | Meaning |
|---|---|---|
| `motion` | `"full"` (default), `"calm"`, `"still"` | **Motion.** Calm keeps only the moves that show something happened. Still shows none. |
| `scope` | `"task"` (default), `"chat"` | **Shows.** The task being worked on, or everything since the chat began. |
| `text` | `"normal"` (default), `"large"`, `"small"` | **Small text.** The size of labels and code. The big words keep theirs. |
| `legend` | `true` (default), `false` | **Explain the picture.** A short key that says what the colours and shapes mean. |

**Field Recorder** (`[looks.deck]`):

| Key | Values | Meaning |
|---|---|---|
| `body` | `"aluminium"` (default), `"black"`, `"cream"`, `"red"` | **Recorder.** The colour of the recorder's case. |
| `desk` | `"green"` (default), `"walnut"`, `"slate"`, `"plain"` | **Desk.** What the recorder lies on. |
| `screen` | `"job"` (default), `"amber"`, `"green"` | **Screen.** A colour for every job, or one glowing colour as on an old display. |
| `worker` | `true` (default), `false` | **Little worker.** A small box-headed worker acts out each job; without it code and output get more room. |
| `reels` | `true` (default), `false` | **Turning reels.** The reels of the cassette turn while the agent works. |
| `paper` | `true` (default), `false` | **Paper strip.** The printed list of steps; without it the screen is wider. |

**Little Town** (`[looks.town]`):

| Key | Values | Meaning |
|---|---|---|
| `season` | `"summer"` (default), `"autumn"`, `"snow"`, `"candy"` | **Season.** The colours of the land, the trees and the roofs. |
| `sky` | `"follow"` (default), `"day"`, `"night"` | **Time of day.** The day goes by as the task does and night falls when it is done, or it stays day or night. |
| `camera` | `"still"` (default), `"drift"`, `"close"` | **Camera.** Stand still, drift slowly while the agent works, or stay close to the builder. |
| `water` | `"waves"` (default), `"calm"` | **Water.** Small moving waves, or a calm sea that mirrors the town. |
| `signs` | `"all"` (default), `"work"`, `"none"` | **Signs on houses.** File names on every house, only where someone works, or none. |
| `quality` | `"sharp"` (default), `"light"` | **Picture.** Sharp looks best. Light uses fewer pixels and no mirror in the water, for small graphics chips. |

**Metro** (`[looks.metro]`):

| Key | Values | Meaning |
|---|---|---|
| `map` | `"paper"` (default), `"night"`, `"cream"` | **Map paper.** The paper the map is printed on. |
| `line` | a colour as `"#rrggbb"`; default: the look's own | **Main line.** The colour of the main agent's line. Red turns plum, because red is kept for when you are needed. |
| `sign` | `"blue"` (default), `"black"`, `"green"` | **Station sign.** The enamel of the sign that says what happens now. |
| `route` | `"angular"` (default), `"flowing"` | **Route.** Straight lines with crisp bends, or long sweeping curves. |
| `names` | `"all"` (default), `"important"`, `"none"` | **Station names.** Important ones are edits, commands, failures and where the train is. Point at a station to read any name. |
| `river` | `true` (default), `false` | **River and parks.** A river with a ferry, and parks, behind the lines. |

**Aquarium** (`[looks.tank]`):

| Key | Values | Meaning |
|---|---|---|
| `water` | `"blue"` (default), `"deep"`, `"green"`, `"night"` | **Water.** The colour of the water and the light in it. |
| `fish` | `"orange"` (default), `"koi"`, `"tang"` | **Big fish.** The fish that is the agent. |
| `lid` | `"white"` (default), `"wood"`, `"black"` | **Lid and cabinet.** What the tank is made of. Black also makes the lists and the code dark. |
| `rays` | `true` (default), `false` | **Light rays.** Shafts of sunlight falling through the water. |
| `bubbles` | `true` (default), `false` | **Bubbles.** Air rising from the sand and from the chest. |
| `tags` | `true` (default), `false` | **Name tags.** Names on every coral and helper. Off, only the files being worked on are named. |
| `quality` | `"sharp"` (default), `"light"` | **Picture.** Light uses less of the graphics chip and its memory; the water looks a little softer. |

**Departures** (`[looks.flaps]`):

| Key | Values | Meaning |
|---|---|---|
| `board` | `"black"` (default), `"navy"`, `"cream"` | **Board.** The colour of the flaps. |
| `frame` | `"brass"` (default), `"steel"`, `"iron"` | **Frame.** The metal around the board, the clock and the poster. |
| `speed` | `50` to `200`, default `100` | **Flap speed.** How fast the flaps turn. |
| `rows` | `8` to `20`, default `14` | **Rows on the board.** The most it shows at once. A short task gets fewer rows with bigger letters. |
| `times` | `"start"` (default), `"took"` | **Times.** When each step began, counted from the start, or how long it took. |
| `trains` | `true` (default), `false` | **Trains.** Helpers arrive as trains with their work on the side. |
| `hall` | `true` (default), `false` | **Station hall.** The hall with its big window; off leaves a plain wall. |

**Stained Glass** (`[looks.window]`):

| Key | Values | Meaning |
|---|---|---|
| `picture` | `"ship"` (default), `"rose"` | **Picture.** What the glass shows: a ship under the moon, or a rose window of petals and rings. |
| `glass` | `"classic"` (default), `"rose"`, `"winter"`, `"harvest"` | **Glass.** The colours of the glass. Each kind of step keeps a colour of its own. |
| `stone` | `"warm"` (default), `"pale"`, `"dark"` | **Stone.** The wall around the window. |
| `floor_light` | `true` (default), `false` | **Light on the floor.** The glass throws its colours on the floor and the wall beside it. |
| `names` | `true` (default), `false` | **Names on the glass.** Writes the latest file or command on each part of the picture. |
| `glow` | `40` to `160`, default `100` | **Glow.** How strongly the light spills from the glass. |

**Loud Poster** (`[looks.poster]`):

| Key | Values | Meaning |
|---|---|---|
| `inks` | `"yellow"` (default), `"pink"`, `"blue"`, `"paper"` | **Inks.** The colours the posters are printed in. Red stays for "Needs you" in all of them. |
| `slam` | `"hard"` (default), `"soft"`, `"none"` | **How posters land.** Slam them onto the wall, slide them on gently, or just change them. |
| `letters` | `"cut"` (default), `"plain"` | **Big letters.** Cut out by hand with scissors, or printed in a plain bold face. |
| `tilt` | `0` to `100`, default `100` | **Tilt.** How steep the big words run. At 0 everything is level. |
| `dots` | `true` (default), `false` | **Printed dots.** The dots of cheap print in the colours and letters. Off leaves plain, flat colour. |
| `stickers` | `true` (default), `false` | **Helper stickers.** Helpers show up as stickers with a face, their name and what they do. |

**Sheet Music** (`[looks.score]`):

| Key | Values | Meaning |
|---|---|---|
| `paper` | `"cold"` (default), `"ivory"`, `"night"` | **Paper.** The sheet the music is printed on. Night blue has silver ink. |
| `ink` | a colour as `"#rrggbb"`; default: the look's own | **Ink.** The colour of the notes and words. The red for "needs you" stays as it is. |
| `stave` | `"sweep"` (default), `"straight"` | **Stave.** Whether the music sweeps up across the page or runs straight. |
| `words` | `"upright"` (default), `"italic"` | **Big word.** Whether the biggest word stands upright or leans. |
| `labels` | `"all"` (default), `"important"`, `"none"` | **Words at the notes.** Name every step, only edits, tests and failures, or none. |
| `column` | `true` (default), `false` | **Files and code.** Show the files and the code or output beside the music. |

<!-- /looks -->

### `[layout]`

| Key | Default | Meaning |
|---|---|---|
| `restore_last` | `true` | On start, restore the remembered layout and window positions from `state.json`. |
| `lock` | `false` | Panels keep their place: no automatic tab switching or relayout. |
| `inspector_width` | `400.0` | Width of the inspector docked at the right, in points (360 to 480). |

### `[hotkeys]`

Keyboard shortcuts for the window toggles. Each one is modifiers and a key joined by `+`, in any
order and case: modifiers `Ctrl`, `Alt` (or `Option`), `Shift`, `Cmd` (or `Win`, `Super`); keys
`A` to `Z`, `0` to `9`, `F1` to `F12`. A shortcut needs Ctrl, Alt or Cmd. `"off"` (or `""`) turns
one off. A value GlassBox cannot read keeps its default, with a log line. Settings > Advanced > Shortcuts
has the switches; edits to the file apply while GlassBox runs.

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Register the shortcuts system-wide, so they work while another app has focus. `false`: they work only while GlassBox has focus. |
| `toggle_hud` | `"Ctrl+Alt+Shift+H"` | Enter or leave HUD mode. With HUD click-through on, it is the only way back. |
| `toggle_pin` | `"Ctrl+Alt+Shift+G"` | Keep the window on top, or stop. |
| `open_preview` | `"Ctrl+Alt+Shift+P"` | Open the live preview in the browser. |
| `clear_session` | `"Ctrl+Alt+Shift+R"` | Clear the session (asks first). |

The defaults include Shift because Windows sends AltGr as Ctrl+Alt: a system-wide
`Ctrl+Alt+G` would also catch AltGr+G, which types `]` on Czech, Slovak, Croatian and Hungarian
layouts. On macOS, Alt is the Option key. With `enabled = false`, and on a Wayland session
(which has no global hotkeys), the shortcuts work only while GlassBox has focus, except those with
`Win`/`Super` on Windows and Linux: GlassBox's window cannot see that key there, so they work
system-wide or not at all. A shortcut another app already owns never reaches GlassBox, focused or
not, and the same keys set for two actions work only for the first. Settings > Advanced > Shortcuts marks
each of these ("taken by another app", "duplicate of toggle_hud: does nothing", "does nothing:
Win works only system-wide"), and the status bar says so when it happens.

### `[advanced]`

The 0.2 settings that have no better home.

| Key | Default | Meaning |
|---|---|---|
| `quality` | `"medium"` | 3D scene quality: `low`, `medium` or `high`. |
| `graphics` | `"auto"` | Graphics API at the next start: `auto`, `open_gl` or `native` (`gl` and `opengl` are read as `open_gl`). Auto is OpenGL on Windows, Metal on macOS and wgpu's default (Vulkan, falling back to OpenGL) on Linux. See [USAGE.md](USAGE.md#settings-and-graphics-backend). |
| `pinned` | `false` | Keep the window above other windows (not available on Wayland). |
| `start_in_hud` | `false` | Start in HUD mode. |
| `hud_opacity` | `0.55` | The HUD's resting opacity, 0.35 to 1. |
| `hud_corner` | `"top_right"` | Where the HUD docks: `top_left`, `top_right`, `bottom_left`, `bottom_right`. |
| `hud_click_through` | `false` | The HUD lets clicks through to the windows below. Applies only while `hotkeys.toggle_hud` works system-wide (never on Wayland), since it is then the only way back to a clickable window. |
| `hud_expanded_on_hover` | `true` | The HUD capsule opens into a card while the pointer rests on it. |
| `usage_receiver` | `false` | Run the OTLP usage receiver on `127.0.0.1:4318`. |
| `read_files_from_disk` | `true` | After an edit, read the file (up to 2 MiB) to show it in full. |
| `follow_newest_file` | `true` | The code panel follows the newest changed file. |
| `seen_first_event` | `false` | Set by GlassBox once a real event arrived (onboarding is done). |
| `zoom_hint_shown` | `false` | Set by GlassBox once it offered the zoom hint on a very wide screen. |

## state.json

The app writes this file; you do not need to edit it. The layout in it is restored on start
only when `[layout] restore_last = true`; Settings > Advanced > Panels > **Reset layout** returns tiles,
panels and windows to the automatic layout.

- Written about 2 seconds after a change (never once per frame) and at exit, atomically.
- Read leniently: a missing, corrupt or oversized (over 256 KB) file is an empty state; an entry
  that does not fit is dropped on its own; numbers are clamped.
- Bounded: 64 tiles, 64 chips in the order, 16 panels, 6 pop-outs reopened, 50 remembered
  pop-out positions.

```json
{
  "version": 1,
  "overview": {
    "tiles": [{ "chat": "<chat id>", "size": "m" }],
    "dense": false
  },
  "panels": {
    "research": { "size": "l", "dock": { "tab_with": "scene" } },
    "activity": { "size": "m", "dock": { "left": 0.24 } },
    "code": { "size": "m", "dock": "popped_out", "from": { "right": 0.25 },
              "window": { "pos_px": [1500, 90], "size_pt": [640, 560] } }
  },
  "strip": { "order": ["<chat id>", "<chat id>"] },
  "windows": {
    "main": { "pos_px": [120, 80], "size_pt": [1280, 760], "scale": 1.25, "maximized": false },
    "popouts": [{ "chat": "<chat id>", "pos_px": [1500, 90], "size_pt": [560, 720], "pinned": true }],
    "remembered": []
  }
}
```

| Field | Meaning |
|---|---|
| `version` | Schema version (1). |
| `overview.tiles` | Overview tiles in order: the chat, its size (`s`, `m`, `l` for 1×1, 2×1, 2×2 cells), and `unplaced: true` when only its size was chosen (it then follows the chip order). |
| `overview.dense` | Dense packing. |
| `panels.<name>` | A panel's size (`s` collapses it to its header bar, `m` is the default, `l` takes the bigger share) and its dock: `{"tab_with": "<panel>"}`, `{"left": f}`, `{"right": f}`, `{"bottom": f}` (a fraction of the window), or `"popped_out"` (in a window of its own). No dock: the automatic layout places it. A panel popped out also has `from`, the dock it goes back to when its window closes (none: the automatic layout). `window` is where its window was last (`pos_px` outer position in physical pixels, `size_pt` inner size in points), kept for the next time it pops out. 0.3.0 reads `"popped_out"` as no dock. |
| `strip.order` | Chat ids in chip order. |
| `windows.main` | The main window: outer position in physical pixels, inner size in points, the scale it was saved at, maximized. Restored on the monitor it was on, or moved onto one that is still there. |
| `windows.popouts` | The pop-outs open at exit, reopened when their chats show up. |
| `windows.remembered` | Where each chat's pop-out was last (most recent first), for when it pops out again. |

## watched-chats.json

The chats turned on, kept across restarts (at most 50; a chat is forgotten after 14 days
without activity). Each entry has the chat's id, folder and title, and in 0.3 its `provider`,
`backend` (for example `"DeepSeek"`), `nickname` and `pinned`. Older files without those fields
are read as before.
