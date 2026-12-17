//! Recognising the `/glassbox on|off` chat command in a Claude Code prompt.
//!
//! A user turns GlassBox on for one Claude Code chat by typing `/glassbox on` (or off with
//! `/glassbox off`). The `glassbox` skill that `glassbox install` writes makes Claude answer with
//! one short line; the actual work happens outside the conversation: `glassbox-hook` sees the
//! `UserPromptSubmit` and the app marks the chat watched.
//!
//! [`parse`] accepts every form the prompt is known or expected to take:
//!
//! * the typed line: `/glassbox`, `/glassbox on`, `/glassbox off`, and the plugin's namespaced
//!   `/glassbox:glassbox on` (case-insensitive, surrounding whitespace ignored);
//! * the transcript tag form Claude Code records for a slash command:
//!   `<command-name>/glassbox</command-name> … <command-args>on</command-args>`;
//! * the marker line of the expanded skill text: `glassbox-chat: on session=<id>`.
//!
//! A bare `/glassbox` means on. Anything else is not a command: `/glassbox foo`, `/glassboxes`,
//! a prompt that only mentions GlassBox, or a command followed by more text.
//!
//! Codex has no custom slash commands; its chats are turned on with the `glassbox` skill
//! (`$glassbox on`), which `glassbox-hook --client codex` sees in `UserPromptSubmit` and blocks
//! before any model call. [`parse_codex`] accepts `$glassbox on|off`, `/glassbox on|off` and the
//! bare `glassbox on|off` (case-insensitive, surrounding whitespace ignored, one line); a bare
//! `glassbox` alone is not a command.
//!
//! The marker line may sit anywhere in a longer prompt (the expanded skill text around it), so
//! the same line pasted into an ordinary prompt would match too. A live prompt is therefore
//! checked with [`parse_in_session`], which accepts the marker form only when its session is the
//! chat's own: Claude Code fills it in, a pasted line almost never carries it.

/// What a chat command asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChatCmd {
    /// Show this chat in GlassBox.
    On,
    /// Stop showing this chat.
    Off,
}

impl ChatCmd {
    /// `true` for [`ChatCmd::On`].
    pub fn is_on(self) -> bool {
        self == ChatCmd::On
    }

    /// `"on"` or `"off"`.
    pub fn as_str(self) -> &'static str {
        match self {
            ChatCmd::On => "on",
            ChatCmd::Off => "off",
        }
    }
}

/// The skill's name, as typed after the slash.
pub const COMMAND: &str = "glassbox";

/// The skill's name inside the GlassBox Claude Code plugin (`/<plugin>:<skill>`).
pub const PLUGIN_COMMAND: &str = "glassbox:glassbox";

/// Prefix of the marker line in the skill body (`glassbox-chat: $ARGUMENTS session=…`).
pub const MARKER_PREFIX: &str = "glassbox-chat:";

/// Longest prompt [`parse`] looks at. A chat command, even expanded, is far shorter; anything
/// longer is an ordinary prompt and is rejected without being scanned.
pub const MAX_PROMPT_BYTES: usize = 16 * 1024;

/// The chat command in `prompt`, if it is one (see the module docs).
pub fn parse(prompt: &str) -> Option<ChatCmd> {
    if prompt.len() > MAX_PROMPT_BYTES {
        return None;
    }
    let p = prompt.trim();
    if p.starts_with('/') {
        return typed(p);
    }
    if p.starts_with("<command-") {
        return tagged(p);
    }
    marker(p)
}

/// [`parse`] for a prompt of the chat `session`: the typed and tag forms as they are, the marker
/// form only when its `session=` is `session` (so a marker line pasted from a log, another chat or
/// the skill file is not a command).
pub fn parse_in_session(prompt: &str, session: &str) -> Option<ChatCmd> {
    let cmd = parse(prompt)?;
    let p = prompt.trim();
    if p.starts_with('/') || p.starts_with("<command-") {
        return Some(cmd);
    }
    (marker_session(prompt)? == session).then_some(cmd)
}

