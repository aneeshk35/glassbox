//! Sessions whose events are missing, late or strange: what the looks say of them.

use glassbox_core::event::{AttentionKind, Event, EventKind, Origin, SessionKey};
use glassbox_core::model::Model;
use glassbox_core::provider::Provider;
use glassbox_looks::story::{Source, TestCache};
use glassbox_looks::{Mood, Scope, Story};
use serde_json::{Value, json};

const T: u64 = 1_790_000_000_000;

struct Chat {
    model: Model,
    origin: Origin,
}

impl Chat {
    fn new(origin: Origin) -> Chat {
        let mut c = Chat {
            model: Model::new(1000),
            origin,
        };
        c.push(
            0,
            None,
            EventKind::SessionStart {
                cwd: Some("C:/work/app".into()),
                label: "Chat".into(),
                transcript_path: None,
                provider: (origin == Origin::ClaudeCode).then_some(Provider::ClaudeCode),
                backend: None,
            },
        );
        c
    }
    fn push(&mut self, at: u64, agent: Option<&str>, kind: EventKind) {
        self.model.push(Event {
            seq: 0,
            ts_ms: T + at,
            session: SessionKey::new("s"),
            agent: agent.map(str::to_owned),
            origin: self.origin,
            kind,
        });
    }
    fn prompt(&mut self, at: u64, text: &str) {
        self.push(at, None, EventKind::UserPrompt { text: text.into() });
    }
    fn end(&mut self, at: u64, interrupted: bool) {
        let kind = EventKind::TurnEnd {
            stop_hook_active: false,
            interrupted,
        };
        self.push(at, None, kind);
    }
    fn tool(&mut self, at: u64, agent: Option<&str>, id: &str, tool: &str, input: Value) {
        let kind = EventKind::ToolStart {
            id: id.into(),
            tool: tool.into(),
            summary: "work".into(),
            input,
        };
        self.push(at, agent, kind);
    }
    fn tool_end(&mut self, at: u64, id: &str) {
        let kind = EventKind::ToolEnd {
            id: id.into(),
            tool: String::new(),
            ok: true,
            output_preview: String::new(),
            duration_ms: None,
            detail: None,
        };
        self.push(at, None, kind);
    }
    fn helper(&mut self, at: u64, id: &str) {
        self.tool(
            at,
            None,
            &format!("call-{id}"),
            "Task",
            json!({"description": "Look"}),
        );
        let kind = EventKind::SubagentStart {
            agent_id: id.into(),
            agent_type: Some("Explore".into()),
        };
        self.push(at + 100, Some(id), kind);
    }
    fn story(&self, now: u64) -> Story {
        let session = SessionKey::new("s");
        let src = Source {
            live: &self.model,
            shown: &self.model,
            session: &session,
            scope: Scope::Task,
            now_ms: T + now,
            replay: false,
        };
        Story::build(&src, &mut TestCache::default()).expect("a story")
    }
}

const MIN: u64 = 60_000;

#[test]
fn a_task_without_its_prompt_is_not_finished_while_it_runs() {
    // GlassBox was turned on while the agent worked: there is no prompt.
    let mut c = Chat::new(Origin::ClaudeCode);
    c.tool(1000, None, "a", "Bash", json!({"command": "cargo build"}));
    // A background task's notice set the agent to work again.
    let mut d = Chat::new(Origin::ClaudeCode);
    d.prompt(500, "go");
    d.end(600, false);
    d.push(700, None, EventKind::Resumed);
    d.tool(1000, None, "a", "Bash", json!({"command": "cargo build"}));
    for c in [c, d] {
        for (at, asleep) in [(5 * MIN, false), (11 * MIN, true), (300 * MIN, true)] {
            let s = c.story(at);
            assert_eq!((s.mood, s.asleep), (Mood::Working, asleep), "{at}");
        }
    }
}

#[test]
fn a_finished_task_does_not_get_longer() {
    // A program that never says its turn is over.
    let mut c = Chat::new(Origin::McpClient);
    c.tool(1000, None, "a", "mcp__x__y", json!({}));
    c.tool_end(2000, "a");
    for at in [20_000, 5 * MIN, 60 * MIN] {
        let s = c.story(at);
        assert_eq!(s.mood, Mood::Done);
        assert!(s.elapsed_ms() <= 2000, "{} at {at}", s.elapsed_ms());
        assert!(!s.busy() && s.agents[0].done());
    }
}

#[test]
fn a_helper_that_was_stopped_is_not_at_work_in_the_next_task() {
    let mut c = Chat::new(Origin::ClaudeCode);
    c.prompt(1000, "First");
    c.helper(2000, "h1");
    c.tool(
        3000,
        Some("h1"),
        "r",
        "Read",
        json!({"file_path": "C:/work/app/a.rs"}),
    );
    c.end(4000, true);
    c.prompt(1_000_000, "Second");
    let s = c.story(1_010_000);
    assert_eq!(s.agents.len(), 1, "{:?}", s.agents);
}

#[test]
fn a_helper_in_the_background_goes_on_into_the_next_task() {
    let mut c = Chat::new(Origin::ClaudeCode);
    c.prompt(1000, "First");
    c.helper(2000, "h1");
    c.tool_end(2200, "call-h1");
    c.end(4000, false);
    c.prompt(6000, "Second");
    c.tool(
        7000,
        Some("h1"),
        "r",
        "Read",
        json!({"file_path": "C:/work/app/a.rs"}),
    );
    let s = c.story(10_000);
    assert_eq!(s.agents.len(), 2);
    assert!(!s.agents[1].done());
    // Silent for long, it is gone too.
    c.prompt(20 * MIN, "Third");
    let s = c.story(20 * MIN + 1000);
    assert!(s.agents.iter().skip(1).all(|a| a.done()), "{:?}", s.agents);
}

#[test]
fn very_long_names_are_cut() {
    let mut c = Chat::new(Origin::ClaudeCode);
    c.prompt(1000, "Go");
    let path = format!("C:/work/app/src/{}.rs", "W".repeat(1000));
    c.tool(2000, None, "a", "Edit", json!({ "file_path": path }));
    let s = c.story(3000);
    let step = s.steps.last().unwrap();
    assert!(step.target.chars().count() <= 90 && step.target.ends_with(".rs"));
    assert!(step.full.chars().count() <= 280);
    let f = &s.files[0];
    assert!(f.name.chars().count() <= 90 && f.path.chars().count() <= 280);

    let mut c = Chat::new(Origin::ClaudeCode);
    c.prompt(1000, "Go");
    for text in ["Allow apply_patch: ", "Allow "] {
        let kind = EventKind::Attention {
            kind: AttentionKind::Permission,
            text: format!("{text}{}", "W".repeat(20_000)),
        };
        c.push(2000, None, kind);
        let needs = c.story(3000).needs.expect("needs the user");
        assert!(needs.what.chars().count() <= 600);
    }
}

/// Every colour option can say which colour is drawn while the user has set none.
#[test]
fn every_colour_option_knows_the_looks_own_colour() {
    use glassbox_looks::LookId;
    use glassbox_looks::options::{OptKind, Opts};
    for look in LookId::ALL {
        for d in look.options() {
            let own = look.own_colour(&Opts::default(), d.key);
            assert_eq!(
                own.is_some(),
                d.kind == OptKind::Colour,
                "{look:?} {}",
                d.key
            );
        }
    }
}
