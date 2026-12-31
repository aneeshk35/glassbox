//! Made-up sessions, for previews and tests. Nothing here comes from a real chat.

use glassbox_core::event::{
    AttentionKind, Event, EventKind, Origin, SearchDetail, SessionKey, ToolDetail, WebLink,
};
use glassbox_core::model::Model;
use glassbox_core::provider::Provider;
use serde_json::{Value, json};

/// When every made-up session begins (Unix ms).
pub const BASE_MS: u64 = 1_790_000_000_000;

/// Which made-up session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    /// "Add dark mode to the settings page": 58 seconds with two helpers, a failed test, a
    /// question for the user and a happy end. Moments worth drawing: 4 reading, 10 on the web,
    /// 20 editing with both helpers, 32 a test run, 35.5 it failed, 45 needs you, 52 after,
    /// 62 finished.
    Harbor,
    /// About 17 minutes: 3 prompts, 260 steps, 48 files, 9 helpers.
    Long,
    /// Long names, other scripts, a huge file, failures, an interrupted end.
    Messy,
    /// A chat that has just begun: nothing asked yet.
    Fresh,
    /// One question answered without any tool.
    Tiny,
    /// A turn that ends on a failed command (from 21).
    Failed,
    /// Silent since 6, in the middle of its work (quiet from 96).
    Quiet,
    /// A question with a very long command (from 6).
    Asks,
}

impl Scene {
    pub const ALL: [Scene; 8] = [
        Scene::Harbor,
        Scene::Long,
        Scene::Messy,
        Scene::Fresh,
        Scene::Tiny,
        Scene::Failed,
        Scene::Quiet,
        Scene::Asks,
    ];
    pub fn id(self) -> &'static str {
        match self {
            Scene::Harbor => "harbor",
            Scene::Long => "long",
            Scene::Messy => "messy",
            Scene::Fresh => "fresh",
            Scene::Tiny => "tiny",
            Scene::Failed => "failed",
            Scene::Quiet => "quiet",
            Scene::Asks => "asks",
        }
    }
    pub fn parse(s: &str) -> Option<Scene> {
        Scene::ALL.into_iter().find(|x| x.id() == s)
    }
    /// Its events, oldest first.
    pub fn events(self) -> Vec<Event> {
        let mut w = Writer::new(self.id());
        match self {
            Scene::Harbor => harbor(&mut w),
            Scene::Long => long(&mut w),
            Scene::Messy => messy(&mut w),
            Scene::Fresh => {}
            Scene::Tiny => {
                w.prompt(0.5, "What does the cache key include?");
                w.say(3.0, "The path, the size and the time it last changed.");
                w.end(3.4, false);
            }
            Scene::Failed => {
                w.prompt(0.5, "Move the invoices to the new database");
                w.read(2.0, 3.0, None, "server/invoices.ts");
                w.write(5.0, 9.0, None, "server/invoices.ts", USE_THEME);
                w.run(11.0, 20.0, None, "npm run migrate", "Copy the invoices across", false,
                    "Connecting to localhost:5432\nError: connect ECONNREFUSED 127.0.0.1:5432\n    at TCPConnectWrap.afterConnect\n");
                w.say(
                    20.5,
                    "The database is not running, so I could not move the invoices.",
                );
                w.end(21.0, false);
            }
            Scene::Quiet => {
                w.prompt(0.5, "Explain how the queue retries a job");
                w.read(2.0, 3.0, None, "server/queue.ts");
                w.read(4.0, 6.0, None, "server/worker.ts");
            }
            Scene::Asks => {
                w.prompt(0.5, "Publish the staging build");
                w.read(2.0, 3.0, None, "deploy/staging.sh");
                w.push(
                    6.0,
                    None,
                    EventKind::Attention {
                        kind: AttentionKind::Permission,
                        text: format!("Allow Bash: {LONG_COMMAND}"),
                    },
                );
                w.run(5.95, 60.0, None, LONG_COMMAND, "Builds the site and copies it to the staging server, keeping the release before it", true, "done\n");
            }
        }
        w.events.sort_by_key(|e| e.ts_ms);
        w.events
    }
    pub fn session(self) -> SessionKey {
        SessionKey::new(format!("demo-{}", self.id()))
    }
}