/// `/glassbox [on|off]` or `/glassbox:glassbox [on|off]`.
fn typed(p: &str) -> Option<ChatCmd> {
    let rest = p.strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (name, args) = rest.split_at(end);
    if !is_command_name(name) {
        return None;
    }
    args_cmd(args)
}

/// Claude Code's slash command markup: `<command-message>…</command-message>
/// <command-name>/glassbox</command-name> <command-args>on</command-args>` in any order. Only
/// those elements (and whitespace) may make up the prompt.
fn tagged(p: &str) -> Option<ChatCmd> {
    let mut name = None;
    let mut args = None;
    let mut rest = p;
    while !rest.is_empty() {
        let (tag, inner, after) = element(rest)?;
        match tag {
            "command-name" if name.is_none() => name = Some(inner),
            "command-args" if args.is_none() => args = Some(inner),
            "command-message" => {}
            _ => return None,
        }
        rest = after.trim_start();
    }
    let name = name?.trim();
    if !is_command_name(name.strip_prefix('/').unwrap_or(name)) {
        return None;
    }
    args_cmd(args.unwrap_or(""))
}

/// Splits `<tag>inner</tag>rest` off the start of `s`.
fn element(s: &str) -> Option<(&str, &str, &str)> {
    let body = s.strip_prefix('<')?;
    let close = body.find('>')?;
    let tag = &body[..close];
    if tag.is_empty() || !tag.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
        return None;
    }
    let after_open = &body[close + 1..];
    let end_tag = format!("</{tag}>");
    let end = after_open.find(&end_tag)?;
    Some((tag, &after_open[..end], &after_open[end + end_tag.len()..]))
}

/// A line `glassbox-chat: <args> session=<id>` anywhere in the prompt (the expanded skill).
fn marker(p: &str) -> Option<ChatCmd> {
    let (args, _) = marker_parts(p)?;
    args_cmd(args)
}

/// The arguments and session id of the first marker line in `p`.
fn marker_parts(p: &str) -> Option<(&str, &str)> {
    p.lines().find_map(|line| {
        let line = line.trim();
        let head = line.get(..MARKER_PREFIX.len())?;
        if !head.eq_ignore_ascii_case(MARKER_PREFIX) {
            return None;
        }
        let rest = &line[MARKER_PREFIX.len()..];
        // `$ARGUMENTS session=${CLAUDE_SESSION_ID}`: the session part comes last.
        let at = find_ascii_ci(rest, "session=")?;
        let session = rest[at + "session=".len()..].trim();
        if session.is_empty() || session.contains(char::is_whitespace) {
            return None;
        }
        Some((&rest[..at], session))
    })
}

/// The chat command in a Codex prompt, if it is one (see the module docs): `$glassbox [on|off]`,
/// `/glassbox [on|off]`, or `glassbox on|off`.
pub fn parse_codex(prompt: &str) -> Option<ChatCmd> {
    if prompt.len() > MAX_PROMPT_BYTES {
        return None;
    }
    let p = prompt.trim();
    if p.contains(['\n', '\r']) {
        return None;
    }
    let (bare, rest) = match p.strip_prefix(['$', '/']) {
        Some(rest) => (false, rest),
        None => (true, p),
    };
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (name, args) = rest.split_at(end);
    if !name.eq_ignore_ascii_case(COMMAND) || (bare && args.trim().is_empty()) {
        return None;
    }
    args_cmd(args)
}

/// [`parse`] or [`parse_codex`]: whether `prompt` is a chat command in any agent's form (for
/// leaving commands out of chat titles).
pub fn parse_any(prompt: &str) -> Option<ChatCmd> {
    parse(prompt).or_else(|| parse_codex(prompt))
}

fn is_command_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(COMMAND) || name.eq_ignore_ascii_case(PLUGIN_COMMAND)
}

/// The command's arguments: nothing or `on` means on, `off` means off, anything else is not a
/// command.
fn args_cmd(args: &str) -> Option<ChatCmd> {
    let a = args.trim();
    if a.is_empty() || a.eq_ignore_ascii_case("on") {
        Some(ChatCmd::On)
    } else if a.eq_ignore_ascii_case("off") {
        Some(ChatCmd::Off)
    } else {
        None
    }
}

