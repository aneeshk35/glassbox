# Agents GlassBox can watch

GlassBox 0.3 shows chats from more than Claude Code. Each agent reaches the app through
`glassbox-hook`, run by the agent's own hooks; some also have a session log GlassBox reads for a
chat's history and research. Every chat is opt-in: GlassBox shows a chat only after you turn it
on in that chat.

| Agent | Set up with | Turn a chat on | History | Status in 0.3 |
|---|---|---|---|---|
| Claude Code | `glassbox install --code` | `/glassbox on` | its transcript | supported |
| Claude Code on DeepSeek's API | same as Claude Code | `/glassbox on` | its transcript | supported, badged "Claude · DeepSeek" |
| Codex (CLI and desktop app) | `glassbox install --codex`, then trust the hooks once in Codex | `$glassbox on` | its session log (rollout) | supported |
| DeepSeek Harness (`dsh`) | `glassbox install --dsh`, then two `dsh` commands | `/glassbox on` | none | experimental |
| Codewhale | `glassbox install --codewhale` | `/glassbox on` | none | behind a flag |

Each chip, tile and pop-out carries a small badge naming the agent ("Claude", "Codex",
"DeepSeek Harness", "Codewhale"), with the backend added when the model runs elsewhere ("Claude ·
DeepSeek"). Turn an agent off entirely with `[providers]` in `config.toml` (see
[CONFIG.md](CONFIG.md#providers)).

`glassbox doctor` checks each agent's setup and says what to do next. `glassbox uninstall` with
the same flag removes exactly what install added. A plain `glassbox uninstall` (what the
uninstall scripts run) removes all of it, DeepSeek Harness and Codewhale included when
GlassBox's files or hook entries are there; nobody else's hooks are touched.

## Codex

```sh
glassbox install --codex
```

Codex is set up only when you ask: a plain `glassbox install` that finds Codex (`$CODEX_HOME`,
default `~/.codex`) only says how, and once GlassBox's Codex hooks are there, a plain install
(an upgrade) keeps them up to date. It:

1. Adds GlassBox's hooks to `$CODEX_HOME/hooks.json`, one per event, each running
   `"<path>/glassbox-hook" --client codex`. Other hooks in the file are left alone. Most events
   run in the background; `UserPromptSubmit` waits for the hook so it can answer the
   `$glassbox` command.
2. Writes the `glassbox` skill to `~/.agents/skills/glassbox/SKILL.md`, so `$glassbox` shows in
   Codex's skill list.

**Trust the hooks once.** Codex asks you to trust new or changed hooks. Open Settings > Hooks in
Codex (or type `/hooks`) and trust GlassBox's. GlassBox never writes that trust itself; doctor
only reads whether you gave it. Re-installing keeps the same hook command, so the trust holds.
If an install changes the hooks (GlassBox moved to another folder, or an upgrade changed a
hook), Codex stops running them until you trust them again: install says so, and `glassbox
doctor` reports them as trusted for an older GlassBox command line rather than not trusted yet
(installing back where it was puts back the hooks Codex trusted). Doctor knows this only of
changes a GlassBox install made: hooks edited by hand still show as trusted while Codex keeps
their old trust recorded, so trust them again in Codex after such an edit.

**Turn a chat on.** In a Codex chat, type:

```text
$glassbox on
```

GlassBox opens (if it is not running) and shows the chat. The hook answers the command and
blocks the prompt, so no model call is made and nothing is added to the conversation.
`$glassbox off` stops showing the chat. If Codex replies "GlassBox could not see this command",
the hooks are not trusted yet: trust them and type `$glassbox on` again.

You can also turn a chat on from GlassBox: the strip's **+** menu lists your recent Codex chats
under "Recent Codex chats": up to 12 of those changed in the past week that GlassBox is not
already showing or listing under "Chats seen", newest first (chats archived in Codex are left
out). They are looked for only when the menu opens, from file names, dates, each session log's
first line (its folder and backend) and the names in Codex's `session_index.jsonl`, never a
prompt or a message; the list is kept for 30 seconds. Picking one works like `$glassbox on`. With `codex = false` under `[providers]` the
menu lists none.

What you see:

- Prompts, shell commands, file changes (Codex's `apply_patch` is read into per-file edits), MCP
  tool calls, web searches and token use.
- The chat's history from its session log (`$CODEX_HOME/sessions/.../rollout-*.jsonl`, and
  `.jsonl.zst` for older ones), read only for chats you turned on.
- Research cards for Codex's hosted web search come from the session log: the hosted search
  fires no hook.
- Shell output appears as hooks report it; the session log does not stream it.
- A chat that runs Codex on DeepSeek is badged from its session log's model provider.
- Subagents the chat spawns (`spawn_agent`) show as its subagent activity, as Claude Code's do:
  their session logs (found by their first line, which names the chat) are merged into its
  history by time and followed live with it. Their task and their messages are not shown as the
  chat's. At most 16 subagent logs per chat (32 followed live in all).

Limits: the log tail runs only for Codex chats you turned on, and reads the log (once a second)
only while such a chat is working; at idle nothing is polled. Whether Codex's IDE extension runs
hooks has not been checked, so it is not covered in 0.3.

## Claude Code on DeepSeek

Claude Code can talk to DeepSeek's Anthropic-compatible API instead of Anthropic's. Set it up as
DeepSeek documents (`ANTHROPIC_BASE_URL=https://api.deepseek.com/anthropic` and DeepSeek's API
key in the environment Claude Code runs in). GlassBox needs nothing more: the same hooks and the
same `/glassbox on` work.

- The hook looks only at the host of `ANTHROPIC_BASE_URL`. When it is `api.deepseek.com`, it
  forwards the backend name "DeepSeek", never the URL, the host or a key. Any other host (a
  proxy or a company gateway in front of Anthropic) adds nothing, so those chats stay plain
  Claude chats. A `deepseek-*` model name also marks the chat.
- The chat is badged "Claude · DeepSeek".
- Cost figures are hidden for it: GlassBox's prices are Anthropic's. Token counts still show.

## DeepSeek Harness (experimental)

DeepSeek Harness (`dsh`) is DeepSeek's own agent, in developer preview. It runs Claude Code
command hooks through its hook bridge plugin, so GlassBox connects to it the same way.

```sh
glassbox install --dsh
```

This writes two files under `$DSH_HOME` (default `~/.dsh`), in a `glassbox` folder:
`hooks.json` (hooks running `glassbox-hook --client dsh`) and `glassbox.patch.yml` (a profile
patch that points the bridge at that file). It then prints the two commands to run yourself;
GlassBox never runs dsh:

```sh
dsh plugin --profile web add @deepseek-ai/dsh-hooks-claude-code
dsh web --patch "<DSH_HOME>/glassbox/glassbox.patch.yml"
```

Then turn the agent on in `config.toml`:

```toml
[providers]
deepseek_harness = true
```

and type `/glassbox on` in a dsh chat. The hook exits with code 2, so dsh drops the prompt
without a model call.

Limits:

- No history: dsh gives no log path and its logs are in a preview format, so a chat starts
  empty when you turn it on.
- dsh sends no session-end event: a chat with no event for 10 minutes is closed.
- dsh runs subagents as sessions of their own. GlassBox shows one under its parent chat only
  when the parent is certain (the one open dsh chat in that folder, or the one open dsh chat);
  otherwise it stays a chat of its own.
- Shell hooks under dsh on Windows have not been checked yet.

`glassbox uninstall --dsh` removes the two files and prints how to remove the bridge plugin.

## Codewhale (behind a flag)

Codewhale is a community-built terminal agent for DeepSeek models (formerly DeepSeek-TUI). Its
hooks pass their context in environment variables; `glassbox-hook --client codewhale` turns them
into the events GlassBox reads.

```sh
glassbox install --codewhale
```

This appends GlassBox's `[[hooks.hooks]]` entries to `~/.codewhale/config.toml`, one per event
(edited in place: your comments and other settings stay). Then turn the agent on:

```toml
[providers]
codewhale = true
```

and type `/glassbox on` in a Codewhale chat (the hook blocks that prompt). There is no history
for Codewhale chats, and the end of a turn is not checked against a real Codewhale session yet.
`glassbox uninstall --codewhale` removes exactly GlassBox's entries.
