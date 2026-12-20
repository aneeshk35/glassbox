//! Claude Code `settings.json` hook registration.
//!
//! GlassBox registers one command hook per event, pointing at `glassbox-hook`:
//!
//! ```json
//! {"matcher": "*", "hooks": [{"type": "command", "command": "<abs path>", "args": [],
//!                             "async": true, "timeout": 5}]}
//! ```
//!
//! * **Exec form.** `"args": []` makes Claude Code spawn `command` directly, with no shell (see
//!   "Exec form and shell form" in the Claude Code hooks reference). That is the documented way
//!   to run an executable whose absolute path may contain spaces: no quoting is needed or allowed
//!   on any platform. Without `args` (shell form) Claude Code would run the string through Git
//!   Bash on Windows (or PowerShell when Git Bash is missing) and `sh -c` elsewhere, where a
//!   backslashed, space-containing Windows path needs different quoting for each shell.
//! * **async.** Every hook but `UserPromptSubmit` runs in the background so Claude is never held
//!   up, even if the app is absent; `glassbox-hook` also enforces its own short deadline.
//! * **`UserPromptSubmit` runs in the foreground**, with [`PROMPT_TIMEOUT_SECS`]. It carries the
//!   `/glassbox on|off` command: the hook may start the app and wait for it, then writes what
//!   happened as `additionalContext`, which Claude Code adds to the prompt only for a hook it
//!   waited for. The `glassbox` skill tells Claude to relay that line, so its answer says what
//!   really happened. Any other prompt costs the hook's usual few milliseconds (at most its
//!   150 ms send deadline), once per prompt, never per tool call.
//! * **matcher.** Only set for events whose hooks support matchers; Claude Code ignores it on the
//!   others, and omitting it keeps the config honest.
//!
//! GlassBox's entries are recognised by a `command` containing `glassbox-hook`. Install replaces
//! them in place; uninstall removes exactly them and leaves every other hook untouched.
//!
//! **`MessageDisplay` is opt-in** (`glassbox install --stream-text`). The Claude Code hooks
//! reference says that for this display-transform event "Claude Code holds each batch until your
//! hook returns", and it fires once per batch of newly completed lines of every assistant
//! message. The reference does not say that `async` is honoured for it, so by default GlassBox
//! does not sit on Claude Code's text-render path: assistant text still reaches the app at the end
//! of each turn through `Stop.last_assistant_message`. Users who want text streamed live can opt
//! in; `glassbox install` without the flag removes a GlassBox `MessageDisplay` hook that an older
//! version installed by default.

use anyhow::{Result, bail};
use serde_json::{Map, Value, json};

use crate::jsonfile::object_entry;

/// Marker that identifies GlassBox's hook commands.
pub const HOOK_MARKER: &str = "glassbox-hook";

/// Per-hook timeout in seconds (the hook itself gives up after ~150 ms).
pub const HOOK_TIMEOUT_SECS: u64 = 5;

/// The event that carries the `/glassbox on|off` command.
pub const PROMPT_EVENT: &str = "UserPromptSubmit";

/// The `UserPromptSubmit` timeout in seconds. For `/glassbox on` the hook may start a missing
/// app, wait up to [`glassbox_core::launch::APP_START_TIMEOUT`] for it to listen and as long
/// again for it to take the command: Claude Code must not kill it before then.
pub const PROMPT_TIMEOUT_SECS: u64 = 10;

/// A Claude Code hook event GlassBox listens to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookEvent {
    /// Event name as used in `settings.json`.
    pub name: &'static str,
    /// Whether the event supports a `matcher` (tool name, agent type, source, ...).
    pub matcher: bool,
    /// Only registered when the user opts in (`glassbox install --stream-text`).
    pub opt_in: bool,
}

/// The `MessageDisplay` event: streamed assistant text, opt-in (see the module docs).
pub const STREAM_TEXT_EVENT: &str = "MessageDisplay";