/// Byte offset of `needle` (ASCII) in `hay`, ignoring ASCII case.
fn find_ascii_ci(hay: &str, needle: &str) -> Option<usize> {
    let n = needle.len();
    (0..=hay.len().checked_sub(n)?).find(|&i| {
        hay.is_char_boundary(i)
            && hay
                .get(i..i + n)
                .is_some_and(|w| w.eq_ignore_ascii_case(needle))
    })
}

/// The session id named by the marker line of an expanded skill text, if `prompt` holds one.
pub fn marker_session(prompt: &str) -> Option<&str> {
    if prompt.len() > MAX_PROMPT_BYTES {
        return None;
    }
    marker_parts(prompt.trim()).map(|(_, session)| session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_forms() {
        assert_eq!(parse("/glassbox on"), Some(ChatCmd::On));
        assert_eq!(parse("/glassbox off"), Some(ChatCmd::Off));
        assert_eq!(parse("/glassbox"), Some(ChatCmd::On));
        assert_eq!(parse("  /glassbox   on \n"), Some(ChatCmd::On));
        assert_eq!(parse("/GlassBox ON"), Some(ChatCmd::On));
        assert_eq!(parse("/GLASSBOX Off"), Some(ChatCmd::Off));
        assert_eq!(parse("\t/glassbox\t"), Some(ChatCmd::On));
        assert_eq!(parse("/glassbox:glassbox on"), Some(ChatCmd::On));
        assert_eq!(parse("/glassbox:glassbox off"), Some(ChatCmd::Off));
        assert_eq!(parse("/GlassBox:GlassBox"), Some(ChatCmd::On));
    }

    #[test]
    fn tagged_forms() {
        assert_eq!(
            parse("<command-name>/glassbox</command-name>\n<command-args>on</command-args>"),
            Some(ChatCmd::On)
        );
        assert_eq!(
            parse(
                "<command-message>glassbox</command-message>\n<command-name>/glassbox</command-name>\n<command-args>off</command-args>"
            ),
            Some(ChatCmd::Off)
        );
        assert_eq!(
            parse("<command-name>/glassbox</command-name>"),
            Some(ChatCmd::On)
        );
        assert_eq!(
            parse("<command-name>/glassbox</command-name><command-args></command-args>"),
            Some(ChatCmd::On)
        );
        assert_eq!(
            parse(
                "<command-name>glassbox:glassbox</command-name><command-args> ON </command-args>"
            ),
            Some(ChatCmd::On)
        );
    }

    #[test]
    fn marker_forms() {
        let expanded = "GlassBox handled this command.\n\nglassbox-chat: on session=abc-123\n\nReply with one line.";
        assert_eq!(parse(expanded), Some(ChatCmd::On));
        assert_eq!(marker_session(expanded), Some("abc-123"));
        assert_eq!(parse("glassbox-chat: off session=x"), Some(ChatCmd::Off));
        // `$ARGUMENTS` empty: a bare command means on.
        assert_eq!(parse("glassbox-chat:  session=x"), Some(ChatCmd::On));
        assert_eq!(parse("GlassBox-Chat: ON Session=x"), Some(ChatCmd::On));
    }

    #[test]
    fn in_a_session_the_marker_must_name_it() {
        let expanded = "GlassBox handled this command.\n\nglassbox-chat: off session=abc-123\n";
        assert_eq!(parse_in_session(expanded, "abc-123"), Some(ChatCmd::Off));
        // Pasted from another chat, a log, or the unexpanded skill file: not a command here.
        assert_eq!(parse_in_session(expanded, "other"), None);
        let pasted = "Why does this line not work?\nglassbox-chat: on session=abc-123\nthanks";
        assert_eq!(parse_in_session(pasted, "mine"), None);
        let source = "glassbox-chat: $ARGUMENTS session=${CLAUDE_SESSION_ID}";
        assert_eq!(parse_in_session(source, "mine"), None);
        // The typed and tag forms carry no session and need none.
        assert_eq!(parse_in_session("/glassbox on", "mine"), Some(ChatCmd::On));
        assert_eq!(
            parse_in_session(
                "<command-name>/glassbox</command-name><command-args>off</command-args>",
                "mine"
            ),
            Some(ChatCmd::Off)
        );
        assert_eq!(parse_in_session("fix the tests", "mine"), None);
    }

    #[test]
    fn not_commands() {
        for p in [
            "",
            "   ",
            "/glassbox foo",
            "/glassbox on off",
            "/glassbox on please",
            "/glassbox on\nand also fix the tests",
            "/glassboxes",
            "/glassbox-on",
            "/glassbox:on",
            "/other:glassbox on",
            "/clear",
            "glassbox on",
            "please turn glassbox on",
            "Can you run /glassbox on for me?",
            "what does `/glassbox on` do?",
            "<command-name>/clear</command-name><command-args>on</command-args>",
            "<command-name>/glassbox</command-name><command-args>foo</command-args>",
            "<command-name>/glassbox</command-name> and then some typed text",
            "<command-name>/glassbox</command-name><script>x</script>",
            "<command-name>/glassbox",
            // The marker needs its session part, and the skill source itself is not expanded.
            "glassbox-chat: on",
            "glassbox-chat: $ARGUMENTS session=${CLAUDE_SESSION_ID}x",
            "glassbox-chat: on session=",
            "glassbox-chat: on session=a b",
            "mention glassbox-chat: on session=x in a sentence",
            "glassbox-chat: maybe session=x",
        ] {
            assert_eq!(parse(p), None, "{p:?}");
        }
    }

    #[test]
    fn codex_forms() {
        for (p, want) in [
            ("$glassbox on", Some(ChatCmd::On)),
            ("$glassbox off", Some(ChatCmd::Off)),
            ("$glassbox", Some(ChatCmd::On)),
            ("  $GlassBox   ON \n", Some(ChatCmd::On)),
            ("/glassbox off", Some(ChatCmd::Off)),
            ("/glassbox", Some(ChatCmd::On)),
            ("glassbox on", Some(ChatCmd::On)),
            ("GLASSBOX Off", Some(ChatCmd::Off)),
            ("\tglassbox on\t", Some(ChatCmd::On)),
            // Not commands.
            ("glassbox", None),
            ("glassbox please", None),
            ("$glassbox on please", None),
            ("$glassbox on\nthen fix the tests", None),
            ("$glassboxes on", None),
            ("turn glassbox on", None),
            ("$other on", None),
            ("", None),
            ("$", None),
            ("$glassbox ön", None),
        ] {
            assert_eq!(parse_codex(p), want, "{p:?}");
        }
        let mut long = "glassbox on ".to_string();
        long.push_str(&" ".repeat(MAX_PROMPT_BYTES));
        assert_eq!(parse_codex(&long), None);
        // Either agent's form.
        assert_eq!(parse_any("$glassbox off"), Some(ChatCmd::Off));
        assert_eq!(parse_any("/glassbox:glassbox"), Some(ChatCmd::On));
        assert_eq!(parse_any("fix it"), None);
    }

    #[test]
    fn long_prompts_are_not_scanned() {
        let mut p = "x".repeat(MAX_PROMPT_BYTES);
        p.push_str("\nglassbox-chat: on session=x");
        assert_eq!(parse(&p), None);
        assert_eq!(marker_session(&p), None);
    }

    #[test]
    fn non_ascii_text_is_safe() {
        assert_eq!(parse("/glassbox ön"), None);
        assert_eq!(parse("glassbox-chat: é session=ü"), None);
        assert_eq!(parse("glassbox-chaté"), None);
        assert_eq!(parse("/ü"), None);
        assert_eq!(parse("<command-ü>"), None);
    }

    #[test]
    fn names() {
        assert!(ChatCmd::On.is_on());
        assert!(!ChatCmd::Off.is_on());
        assert_eq!(ChatCmd::Off.as_str(), "off");
    }
}