const LONG_COMMAND: &str = "npm run build -- --mode staging --base /preview/ && rsync -az --delete --exclude '*.map' --exclude 'node_modules' ./dist/ deploy@staging.example.com:/var/www/harbor-web/releases/next/ && ssh deploy@staging.example.com 'cd /var/www/harbor-web && ln -sfn releases/next current && sudo systemctl reload nginx'";

/// The session as it is `t` seconds in.
pub fn model_at(events: &[Event], t: f64) -> Model {
    let mut m = Model::new(50_000);
    feed(&mut m, events, f64::NEG_INFINITY, t);
    m
}

/// Adds the events after `from` up to `to` (seconds).
pub fn feed(m: &mut Model, events: &[Event], from: f64, to: f64) {
    for e in events {
        #[allow(clippy::cast_precision_loss)]
        let at = (e.ts_ms as f64 - BASE_MS as f64) / 1000.0;
        if at > from && at <= to {
            m.push(e.clone());
        }
    }
}

/// `t` seconds in, as Unix ms.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn ms(t: f64) -> u64 {
    if t < 0.0 {
        BASE_MS - (-t * 1000.0) as u64
    } else {
        BASE_MS + (t * 1000.0) as u64
    }
}

struct Writer {
    key: SessionKey,
    events: Vec<Event>,
    n: usize,
}