/// Every event GlassBox can register, with matcher support as documented in the Claude Code hooks
/// reference. Events with `opt_in` set are only registered on request.
pub const HOOK_EVENTS: [HookEvent; 12] = [
    HookEvent {
        name: "SessionStart",
        matcher: true,
        opt_in: false,
    },
    HookEvent {
        name: "SessionEnd",
        matcher: true,
        opt_in: false,
    },
    HookEvent {
        name: "UserPromptSubmit",
        matcher: false,
        opt_in: false,
    },
    HookEvent {
        name: "PreToolUse",
        matcher: true,
        opt_in: false,
    },
    HookEvent {
        name: "PostToolUse",
        matcher: true,
        opt_in: false,
    },
    HookEvent {
        name: "PostToolUseFailure",
        matcher: true,
        opt_in: false,
    },
    HookEvent {
        name: "SubagentStart",
        matcher: true,
        opt_in: false,
    },
    HookEvent {
        name: "SubagentStop",
        matcher: true,
        opt_in: false,
    },
    HookEvent {
        name: "Notification",
        matcher: true,
        opt_in: false,
    },
    HookEvent {
        name: "PermissionRequest",
        matcher: true,
        opt_in: false,
    },
    HookEvent {
        name: "Stop",
        matcher: false,
        opt_in: false,
    },
    HookEvent {
        name: STREAM_TEXT_EVENT,
        matcher: false,
        opt_in: true,
    },
];

/// The events `glassbox install` registers: every default event, plus the opt-in ones when
/// `stream_text` is set.
pub fn wanted_events(stream_text: bool) -> impl Iterator<Item = &'static HookEvent> {
    HOOK_EVENTS.iter().filter(move |e| stream_text || !e.opt_in)
}

/// Number of events `glassbox install` registers for this choice.
pub fn wanted_count(stream_text: bool) -> usize {
    wanted_events(stream_text).count()
}

/// The hook handler object of `event` for `hook_path`: in the background with a short timeout,
/// except [`PROMPT_EVENT`] (see the module docs).
pub fn hook_handler(event: &HookEvent, hook_path: &str) -> Value {
    if event.name == PROMPT_EVENT {
        return json!({
            "type": "command",
            "command": hook_path,
            "args": [],
            "timeout": PROMPT_TIMEOUT_SECS
        });
    }
    json!({
        "type": "command",
        "command": hook_path,
        "args": [],
        "async": true,
        "timeout": HOOK_TIMEOUT_SECS
    })
}

/// The matcher group GlassBox adds for `event`.
pub fn hook_group(event: &HookEvent, hook_path: &str) -> Value {
    let mut group = Map::new();
    if event.matcher {
        group.insert("matcher".into(), json!("*"));
    }
    group.insert("hooks".into(), json!([hook_handler(event, hook_path)]));
    Value::Object(group)
}

/// True if a hook handler belongs to GlassBox.
pub fn is_glassbox_handler(handler: &Value) -> bool {
    handler
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| c.contains(HOOK_MARKER))
}

/// Removes GlassBox handlers from one event's matcher-group array. Groups left without handlers
/// are dropped. Returns how many handlers were removed.
fn remove_from_groups(groups: &mut Vec<Value>) -> usize {
    let mut removed = 0;
    groups.retain_mut(|group| {
        let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = handlers.len();
        handlers.retain(|h| !is_glassbox_handler(h));
        let n = before - handlers.len();
        removed += n;
        // Drop a group only if we emptied it (keep groups the user left empty themselves).
        !(n > 0 && handlers.is_empty())
    });
    removed
}

/// Installs GlassBox's hooks into a Claude Code settings document. For each wanted event (see
/// [`wanted_events`]), if the GlassBox group is already present exactly as desired nothing
/// changes; otherwise existing GlassBox handlers are removed and the GlassBox group is put where
/// the first one was (or appended). For opt-in events that are not wanted, GlassBox handlers left
/// by an earlier install are removed. Returns the number of events that changed.
pub fn install_hooks(settings: &mut Value, hook_path: &str, stream_text: bool) -> Result<usize> {
    let hooks = object_entry(settings, "hooks")?;
    let mut changed = 0;
    for event in &HOOK_EVENTS {
        if event.opt_in && !stream_text {
            if remove_event_handlers(hooks, event.name) > 0 {
                changed += 1;
            }
            continue;
        }
        let desired = hook_group(event, hook_path);
        let entry = hooks
            .entry(event.name.to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        let Some(groups) = entry.as_array_mut() else {
            bail!(
                "hooks.{} in Claude Code settings is not an array; refusing to modify it",
                event.name
            );
        };
        let ours: Vec<usize> = groups
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                g.get("hooks")
                    .and_then(Value::as_array)
                    .is_some_and(|hs| hs.iter().any(is_glassbox_handler))
            })
            .map(|(i, _)| i)
            .collect();
        if ours.len() == 1 && groups[ours[0]] == desired {
            continue;
        }
        let first_group_index = ours.first().copied();
        remove_from_groups(groups);
        let at = first_group_index.unwrap_or(groups.len()).min(groups.len());
        groups.insert(at, desired);
        changed += 1;
    }
    Ok(changed)
}

