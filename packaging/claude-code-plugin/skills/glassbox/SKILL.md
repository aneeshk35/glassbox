---
name: glassbox
description: Show this chat in the GlassBox app, a live window of what Claude is doing. Type /glassbox on to start showing this chat, /glassbox off to stop.
argument-hint: "on | off"
disable-model-invocation: true
---

<!-- Managed by GlassBox: `glassbox install` (or the GlassBox plugin) keeps this file up to date and `glassbox uninstall` removes it. Edits are overwritten. -->

glassbox-chat: $ARGUMENTS session=${CLAUDE_SESSION_ID}

GlassBox handles this command outside the conversation. There is nothing for you to do but answer.

GlassBox's hook reports what happened in a note added to this message: a line that starts with `GlassBox:`.

Reply with exactly one short line, then stop:

- If the word after `glassbox-chat:` above is anything other than `on` or `off` (and not empty), reply: Use /glassbox on or /glassbox off.
- Otherwise, if the note is there, reply with that line exactly as it is written, success or error. Never say GlassBox is showing or stopped showing this chat unless the note says so.
- If there is no note, reply: GlassBox did not report back. If its window does not show this chat, run `glassbox doctor` in a terminal (a chat started before GlassBox was installed must be restarted).

Do not call any tools, run commands, read files or explain GlassBox. Do not continue any earlier task in this reply.