impl Writer {
    fn new(id: &str) -> Writer {
        let mut w = Writer {
            key: SessionKey::new(format!("demo-{id}")),
            events: Vec::new(),
            n: 0,
        };
        w.push(
            -1.0,
            None,
            EventKind::SessionStart {
                cwd: Some("C:/work/harbor-web".into()),
                label: "Claude Code".into(),
                transcript_path: None,
                provider: Some(Provider::ClaudeCode),
                backend: None,
            },
        );
        w
    }
    fn push(&mut self, t: f64, agent: Option<&str>, kind: EventKind) {
        let mut e = Event::new(ms(t), Origin::Demo, self.key.clone(), kind);
        e.agent = agent.map(str::to_owned);
        self.events.push(e);
    }
    fn id(&mut self) -> String {
        self.n += 1;
        format!("call-{}", self.n)
    }
    fn prompt(&mut self, t: f64, text: &str) {
        self.push(t, None, EventKind::UserPrompt { text: text.into() });
    }
    fn say(&mut self, t: f64, text: &str) {
        let id = self.id();
        self.push(
            t,
            None,
            EventKind::AssistantText {
                message_id: Some(id),
                text: text.into(),
                final_: true,
            },
        );
    }
    fn end(&mut self, t: f64, interrupted: bool) {
        self.push(
            t,
            None,
            EventKind::TurnEnd {
                stop_hook_active: false,
                interrupted,
            },
        );
    }
    fn start(
        &mut self,
        t: f64,
        agent: Option<&str>,
        tool: &str,
        summary: &str,
        input: Value,
    ) -> String {
        let id = self.id();
        self.push(
            t,
            agent,
            EventKind::ToolStart {
                id: id.clone(),
                tool: tool.into(),
                summary: summary.into(),
                input,
            },
        );
        id
    }
    #[allow(clippy::too_many_arguments)]
    fn stop(
        &mut self,
        t: f64,
        agent: Option<&str>,
        id: &str,
        tool: &str,
        ok: bool,
        out: &str,
        detail: Option<ToolDetail>,
    ) {
        self.push(
            t,
            agent,
            EventKind::ToolEnd {
                id: id.into(),
                tool: tool.into(),
                ok,
                output_preview: out.into(),
                duration_ms: None,
                detail: detail.map(std::sync::Arc::new),
            },
        );
    }
    fn read(&mut self, a: f64, b: f64, agent: Option<&str>, path: &str) {
        let id = self.start(a, agent, "Read", path, json!({ "file_path": abs(path) }));
        self.stop(b, agent, &id, "Read", true, "", None);
    }
    fn grep(&mut self, a: f64, b: f64, agent: Option<&str>, pattern: &str) {
        let id = self.start(a, agent, "Grep", pattern, json!({ "pattern": pattern }));
        self.stop(b, agent, &id, "Grep", true, "", None);
    }
    /// A file as it was before the session touched it.
    fn before(&mut self, path: &str, content: &str) {
        self.push(
            -0.9,
            None,
            EventKind::FileWrite {
                path: abs(path),
                content: content.into(),
                language: language(path).into(),
                preview_root: None,
            },
        );
    }
    /// Its new content is known when the call starts, as with a real hook.
    fn write(&mut self, a: f64, b: f64, agent: Option<&str>, path: &str, content: &str) {
        let id = self.start(
            a,
            agent,
            "Write",
            path,
            json!({ "file_path": abs(path), "content": content }),
        );
        self.push(
            a,
            agent,
            EventKind::FileWrite {
                path: abs(path),
                content: content.into(),
                language: language(path).into(),
                preview_root: None,
            },
        );
        self.stop(b, agent, &id, "Write", true, "", None);
    }
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        a: f64,
        b: f64,
        agent: Option<&str>,
        cmd: &str,
        why: &str,
        ok: bool,
        out: &str,
    ) -> String {
        let id = self.start(
            a,
            agent,
            "Bash",
            cmd,
            json!({ "command": cmd, "description": why }),
        );
        self.push(
            a,
            agent,
            EventKind::Command {
                id: id.clone(),
                command: cmd.into(),
                description: Some(why.into()),
            },
        );
        self.push(
            b,
            agent,
            EventKind::CommandOutput {
                id: id.clone(),
                stdout: out.into(),
                stderr: String::new(),
                exit_code: Some(i32::from(!ok)),
                interrupted: false,
            },
        );
        self.stop(b, agent, &id, "Bash", ok, out, None);
        id
    }
    fn helper(&mut self, t: f64, id: &str, kind: &str, task: &str) {
        let call = self.start(
            t,
            None,
            "Agent",
            task,
            json!({ "description": task, "subagent_type": kind }),
        );
        self.push(
            t + 0.05,
            None,
            EventKind::SubagentStart {
                agent_id: id.into(),
                agent_type: Some(kind.into()),
            },
        );
        // Started in the background: the call returns at once.
        self.stop(
            t + 0.5,
            None,
            &call,
            "Agent",
            true,
            "",
            Some(ToolDetail::Agent(glassbox_core::event::AgentDetail {
                agent_id: id.into(),
                status: Some("async_launched".into()),
            })),
        );
    }
}

fn abs(path: &str) -> String {
    format!("C:/work/harbor-web/{path}")
}

fn language(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "ts" => "typescript",
        "tsx" => "tsx",
        "rs" => "rust",
        "md" => "markdown",
        "css" => "css",
        "py" => "python",
        "json" => "json",
        _ => "text",
    }
}

const THEME_OLD: &str = r#"export type Theme = "light" | "dark";

export function resolve(theme: Theme) {
  return theme;
}

export function apply(theme: Theme) {
  document.body.className = theme;
}
"#;
const THEME: &str = r#"export type Theme = "light" | "dark" | "system";

const dark = window.matchMedia("(prefers-color-scheme: dark)");

export function resolve(theme: Theme) {
  if (theme !== "system") return theme;
  return dark.matches ? "dark" : "light";
}

export function apply(theme: Theme) {
  document.documentElement.dataset.theme = resolve(theme);
}