/// Removes GlassBox handlers from one event of a `hooks` object; drops the event's array if that
/// emptied it. A non-array value is left alone. Returns how many handlers were removed.
fn remove_event_handlers(hooks: &mut Map<String, Value>, event: &str) -> usize {
    let Some(groups) = hooks.get_mut(event).and_then(Value::as_array_mut) else {
        return 0;
    };
    let n = remove_from_groups(groups);
    if n > 0 && groups.is_empty() {
        hooks.shift_remove(event);
    }
    n
}

/// Removes every GlassBox hook handler from a settings document. Event arrays and the `hooks`
/// object are removed only if GlassBox's removal emptied them. Returns the number of handlers
/// removed.
pub fn remove_hooks(settings: &mut Value) -> usize {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return 0;
    };
    let mut removed = 0;
    let mut emptied = Vec::new();
    for (event, groups) in hooks.iter_mut() {
        let Some(groups) = groups.as_array_mut() else {
            continue;
        };
        let n = remove_from_groups(groups);
        removed += n;
        if n > 0 && groups.is_empty() {
            emptied.push(event.clone());
        }
    }
    for e in &emptied {
        hooks.shift_remove(e);
    }
    if removed > 0
        && hooks.is_empty()
        && let Some(obj) = settings.as_object_mut()
    {
        obj.shift_remove("hooks");
    }
    removed
}

/// What the settings file says about GlassBox's hooks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookStatus {
    /// Events that have a GlassBox handler.
    pub present: Vec<String>,
    /// Default (not opt-in) events that have no GlassBox handler.
    pub missing: Vec<String>,
    /// Distinct hook commands found (to check they exist on disk).
    pub commands: Vec<String>,
    /// The opt-in `MessageDisplay` hook is installed (`--stream-text`).
    pub stream_text: bool,
}

/// Inspects a settings document.
pub fn hook_status(settings: &Value) -> HookStatus {
    let mut st = HookStatus::default();
    let hooks = settings.get("hooks").and_then(Value::as_object);
    for event in &HOOK_EVENTS {
        let handlers: Vec<&Value> = hooks
            .and_then(|h| h.get(event.name))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|g| g.get("hooks").and_then(Value::as_array))
            .flatten()
            .filter(|h| is_glassbox_handler(h))
            .collect();
        if handlers.is_empty() {
            if !event.opt_in {
                st.missing.push(event.name.to_string());
            }
        } else {
            st.present.push(event.name.to_string());
            if event.name == STREAM_TEXT_EVENT {
                st.stream_text = true;
            }
        }
        for h in handlers {
            if let Some(c) = h.get("command").and_then(Value::as_str)
                && !st.commands.iter().any(|x| x == c)
            {
                st.commands.push(c.to_string());
            }
        }
    }
    st
}

/// Name of the GlassBox Claude Code plugin (the `plugin@marketplace` keys of `enabledPlugins`
/// start with `glassbox@`).
pub const PLUGIN_NAME: &str = "glassbox";

/// Name under which Claude Code registers the plugin's MCP server.
pub const PLUGIN_MCP_NAME: &str = "plugin:glassbox:glassbox";

