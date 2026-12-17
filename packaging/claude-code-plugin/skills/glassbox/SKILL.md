---
name: glassbox
description: Show this chat in the GlassBox app, a live window of what Claude is doing. Type /glassbox on to start showing this chat, /glassbox off to stop.
argument-hint: "on | off"
disable-model-invocation: true
---

<!-- Managed by GlassBox: `glassbox install` (or the GlassBox plugin) keeps this file up to date and `glassbox uninstall` removes it. Edits are overwritten. -->

glassbox-chat: $ARGUMENTS session=${CLAUDE_SESSION_ID}

GlassBox already handled this command outside the conversation. There is nothing for you to do.

Reply with exactly one short line, then stop:

- If the word after `glassbox-chat:` above is `on`, or there is none, reply: GlassBox is now showing this chat.
- If it is `off`, reply: GlassBox stopped showing this chat.
- If it is anything else, reply: Use /glassbox on or /glassbox off.

Do not call any tools, run commands, read files or explain GlassBox. Do not continue any earlier task in this reply.