export function watch(onChange: () => void) {
  dark.addEventListener("change", onChange);
  return () => dark.removeEventListener("change", onChange);
}
"#;
const SETTINGS_OLD: &str = r#"export function Settings() {
  return (
    <Section title="Account">
      <Profile />
    </Section>
  );
}
"#;
const SETTINGS: &str = r#"export function Settings() {
  const [theme, setTheme] = useTheme();

  return (
    <Section title="Appearance">
      <Segmented
        label="Theme"
        value={theme}
        options={["light", "dark", "system"]}
        onChange={setTheme}
      />
      <p>System follows your computer.</p>
    </Section>
  );
}
"#;
const USE_THEME_OLD: &str = r#"export function useTheme() {
  const [theme, set] = useState<Theme>("system");

  useEffect(() => apply(theme), [theme]);

  return [theme, set] as const;
}
"#;
const USE_THEME: &str = r#"export function useTheme() {
  const [theme, set] = useState<Theme>(
    () => (localStorage.getItem("theme") as Theme) ?? "system",
  );

  useEffect(() => {
    localStorage.setItem("theme", theme);
    apply(theme);
  }, [theme]);

  return [theme, set] as const;
}
"#;
const TOGGLE_TEST: &str = r#"test("remembers the choice", async () => {
  render(<Settings />);
  await user.click(screen.getByText("dark"));
  cleanup();
  render(<Settings />);
  expect(root()).toHaveAttribute("data-theme", "dark");
});
"#;
const DOCS_OLD: &str = "## Appearance\n\nThere is one theme.\n";
const DOCS: &str = "## Appearance\n\nPick **Light**, **Dark** or **System**.\nSystem follows your computer and switches with it.\n";