/// The GlassBox plugins enabled in a Claude Code settings document: keys of `enabledPlugins` of
/// the form `glassbox@<marketplace>` whose value is `true`.
pub fn enabled_glassbox_plugins(settings: &Value) -> Vec<String> {
    settings
        .get("enabledPlugins")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(k, v)| {
            v.as_bool() == Some(true)
                && k.split_once('@')
                    .is_some_and(|(name, market)| name == PLUGIN_NAME && !market.is_empty())
        })
        .map(|(k, _)| k.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOOK: &str = r"C:\Users\a b\AppData\Local\Programs\GlassBox\bin\glassbox-hook.exe";

    fn other_tools_settings() -> Value {
        json!({
            "model": "opus",
            "hooks": {
                "PreToolUse": [
                    {"matcher": "Bash", "hooks": [{"type": "command", "command": "~/bin/guard.sh"}]}
                ],
                "Stop": [
                    {"hooks": [{"type": "command", "command": "notify-send done"}]}
                ],
                "PreCompact": [
                    {"matcher": "auto", "hooks": [{"type": "command", "command": "backup.sh"}]}
                ]
            },
            "permissions": {"allow": ["Bash(ls:*)"]}
        })
    }

    #[test]
    fn install_preserves_other_hooks_and_is_idempotent() {
        let mut s = other_tools_settings();
        assert_eq!(
            install_hooks(&mut s, HOOK, true).unwrap(),
            HOOK_EVENTS.len()
        );
        let once = s.clone();
        assert_eq!(install_hooks(&mut s, HOOK, true).unwrap(), 0);
        assert_eq!(s, once);
        // Other tools' hooks still there, ours appended after them.
        let pre = s["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0]["hooks"][0]["command"], "~/bin/guard.sh");
        assert_eq!(pre[1]["matcher"], "*");
        assert_eq!(pre[1]["hooks"][0]["command"], HOOK);
        assert_eq!(pre[1]["hooks"][0]["async"], true);
        assert_eq!(pre[1]["hooks"][0]["args"], json!([]));
        // No matcher on events without matcher support.
        let stop = s["hooks"]["Stop"].as_array().unwrap();
        assert!(stop[1].get("matcher").is_none());
        assert!(s["hooks"]["MessageDisplay"][0].get("matcher").is_none());
        assert_eq!(
            s["hooks"]["PreCompact"],
            other_tools_settings()["hooks"]["PreCompact"]
        );
        // Top-level key order preserved.
        let keys: Vec<&String> = s.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "hooks", "permissions"]);
    }

    #[test]
    fn reinstall_replaces_in_place() {
        let mut s = other_tools_settings();
        install_hooks(&mut s, "/old/glassbox-hook", true).unwrap();
        // A tool appends a hook after ours.
        s["hooks"]["PreToolUse"]
            .as_array_mut()
            .unwrap()
            .push(json!({"matcher": "Edit", "hooks": [{"type": "command", "command": "lint"}]}));
        install_hooks(&mut s, HOOK, true).unwrap();
        let pre = s["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 3);
        assert_eq!(pre[1]["hooks"][0]["command"], HOOK);
        assert_eq!(pre[2]["hooks"][0]["command"], "lint");
        let st = hook_status(&s);
        assert_eq!(st.commands, [HOOK]);
        assert!(st.missing.is_empty());
    }

    #[test]
    fn shared_group_keeps_foreign_handlers() {
        let mut s = json!({"hooks": {"Stop": [{"hooks": [
            {"type": "command", "command": "/x/glassbox-hook"},
            {"type": "command", "command": "say done"}
        ]}]}});
        assert_eq!(remove_hooks(&mut s), 1);
        assert_eq!(
            s,
            json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}})
        );
    }

    #[test]
    fn uninstall_restores_original() {
        let original = other_tools_settings();
        let mut s = original.clone();
        install_hooks(&mut s, HOOK, true).unwrap();
        assert_eq!(remove_hooks(&mut s), HOOK_EVENTS.len());
        assert_eq!(s, original);
        assert_eq!(remove_hooks(&mut s), 0);
        assert_eq!(s, original);
    }

    #[test]
    fn uninstall_from_fresh_settings_removes_hooks_key() {
        let mut s = json!({"theme": "dark"});
        install_hooks(&mut s, HOOK, true).unwrap();
        remove_hooks(&mut s);
        assert_eq!(s, json!({"theme": "dark"}));
    }

    #[test]
    fn refuses_unexpected_types() {
        let mut s = json!({"hooks": {"Stop": {"not": "an array"}}});
        assert!(install_hooks(&mut s, HOOK, false).is_err());
        let mut s = json!({"hooks": "nope"});
        assert!(install_hooks(&mut s, HOOK, false).is_err());
        assert_eq!(remove_hooks(&mut s), 0);
    }

    #[test]
    fn status_reports_missing() {
        let s = json!({});
        let st = hook_status(&s);
        assert_eq!(st.missing.len(), wanted_count(false));
        assert!(!st.missing.iter().any(|e| e == STREAM_TEXT_EVENT));
        assert!(st.present.is_empty());
        assert!(!st.stream_text);
    }

    #[test]
    fn every_event_but_the_prompt_is_registered_async() {
        assert_eq!(HOOK_EVENTS.len(), 12);
        assert!(
            HOOK_EVENTS
                .iter()
                .any(|e| e.name == "PermissionRequest" && e.matcher)
        );
        let mut s = json!({});
        install_hooks(&mut s, HOOK, true).unwrap();
        for event in &HOOK_EVENTS {
            let groups = s["hooks"][event.name].as_array().unwrap();
            assert_eq!(groups.len(), 1, "{}", event.name);
            let handler = &groups[0]["hooks"][0];
            if event.name == PROMPT_EVENT {
                // Waited for, so its note reaches the `glassbox` skill, and long enough for the
                // hook to start the app and hand it the command.
                assert_eq!(handler.get("async"), None);
                assert_eq!(handler["timeout"], PROMPT_TIMEOUT_SECS);
            } else {
                assert_eq!(handler["async"], true, "{}", event.name);
                assert_eq!(handler["timeout"], HOOK_TIMEOUT_SECS, "{}", event.name);
            }
        }
    }

    #[test]
    fn the_prompt_hook_outlasts_the_hooks_longest_wait() {
        // Starting the app, waiting for it, then handing it the command, plus the hook's own
        // start-up.
        let longest =
            glassbox_core::launch::APP_START_TIMEOUT * 2 + std::time::Duration::from_secs(2);
        assert!(std::time::Duration::from_secs(PROMPT_TIMEOUT_SECS) >= longest);
    }

    #[test]
    fn message_display_is_opt_in() {
        assert_eq!(wanted_count(true), HOOK_EVENTS.len());
        assert_eq!(wanted_count(false), HOOK_EVENTS.len() - 1);
        let mut s = json!({});
        assert_eq!(
            install_hooks(&mut s, HOOK, false).unwrap(),
            wanted_count(false)
        );
        assert!(s["hooks"].get(STREAM_TEXT_EVENT).is_none());
        let st = hook_status(&s);
        assert!(st.missing.is_empty() && !st.stream_text);
        assert_eq!(st.present.len(), wanted_count(false));

        // Opting in adds exactly the MessageDisplay hook.
        assert_eq!(install_hooks(&mut s, HOOK, true).unwrap(), 1);
        assert!(hook_status(&s).stream_text);

        // Re-installing without the flag (e.g. an upgrade from a version that installed it by
        // default) removes only GlassBox's MessageDisplay handler; a foreign one stays.
        s["hooks"][STREAM_TEXT_EVENT]
            .as_array_mut()
            .unwrap()
            .push(json!({"hooks": [{"type": "command", "command": "my-filter"}]}));
        assert_eq!(install_hooks(&mut s, HOOK, false).unwrap(), 1);
        assert_eq!(
            s["hooks"][STREAM_TEXT_EVENT],
            json!([{"hooks": [{"type": "command", "command": "my-filter"}]}])
        );
        assert!(!hook_status(&s).stream_text);
        assert_eq!(install_hooks(&mut s, HOOK, false).unwrap(), 0);

        // With only our handler there, the event key disappears entirely.
        let mut s = json!({});
        install_hooks(&mut s, HOOK, true).unwrap();
        install_hooks(&mut s, HOOK, false).unwrap();
        assert!(s["hooks"].get(STREAM_TEXT_EVENT).is_none());
    }

    #[test]
    fn detects_enabled_plugin() {
        let s = json!({"enabledPlugins": {
            "glassbox@glassbox": true,
            "glassbox@other": false,
            "glassboxer@x": true,
            "foo@glassbox": true,
            "glassbox@": true
        }});
        assert_eq!(enabled_glassbox_plugins(&s), ["glassbox@glassbox"]);
        assert!(enabled_glassbox_plugins(&json!({})).is_empty());
        assert!(enabled_glassbox_plugins(&json!({"enabledPlugins": []})).is_empty());
    }

    /// The Claude Code plugin ships its own `hooks.json`; it must register the same default
    /// events with the same handler shape (exec form, async, timeout) as `glassbox install`.
    #[test]
    fn plugin_hooks_match_default_events() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/claude-code-plugin/hooks/hooks.json");
        let text = std::fs::read_to_string(&path).unwrap();
        let plugin: Value = serde_json::from_str(&text).unwrap();
        let hooks = plugin["hooks"].as_object().unwrap();
        let names: Vec<&str> = hooks.keys().map(String::as_str).collect();
        let wanted: Vec<&str> = wanted_events(false).map(|e| e.name).collect();
        assert_eq!(names, wanted);
        for event in wanted_events(false) {
            assert_eq!(
                hooks[event.name],
                json!([hook_group(event, HOOK_MARKER)]),
                "{}",
                event.name
            );
        }
    }
}