fn harbor(w: &mut Writer) {
    w.before("src/theme.ts", THEME_OLD);
    w.before("src/Settings.tsx", SETTINGS_OLD);
    w.before("src/useTheme.ts", USE_THEME_OLD);
    w.before("docs/settings.md", DOCS_OLD);
    w.prompt(0.0, "Add dark mode to the settings page");
    w.say(1.5, "Checking how colours are set today");
    w.read(3.0, 4.8, None, "src/theme.ts");
    w.read(5.0, 6.6, None, "src/Settings.tsx");
    let q = "follow system colour scheme";
    let id = w.start(7.0, None, "WebSearch", q, json!({ "query": q }));
    let links = [
        (
            "prefers-color-scheme",
            "https://developer.mozilla.org/docs/Web/CSS/prefers-color-scheme",
        ),
        (
            "Building a dark theme that sticks",
            "https://web.dev/articles/dark-theme",
        ),
        (
            "matchMedia: listening for changes",
            "https://developer.mozilla.org/docs/Web/API/MediaQueryList",
        ),
        (
            "Avoiding the white flash",
            "https://css-tricks.com/dark-mode-flash",
        ),
        (
            "System, light, dark: three states",
            "https://design.example.org/three-states",
        ),
        (
            "color-scheme property",
            "https://developer.mozilla.org/docs/Web/CSS/color-scheme",
        ),
    ];
    w.stop(
        8.8,
        None,
        &id,
        "WebSearch",
        true,
        "",
        Some(ToolDetail::Search(SearchDetail {
            query: q.into(),
            links: links
                .iter()
                .map(|(t, u)| WebLink {
                    title: (*t).into(),
                    url: (*u).into(),
                })
                .collect(),
            ..SearchDetail::default()
        })),
    );
    let url = "https://developer.mozilla.org/docs/Web/CSS/prefers-color-scheme";
    let id = w.start(
        9.0,
        None,
        "WebFetch",
        url,
        json!({ "url": url, "prompt": "How do I listen for changes?" }),
    );
    w.stop(11.0, None, &id, "WebFetch", true, "", None);
    w.helper(12.0, "a-tests", "tests", "Write tests for the toggle");
    w.helper(12.6, "a-docs", "docs", "Update the settings guide");
    w.write(14.0, 20.5, None, "src/theme.ts", THEME);
    w.read(14.5, 16.4, Some("a-tests"), "tests/settings.test.tsx");
    w.read(15.0, 17.0, Some("a-docs"), "docs/settings.md");
    w.write(
        17.5,
        25.5,
        Some("a-tests"),
        "tests/toggle.test.tsx",
        TOGGLE_TEST,
    );
    w.write(18.0, 24.0, Some("a-docs"), "docs/settings.md", DOCS);
    w.write(21.0, 28.0, None, "src/Settings.tsx", SETTINGS);
    w.push(
        25.0,
        None,
        EventKind::SubagentStop {
            agent_id: "a-docs".into(),
        },
    );
    w.push(
        27.0,
        None,
        EventKind::SubagentStop {
            agent_id: "a-tests".into(),
        },
    );
    let bad = "Running 42 tests\n\u{2713} theme.test.ts (12)\n\u{2713} settings.test.tsx (17)\n\u{2717} toggle.test.tsx \u{203a} remembers the choice\n\nTests:       1 failed, 41 passed, 42 total\n";
    w.run(29.0, 34.0, None, "npm test", "Run the tests", false, bad);
    w.say(34.5, "The toggle forgets its choice");
    w.write(36.0, 41.5, None, "src/useTheme.ts", USE_THEME);
    w.push(
        42.0,
        None,
        EventKind::Attention {
            kind: AttentionKind::Permission,
            text: "Allow Bash: npm run build".into(),
        },
    );
    // The call it asks about begins a moment before the question.
    w.run(
        41.95,
        52.5,
        None,
        "npm run build",
        "Checks that the real build still works",
        true,
        "vite build\n\u{2713} 214 modules transformed\n\u{2713} built in 2.1s\n",
    );
    w.push(
        50.0,
        None,
        EventKind::Status {
            text: "Build allowed".into(),
            level: glassbox_core::event::Level::Info,
        },
    );
    let good = "Running 42 tests\n\u{2713} theme.test.ts (12)\n\u{2713} settings.test.tsx (17)\n\u{2713} toggle.test.tsx (13)\n\nTests:       42 passed, 42 total\n";
    w.run(
        53.0,
        56.5,
        None,
        "npm test",
        "Run the tests again",
        true,
        good,
    );
    w.say(
        57.0,
        "Dark mode is in. It follows your system and remembers your choice.",
    );
    w.end(58.0, false);
}

fn long(w: &mut Writer) {
    let dirs = [
        "src/api",
        "src/ui/forms",
        "src/ui",
        "src/store",
        "tests",
        "docs",
        "server/routes",
        "server",
    ];
    let names = [
        "session", "Invoice", "tax", "currency", "Table", "filters", "export", "auth",
    ];
    let path = |i: usize| {
        let d = dirs[i % 8];
        let e = if d == "docs" {
            "md"
        } else if d.contains("ui") {
            "tsx"
        } else {
            "ts"
        };
        format!(
            "{d}/{}{}.{e}",
            names[(i / 6 + i) % 8],
            if i % 48 > 23 { "List" } else { "" }
        )
    };
    let prompts = [
        "Move invoices to the new tax rules and keep old ones readable",
        "Now add an export to CSV, with the currency in its own column",
        "The totals are off by a cent in some rows, find out why and fix it",
    ];
    let mut t = 0.0;
    let mut n = 0;
    for (p, prompt) in prompts.iter().enumerate() {
        w.prompt(t, prompt);
        t += 2.0;
        w.say(t, "Looking at how totals are worked out now");
        for h in 0..3 {
            let id = format!("h{p}{h}");
            let kind = ["Explore", "test-writer", "general-purpose"][h];
            w.helper(
                t + 6.0 + h as f64,
                &id,
                kind,
                [
                    "Find every place that rounds",
                    "Cover the edge cases",
                    "Update the guide",
                ][h],
            );
            for k in 0..9 {
                let s = t + 10.0 + k as f64 * 14.0 + h as f64 * 3.0;
                let f = path(n * 3 + h * 5 + k);
                if k % 3 == 2 {
                    w.write(s, s + 0.2, Some(&id), &f, &body(n + k, 6 + k * 3));
                } else {
                    w.read(s, s + 0.4, Some(&id), &f);
                }
            }
            w.push(
                t + 150.0 + h as f64 * 12.0,
                None,
                EventKind::SubagentStop { agent_id: id },
            );
        }
        for k in 0..58 {
            t += 2.0 + (k % 7) as f64 * 1.1;
            n += 1;
            match k % 9 {
                0 | 1 | 5 => w.read(t, t + 0.3, None, &path(n)),
                2 => w.grep(
                    t,
                    t + 0.5,
                    None,
                    ["roundTo\\(", "taxRate", "toFixed\\(2\\)"][n % 3],
                ),
                3 | 4 | 7 => w.write(t, t + 0.2, None, &path(n), &body(n, 8 + n % 40)),
                6 => {
                    let bad = k % 27 == 6;
                    let out = if bad {
                        "FAIL tests/tax.test.ts\nTests:       2 failed, 118 passed, 120 total\n"
                    } else {
                        "PASS tests/tax.test.ts\nTests:       120 passed, 120 total\n"
                    };
                    w.run(
                        t,
                        t + 3.5,
                        None,
                        "npm test -- --runInBand tests/tax.test.ts",
                        "Run the tax tests",
                        !bad,
                        out,
                    );
                    t += 3.5;
                }
                _ => w.say(
                    t,
                    "Old invoices keep their own rate, so the rate has to live on the row",
                ),
            }
        }
        t += 4.0;
        w.say(
            t,
            "Done: totals now round once, at the end, and every test passes.",
        );
        t += 0.5;
        w.end(t, false);
        t += 40.0;
    }
}

/// `rows` lines of plain code that differ with `seed`.
fn body(seed: usize, rows: usize) -> String {
    use std::fmt::Write as _;
    let mut s = String::from("import { rate } from \"./rates\";\n\n");
    for i in 0..rows {
        let _ = writeln!(
            s,
            "export const line{}_{i} = (n: number) => rate(n, {}) * {};",
            seed,
            i * 3 + seed,
            i + 1
        );
    }
    s
}

fn messy(w: &mut Writer) {
    let deep = "packages/very-long-workspace-name/src/components/settings/appearance/__tests__/ThemePreferenceSynchronisationProvider.integration.test.tsx";
    w.prompt(0.0, "\u{8bf7}\u{5e2e}\u{6211}\u{4fee}\u{590d}\u{8bbe}\u{7f6e}\u{9875}\u{9762} and also please have a look at why the build takes so long on the slow machine, it has been like this since the last upgrade and nobody knows why");
    w.read(2.0, 2.2, None, deep);
    w.write(4.0, 4.2, None, deep, &body(1, 900));
    w.write(
        9.0,
        9.2,
        None,
        "notes/\u{0440}\u{0435}\u{043b}\u{0438}\u{0437} \u{2116}4.md",
        "# \u{0420}\u{0435}\u{043b}\u{0438}\u{0437}\n\n\u{1f680} ok\n",
    );
    w.run(12.0, 14.0, None, "cargo test --workspace --all-features -- --nocapture --test-threads=1 2>&1 | tee target/log.txt && echo finished", "", false, "\u{1b}[31merror[E0308]\u{1b}[0m: mismatched types\n  --> src/main.rs:4:9\n   |\n4  |         1u8\n   |         ^^^ expected `u16`, found `u8`\n");
    let id = w.start(
        16.0,
        None,
        "mcp__blender__execute_python_code",
        "Render the scene at half size",
        json!({ "code": "bpy.ops.render.render()" }),
    );
    w.stop(
        21.0,
        None,
        &id,
        "mcp__blender__execute_python_code",
        false,
        "Timed out",
        None,
    );
    for i in 0..7 {
        w.helper(
            22.0 + f64::from(i) * 0.3,
            &format!("m{i}"),
            if i % 2 == 0 {
                "general-purpose"
            } else {
                "a-reviewer-with-a-really-long-name"
            },
            "Check one part of the change and say what is wrong with it in detail",
        );
        w.read(
            25.0 + f64::from(i),
            25.4 + f64::from(i),
            Some(&format!("m{i}")),
            &format!("src/part{i}.rs"),
        );
    }
    w.run(34.0, 34.4, None, "ls", "", true, "");
    w.end(40.0, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::story::{Kind, Mood, Scope, Source, Story, TestCache};

    fn story(s: Scene, t: f64, scope: Scope) -> Story {
        story_later(s, t, t, scope)
    }

    /// The session up to second `t`, looked at in second `now`.
    fn story_later(s: Scene, t: f64, now: f64, scope: Scope) -> Story {
        let m = model_at(&s.events(), t);
        let key = s.session();
        let src = Source {
            live: &m,
            shown: &m,
            session: &key,
            scope,
            now_ms: ms(now),
            replay: false,
        };
        Story::build(&src, &mut TestCache::default()).unwrap()
    }

    #[test]
    fn a_task_left_open_is_never_called_finished() {
        for hours in [0.2, 5.0] {
            let late = hours * 3600.0;
            let s = story_later(Scene::Asks, 8.0, late, Scope::Task);
            assert_eq!((s.mood, s.asleep), (Mood::Needs, true));
            assert_eq!(s.needs.as_ref().unwrap().what, LONG_COMMAND);
            let s = story_later(Scene::Harbor, 20.0, late, Scope::Task);
            assert_eq!((s.mood, s.quiet, s.asleep), (Mood::Working, true, true));
            assert!(s.reply.is_empty());
            let s = story_later(Scene::Harbor, 62.0, late, Scope::Task);
            assert_eq!((s.mood, s.quiet, s.asleep), (Mood::Done, false, false));
        }
        let s = story_later(Scene::Asks, 8.0, 30.0, Scope::Task);
        assert_eq!((s.mood, s.asleep), (Mood::Needs, false));
    }

    #[test]
    fn the_harbor_session_tells_its_story() {
        let s = story(Scene::Harbor, 20.0, Scope::Task);
        assert_eq!(s.mood, Mood::Working);
        assert_eq!(s.prompt, "Add dark mode to the settings page");
        assert_eq!(s.project, "harbor-web");
        let names: Vec<_> = s.agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Claude", "Tests", "Docs"]);
        assert_eq!(s.agents[1].task, "Write tests for the toggle");
        assert_eq!(s.totals.helpers, 2);
        assert_eq!(
            s.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            [
                "src/theme.ts",
                "src/Settings.tsx",
                "tests/settings.test.tsx",
                "docs/settings.md",
                "tests/toggle.test.tsx",
            ]
        );
        let search = s.steps.iter().find(|s| s.kind == Kind::Search).unwrap();
        assert_eq!(search.results, Some(6));
        assert_eq!(search.result, "6 results");
        assert_eq!(s.codes[s.agents[0].code.unwrap()].name, "theme.ts");
        let spawn = s.steps.iter().find(|s| s.kind == Kind::Spawn).unwrap();
        assert_eq!(spawn.spawned, Some(1));

        let s = story(Scene::Harbor, 35.0, Scope::Task);
        let t = s.term.as_ref().unwrap();
        assert_eq!(
            (t.ok, t.tests.unwrap().failed, t.tests.unwrap().passed),
            (Some(false), 1, 41)
        );

        let s = story(Scene::Harbor, 45.0, Scope::Task);
        assert_eq!(s.mood, Mood::Needs);
        let n = s.needs.as_ref().unwrap();
        assert_eq!(
            (n.ask.as_str(), n.what.as_str()),
            ("Allow this command?", "npm run build")
        );
        assert_eq!(n.why, "Checks that the real build still works");
        assert!(n.permission && n.step.is_some());

        // A failure says what the agent said of it; a long command stays whole.
        let s = story(Scene::Failed, 22.0, Scope::Task);
        assert_eq!(s.mood, Mood::Failed);
        assert!(
            s.reply.starts_with("The database is not running"),
            "{}",
            s.reply
        );
        let s = story(Scene::Asks, 8.0, Scope::Task);
        assert_eq!(s.needs.as_ref().unwrap().what, LONG_COMMAND);

        let s = story(Scene::Harbor, 62.0, Scope::Task);
        assert_eq!(s.mood, Mood::Done);
        assert!(s.reply.starts_with("Dark mode is in."), "{}", s.reply);
        assert_eq!(s.steps.last().unwrap().kind, Kind::Reply);
        assert_eq!(s.elapsed_ms(), 58_000);
        assert_eq!(s.totals.tests.unwrap().passed, 42);
        assert!(s.agents.iter().all(crate::story::Agent::done));
    }

    #[test]
    fn a_long_chat_is_one_task_or_all_of_it() {
        let all = Scene::Long.events();
        #[allow(clippy::cast_precision_loss)]
        let end = (all.last().unwrap().ts_ms - BASE_MS) as f64 / 1000.0;
        let task = story(Scene::Long, end, Scope::Task);
        let chat = story(Scene::Long, end, Scope::Chat);
        assert!(task.steps.len() > 60, "{}", task.steps.len());
        assert!(chat.steps.len() > 230, "{}", chat.steps.len());
        assert_eq!(task.agents.len(), 4);
        assert_eq!(chat.agents.len(), 10);
        assert!(chat.files.len() >= 40, "{}", chat.files.len());
        assert!(chat.steps.windows(2).all(|w| w[0].seq <= w[1].seq));
    }

    #[test]
    fn looking_back_keeps_what_comes_after() {
        let all = Scene::Harbor.events();
        let live = model_at(&all, 62.0);
        let shown = model_at(&all, 20.0);
        let key = Scene::Harbor.session();
        let src = Source {
            live: &live,
            shown: &shown,
            session: &key,
            scope: Scope::Task,
            now_ms: ms(20.0),
            replay: true,
        };
        let s = Story::build(&src, &mut TestCache::default()).unwrap();
        assert_eq!(s.mood, Mood::Working);
        assert!(s.ahead.iter().any(|a| a.target == "useTheme.ts"));
        assert!(
            s.ahead
                .iter()
                .all(|a| s.steps.iter().all(|b| b.seq != a.seq))
        );
        assert!(s.cursor() > 0.2 && s.cursor() < 0.6, "{}", s.cursor());
    }

    #[test]
    fn messy_sessions_are_read_without_surprises() {
        for t in [0.0, 3.0, 5.0, 13.0, 15.0, 20.0, 24.0, 30.0, 41.0] {
            let s = story(Scene::Messy, t, Scope::Task);
            assert!(
                s.steps
                    .iter()
                    .all(|x| x.agent < s.agents.len() && x.file.is_none_or(|f| f < s.files.len()))
            );
            assert!(
                s.codes
                    .iter()
                    .all(|c| c.changed.0 <= c.changed.1 && c.changed.1 <= c.lines.len())
            );
        }
        let s = story(Scene::Messy, 41.0, Scope::Task);
        assert_eq!(s.mood, Mood::Stopped);
        assert_eq!(story(Scene::Fresh, 1.0, Scope::Task).mood, Mood::Empty);
        assert_eq!(story(Scene::Tiny, 5.0, Scope::Task).mood, Mood::Done);
    }
}
