//! End-to-end tests of the `glassbox` binary.
//!
//! Every test runs the real binary with all config locations redirected into a temp dir
//! (`GLASSBOX_CLAUDE_DESKTOP_CONFIG`, `CLAUDE_CONFIG_DIR`, `GLASSBOX_DATA_DIR`, `GLASSBOX_SOCKET`,
//! plus HOME/APPDATA/... for good measure) and a `PATH` that only contains what the test puts
//! there. The user's real Claude configuration is never read or written.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct Sandbox {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    desktop: PathBuf,
    claude_dir: PathBuf,
    bin: PathBuf,
    path_dir: PathBuf,
    socket: String,
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

impl Sandbox {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let bin = root.join("bin dir");
        fs::create_dir_all(&bin).unwrap();
        for name in [
            "glassbox",
            "glassbox-app",
            "glassbox-mcp",
            "glassbox-proxy",
            "glassbox-hook",
        ] {
            fs::write(bin.join(exe(name)), "fake binary").unwrap();
        }
        let path_dir = root.join("path");
        fs::create_dir_all(&path_dir).unwrap();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let socket = if cfg!(windows) {
            format!("glassbox-test-{}-{n}", std::process::id())
        } else {
            root.join(format!("gb-{n}.sock"))
                .to_string_lossy()
                .into_owned()
        };
        Self {
            desktop: root.join("Claude").join("claude_desktop_config.json"),
            claude_dir: root.join(".claude"),
            bin,
            path_dir,
            socket,
            root,
            _tmp: tmp,
        }
    }

    fn settings(&self) -> PathBuf {
        self.claude_dir.join("settings.json")
    }

    /// Codex's home in the sandbox (not created: Codex is not "installed" until a test makes it).
    fn codex_home(&self) -> PathBuf {
        self.root.join(".codex")
    }

    /// DeepSeek Harness's home in the sandbox.
    fn dsh_home(&self) -> PathBuf {
        self.root.join(".dsh")
    }

    /// Codewhale's config file in the sandbox.
    fn codewhale_config(&self) -> PathBuf {
        self.root.join(".codewhale").join("config.toml")
    }

    fn codex_skill(&self) -> PathBuf {
        self.root
            .join(".agents")
            .join("skills")
            .join("glassbox")
            .join("SKILL.md")
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_glassbox"));
        c.args(args)
            .env("GLASSBOX_CLAUDE_DESKTOP_CONFIG", &self.desktop)
            .env("CLAUDE_CONFIG_DIR", &self.claude_dir)
            .env("GLASSBOX_DATA_DIR", self.root.join("data"))
            .env("GLASSBOX_SOCKET", &self.socket)
            .env("PATH", &self.path_dir)
            .env("HOME", self.root.join("home"))
            .env("USERPROFILE", self.root.join("home"))
            .env("APPDATA", self.root.join("appdata"))
            .env("LOCALAPPDATA", self.root.join("localappdata"))
            .env("XDG_CONFIG_HOME", self.root.join("xdg"))
            // Never the real `~/.codex` or `~/.agents` (on Windows the home directory does not
            // follow `USERPROFILE`).
            .env("CODEX_HOME", self.codex_home())
            .env("GLASSBOX_AGENTS_DIR", self.root.join(".agents"))
            // Nor the real `~/.dsh` or `~/.codewhale`.
            .env("DSH_HOME", self.dsh_home())
            .env("GLASSBOX_CODEWHALE_CONFIG", self.codewhale_config())
            // Nor the machine's real `claude` in `~/.local/bin`.
            .env("GLASSBOX_CLAUDE_BIN_DIR", self.root.join("claude-bin"))
            .env("GLASSBOX_AUTOLAUNCH", "0");
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }

    fn run_ok(&self, args: &[&str]) -> String {
        let o = self.run(args);
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        assert!(
            o.status.success(),
            "glassbox {args:?} failed\nstdout:\n{out}\nstderr:\n{}",
            String::from_utf8_lossy(&o.stderr)
        );
        out
    }

    fn bin_arg(&self) -> String {
        self.bin.to_string_lossy().into_owned()
    }

    fn mcp_path(&self) -> String {
        self.bin
            .join(exe("glassbox-mcp"))
            .to_string_lossy()
            .into_owned()
    }

    fn hook_path(&self) -> String {
        self.bin
            .join(exe("glassbox-hook"))
            .to_string_lossy()
            .into_owned()
    }

    fn proxy_path(&self) -> String {
        self.bin
            .join(exe("glassbox-proxy"))
            .to_string_lossy()
            .into_owned()
    }

    fn backups(&self, file: &Path) -> usize {
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        fs::read_dir(file.parent().unwrap())
            .map(|rd| {
                rd.filter_map(Result::ok)
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .starts_with(&format!("{name}.glassbox-backup-"))
                    })
                    .count()
            })
            .unwrap_or(0)
    }
}

fn read_json(p: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
}

fn pretty(v: &Value) -> String {
    let mut s = serde_json::to_string_pretty(v).unwrap();
    s.push('\n');
    s
}

#[test]
fn version_flag() {
    let sb = Sandbox::new();
    let out = sb.run_ok(&["--version"]);
    assert!(out.contains(env!("CARGO_PKG_VERSION")));
}

/// The release's version is the same everywhere a user sees it: the binaries (the workspace
/// version), the plugin and `.mcpb` manifests, and the newest released CHANGELOG entry (an
/// `Unreleased` section above it collects the next release's changes).
#[test]
fn versions_agree_with_the_workspace() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let version = env!("CARGO_PKG_VERSION");
    for manifest in [
        "packaging/claude-code-plugin/.claude-plugin/plugin.json",
        "packaging/mcpb/manifest.json",
    ] {
        let text = fs::read_to_string(root.join(manifest)).unwrap();
        let doc: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["version"], version, "{manifest}");
    }
    let changelog = fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
    // The next release's notes may sit above, as "## [x.y.z] - Unreleased", before its bump.
    let newest = changelog
        .lines()
        .find(|l| l.starts_with("## [") && !l.trim_end().ends_with("Unreleased"))
        .expect("a release heading");
    assert!(
        newest.starts_with(&format!("## [{version}]")),
        "newest CHANGELOG entry {newest:?} is not {version}"
    );
}

#[test]
fn install_fresh_creates_configs_and_is_idempotent() {
    let sb = Sandbox::new();
    let bin = sb.bin_arg();
    let out = sb.run_ok(&["install", "--bin-dir", &bin]);
    // No `claude` on PATH: the command is printed for the user.
    assert!(
        out.contains("claude mcp add --scope user glassbox --"),
        "{out}"
    );

    let desk = read_json(&sb.desktop);
    assert_eq!(
        desk["mcpServers"]["glassbox"],
        json!({"command": sb.mcp_path(), "args": [], "env": {"GLASSBOX_AUTOLAUNCH": "1"}})
    );
    let settings = read_json(&sb.settings());
    for event in [
        "SessionStart",
        "SessionEnd",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "SubagentStart",
        "SubagentStop",
        "Notification",
        "Stop",
    ] {
        let groups = settings["hooks"][event].as_array().unwrap();
        assert_eq!(groups.len(), 1, "{event}");
        let h = &groups[0]["hooks"][0];
        assert_eq!(h["command"], sb.hook_path());
        // Claude Code waits for the prompt hook only: it reports what `/glassbox on` did.
        if event == "UserPromptSubmit" {
            assert_eq!(h.get("async"), None);
            assert_eq!(h["timeout"], 10);
        } else {
            assert_eq!(h["async"], true);
        }
        assert_eq!(h["type"], "command");
    }
    // MessageDisplay sits on Claude Code's text-render path: opt-in only.
    assert!(settings["hooks"].get("MessageDisplay").is_none());
    let desk_text = fs::read_to_string(&sb.desktop).unwrap();
    let settings_text = fs::read_to_string(sb.settings()).unwrap();
    assert!(desk_text.starts_with("{\n  \""), "two-space indentation");

    let out = sb.run_ok(&["install", "--bin-dir", &bin]);
    assert!(out.contains("already up to date"), "{out}");
    assert!(!out.contains("restart Claude Desktop"), "{out}");
    assert_eq!(fs::read_to_string(&sb.desktop).unwrap(), desk_text);
    assert_eq!(fs::read_to_string(sb.settings()).unwrap(), settings_text);
    assert_eq!(sb.backups(&sb.desktop), 0);
    assert_eq!(sb.backups(&sb.settings()), 0);

    // An upgrade: the installer replaced the binaries but the config is unchanged. A running
    // Claude Desktop keeps the old glassbox-mcp until it restarts, so that step is listed.
    let out = sb.run_ok(&["install", "--bin-dir", &bin, "--binaries-replaced"]);
    assert!(out.contains("already up to date"), "{out}");
    assert!(
        out.contains("restart Claude Desktop") && out.contains("runs the new GlassBox version"),
        "{out}"
    );
    assert_eq!(fs::read_to_string(&sb.desktop).unwrap(), desk_text);
}

#[test]
fn install_preserves_existing_config_and_uninstall_restores_it() {
    let sb = Sandbox::new();
    let desk_original = json!({
        "globalShortcut": "Ctrl+Space",
        "mcpServers": {
            "blender": {"command": "uvx", "args": ["blender-mcp"], "env": {"BLENDER_PORT": "9876"}},
            "remote": {"url": "https://example.com/mcp"}
        },
        "zzz": {"unknown": [1, 2, 3]}
    });
    let settings_original = json!({
        "model": "opus",
        "hooks": {
            "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "guard.sh"}]}]
        },
        "permissions": {"allow": []}
    });
    fs::create_dir_all(sb.desktop.parent().unwrap()).unwrap();
    fs::create_dir_all(&sb.claude_dir).unwrap();
    fs::write(&sb.desktop, pretty(&desk_original)).unwrap();
    fs::write(sb.settings(), pretty(&settings_original)).unwrap();

    let bin = sb.bin_arg();
    sb.run_ok(&["install", "--bin-dir", &bin]);
    let desk = read_json(&sb.desktop);
    let keys: Vec<&String> = desk.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["globalShortcut", "mcpServers", "zzz"]);
    let servers: Vec<&String> = desk["mcpServers"].as_object().unwrap().keys().collect();
    assert_eq!(servers, ["blender", "remote", "glassbox"]);
    let settings = read_json(&sb.settings());
    assert_eq!(
        settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        "guard.sh"
    );
    assert_eq!(sb.backups(&sb.desktop), 1);
    assert_eq!(sb.backups(&sb.settings()), 1);

    sb.run_ok(&["wrap", "blender", "--bin-dir", &bin]);
    assert_eq!(
        read_json(&sb.desktop)["mcpServers"]["blender"]["command"],
        sb.proxy_path()
    );

    // Uninstall removes our entries and unwraps: byte-identical to the original files.
    sb.run_ok(&["uninstall"]);
    assert_eq!(
        fs::read_to_string(&sb.desktop).unwrap(),
        pretty(&desk_original)
    );
    assert_eq!(
        fs::read_to_string(sb.settings()).unwrap(),
        pretty(&settings_original)
    );
}

#[test]
fn dry_run_changes_nothing() {
    let sb = Sandbox::new();
    fs::create_dir_all(sb.desktop.parent().unwrap()).unwrap();
    fs::write(&sb.desktop, "{\n  \"mcpServers\": {}\n}\n").unwrap();
    let bin = sb.bin_arg();
    let out = sb.run_ok(&["install", "--dry-run", "--bin-dir", &bin]);
    assert!(out.contains("would change"), "{out}");
    assert!(out.contains("+    \"glassbox\": {"), "{out}");
    assert!(out.contains("Dry run"), "{out}");
    assert_eq!(
        fs::read_to_string(&sb.desktop).unwrap(),
        "{\n  \"mcpServers\": {}\n}\n"
    );
    assert!(!sb.settings().exists());
    assert_eq!(sb.backups(&sb.desktop), 0);
}

#[test]
fn invalid_config_is_reported_and_untouched() {
    let sb = Sandbox::new();
    fs::create_dir_all(sb.desktop.parent().unwrap()).unwrap();
    fs::write(&sb.desktop, "{ \"mcpServers\": { ,").unwrap();
    let bin = sb.bin_arg();
    let o = sb.run(&["install", "--desktop", "--bin-dir", &bin]);
    assert!(!o.status.success());
    assert_eq!(
        fs::read_to_string(&sb.desktop).unwrap(),
        "{ \"mcpServers\": { ,"
    );
    assert_eq!(sb.backups(&sb.desktop), 0);
}

#[test]
fn install_fails_cleanly_without_binaries() {
    let sb = Sandbox::new();
    let empty = sb.root.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let o = sb.run(&["install", "--bin-dir", &empty.to_string_lossy()]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("glassbox-mcp not found"), "{err}");
    assert!(!sb.desktop.exists());
}

#[test]
fn no_hooks_and_code_only() {
    let sb = Sandbox::new();
    let bin = sb.bin_arg();
    sb.run_ok(&["install", "--code", "--no-hooks", "--bin-dir", &bin]);
    assert!(!sb.settings().exists());
    assert!(!sb.desktop.exists());
    // Re-running the installer (an upgrade) keeps that choice.
    let out = sb.run_ok(&["install", "--code", "--bin-dir", &bin]);
    assert!(out.contains("earlier `--no-hooks` install"), "{out}");
    assert!(!sb.settings().exists());
    // `--hooks` changes it.
    sb.run_ok(&["install", "--code", "--hooks", "--bin-dir", &bin]);
    assert!(sb.settings().exists());
    assert!(!sb.desktop.exists());
    // ... for good.
    sb.run_ok(&["install", "--code", "--bin-dir", &bin]);
    assert!(read_json(&sb.settings())["hooks"]["Stop"].is_array());
    // Uninstalling forgets the choice.
    sb.run_ok(&["install", "--code", "--no-hooks", "--bin-dir", &bin]);
    sb.run_ok(&["uninstall", "--code"]);
    sb.run_ok(&["install", "--code", "--bin-dir", &bin]);
    assert!(read_json(&sb.settings())["hooks"]["Stop"].is_array());
}

#[test]
fn stream_text_is_opt_in_and_kept_on_reinstall() {
    let sb = Sandbox::new();
    let bin = sb.bin_arg();
    sb.run_ok(&["install", "--code", "--stream-text", "--bin-dir", &bin]);
    let settings = read_json(&sb.settings());
    assert_eq!(
        settings["hooks"]["MessageDisplay"][0]["hooks"][0]["command"],
        sb.hook_path()
    );
    let out = sb.run_ok(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    assert!(out.contains("hooks installed for all 12 events"), "{out}");
    assert!(out.contains("live assistant text: on"), "{out}");

    // Installing again without the flag (an upgrade) keeps it.
    let out = sb.run_ok(&["install", "--code", "--bin-dir", &bin]);
    assert!(out.contains("live assistant text stays on"), "{out}");
    assert!(out.contains("already up to date"), "{out}");
    assert!(read_json(&sb.settings())["hooks"]["MessageDisplay"].is_array());

    // `--no-stream-text` takes the MessageDisplay hook out.
    sb.run_ok(&["install", "--code", "--no-stream-text", "--bin-dir", &bin]);
    let settings = read_json(&sb.settings());
    assert!(settings["hooks"].get("MessageDisplay").is_none());
    assert!(settings["hooks"]["Stop"].is_array());
    let out = sb.run_ok(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    assert!(out.contains("hooks installed for all 11 events"), "{out}");
    assert!(out.contains("live assistant text: off"), "{out}");
}

#[test]
fn doctor_accepts_claude_code_plugin() {
    let sb = Sandbox::new();
    let bin = sb.bin_arg();
    fs::create_dir_all(&sb.claude_dir).unwrap();
    fs::write(
        sb.settings(),
        pretty(&json!({"enabledPlugins": {"glassbox@glassbox": true}})),
    )
    .unwrap();
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    assert!(
        out.contains("GlassBox plugin enabled (glassbox@glassbox)"),
        "{out}"
    );
    assert!(!out.contains("not connected to any Claude app"), "{out}");
    // (The DeepSeek Harness section's `glassbox install --dsh` is another agent's setup.)
    assert!(
        !out.lines()
            .any(|l| l.contains("glassbox install") && !l.contains("glassbox install --dsh")),
        "never advise the duplicating route: {out}"
    );
    // The plugin runs glassbox-hook / glassbox-mcp from PATH; the sandbox PATH has neither.
    assert!(out.contains("glassbox-hook is not on PATH"), "{out}");

    // Install leaves Claude Code to the plugin rather than duplicate its hooks.
    let o = sb.run(&["install", "--code", "--bin-dir", &bin]);
    let install_out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{install_out}");
    assert!(
        install_out.contains("GlassBox Claude Code plugin (glassbox@glassbox) is enabled"),
        "{install_out}"
    );
    assert_eq!(
        read_json(&sb.settings()),
        json!({"enabledPlugins": {"glassbox@glassbox": true}}),
        "{install_out}"
    );

    // Plugin and settings hooks together (installed before the plugin was enabled): flagged as
    // duplicates.
    fs::write(sb.settings(), "{}").unwrap();
    sb.run_ok(&["install", "--code", "--bin-dir", &bin]);
    let mut settings = read_json(&sb.settings());
    settings["enabledPlugins"] = json!({"glassbox@glassbox": true});
    fs::write(sb.settings(), pretty(&settings)).unwrap();
    let out = sb.run_ok(&["install", "--code", "--bin-dir", &bin]);
    assert!(out.contains("still has GlassBox hooks"), "{out}");
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("every event is forwarded twice"), "{out}");
    assert!(out.contains("glassbox uninstall --code"), "{out}");
    assert!(!out.contains("Run `glassbox install"), "{out}");

    // `glassbox uninstall --code` resolves it and keeps the plugin setting.
    sb.run_ok(&["uninstall", "--code"]);
    let settings = read_json(&sb.settings());
    assert_eq!(
        settings,
        json!({"enabledPlugins": {"glassbox@glassbox": true}})
    );
    let out = sb.run_ok(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    assert!(!out.contains("forwarded twice"), "{out}");
}

#[test]
fn doctor_accepts_desktop_extension() {
    let sb = Sandbox::new();
    let bin = sb.bin_arg();
    let config_dir = sb.desktop.parent().unwrap().to_path_buf();
    let ext = config_dir
        .join("Claude Extensions")
        .join("local.mcpb.glassbox-contributors.glassbox");
    fs::create_dir_all(&ext).unwrap();
    fs::write(
        ext.join("manifest.json"),
        pretty(&json!({"manifest_version": "0.3", "name": "glassbox", "version": "0.1.0"})),
    )
    .unwrap();
    let entry = |cfg: &Value| {
        cfg["mcpServers"]
            .get("glassbox")
            .map(|g| g["command"].as_str().unwrap().to_owned())
    };

    // Claude Desktop has written no settings for the extension and its server binary is not
    // there (a folder left behind by a removed extension, say): it may provide no server, so
    // doctor does not count it and install adds mcpServers.glassbox.
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        out.contains("do not confirm it is enabled and complete"),
        "{out}"
    );
    assert!(
        !out.contains("GlassBox extension (.mcpb) installed"),
        "{out}"
    );
    let out = sb.run_ok(&["install", "--desktop", "--bin-dir", &bin]);
    assert!(out.contains("added mcpServers.glassbox"), "{out}");
    assert!(!out.contains("is installed and provides it"), "{out}");
    assert!(out.contains("restart Claude Desktop"), "{out}");
    assert_eq!(entry(&read_json(&sb.desktop)), Some(sb.mcp_path()), "{out}");
    // doctor agrees: that entry is the server, not a second one to remove.
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    assert!(out.contains("kept as the GlassBox server"), "{out}");
    assert!(!out.contains("lists two GlassBox servers"), "{out}");
    assert!(!out.contains("glassbox uninstall --desktop"), "{out}");
    assert!(!out.contains("not connected to any Claude app"), "{out}");

    // The kept entry runs a glassbox-mcp that is gone (the install folder moved): install
    // points it at this install's binary, and asks for a restart.
    fs::write(
        &sb.desktop,
        pretty(&json!({"mcpServers": {"glassbox": {"command": "/gone/glassbox-mcp", "args": []}}})),
    )
    .unwrap();
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("(file does not exist)"), "{out}");
    assert!(out.contains("Re-run `glassbox install --desktop`"), "{out}");
    let out = sb.run_ok(&["install", "--desktop", "--bin-dir", &bin]);
    assert!(out.contains("kept mcpServers.glassbox"), "{out}");
    assert!(out.contains("restart Claude Desktop"), "{out}");
    assert_eq!(entry(&read_json(&sb.desktop)), Some(sb.mcp_path()), "{out}");

    // An earlier release removed the entry because of that folder: doctor flags the missing
    // server, and install adds it back.
    fs::write(&sb.desktop, pretty(&json!({"mcpServers": {}}))).unwrap();
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("GlassBox MCP server not registered"), "{out}");
    assert!(out.contains("Run `glassbox install --desktop`"), "{out}");
    let out = sb.run_ok(&["install", "--desktop", "--bin-dir", &bin]);
    assert!(out.contains("added mcpServers.glassbox"), "{out}");
    assert_eq!(entry(&read_json(&sb.desktop)), Some(sb.mcp_path()), "{out}");

    // Enabled in Claude Desktop's settings, but its server binary is missing: still not
    // confirmed, and the (current) entry is left as it is.
    let settings_dir = config_dir.join("Claude Extensions Settings");
    let ext_settings = settings_dir.join("local.mcpb.glassbox-contributors.glassbox.json");
    fs::create_dir_all(&settings_dir).unwrap();
    fs::write(&ext_settings, "{\"isEnabled\": true}").unwrap();
    let before = fs::read(&sb.desktop).unwrap();
    let out = sb.run_ok(&["install", "--desktop", "--bin-dir", &bin]);
    assert!(out.contains("kept mcpServers.glassbox"), "{out}");
    assert!(!out.contains("restart Claude Desktop"), "{out}");
    assert_eq!(fs::read(&sb.desktop).unwrap(), before, "{out}");

    // With the server binary the manifest names, the extension is known to run, and the
    // entry is a second GlassBox server.
    fs::write(
        ext.join("manifest.json"),
        pretty(&json!({
            "manifest_version": "0.3",
            "name": "glassbox",
            "version": "0.1.0",
            "server": {"type": "binary", "entry_point": "server/glassbox-mcp"}
        })),
    )
    .unwrap();
    fs::create_dir_all(ext.join("server")).unwrap();
    fs::write(ext.join("server").join(exe("glassbox-mcp")), "").unwrap();
    let out = sb.run_ok(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    assert!(
        out.contains("GlassBox extension (.mcpb) installed"),
        "{out}"
    );
    assert!(out.contains("lists two GlassBox servers"), "{out}");
    assert!(out.contains("glassbox uninstall --desktop"), "{out}");
    assert!(!out.contains("Run `glassbox install --desktop`"), "{out}");

    // Install removes that second server (the file is backed up first), and says so.
    let out = sb.run_ok(&["install", "--desktop", "--dry-run", "--bin-dir", &bin]);
    assert!(out.contains("would remove mcpServers.glassbox"), "{out}");
    assert!(entry(&read_json(&sb.desktop)).is_some());
    let backups = sb.backups(&sb.desktop);
    let out = sb.run_ok(&["install", "--desktop", "--bin-dir", &bin]);
    assert!(out.contains("removed mcpServers.glassbox"), "{out}");
    assert!(
        out.contains("the GlassBox extension (.mcpb) is installed"),
        "{out}"
    );
    assert_eq!(entry(&read_json(&sb.desktop)), None, "{out}");
    assert_eq!(sb.backups(&sb.desktop), backups + 1, "{out}");
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    assert!(!out.contains("lists two GlassBox servers"), "{out}");
    assert!(
        out.contains("the GlassBox extension provides the server"),
        "{out}"
    );
    assert!(!out.contains("install --desktop"), "{out}");
    assert!(!out.contains("not connected to any Claude app"), "{out}");
    let out = sb.run_ok(&["install", "--desktop", "--bin-dir", &bin]);
    assert!(!out.contains("removed mcpServers.glassbox"), "{out}");
    // The extension runs its own copy of glassbox-mcp: replacing this install's binaries does
    // not call for a restart.
    let out = sb.run_ok(&[
        "install",
        "--desktop",
        "--bin-dir",
        &bin,
        "--binaries-replaced",
    ]);
    assert!(!out.contains("restart Claude Desktop"), "{out}");

    // A folder left behind by an older extension id that sorts first does not outvote the
    // confirmed extension: no server is added back.
    let old = config_dir.join("Claude Extensions").join("a.old.glassbox");
    fs::create_dir_all(&old).unwrap();
    fs::write(
        old.join("manifest.json"),
        pretty(&json!({"manifest_version": "0.3", "name": "glassbox", "version": "0.0.1"})),
    )
    .unwrap();
    let out = sb.run_ok(&["install", "--desktop", "--bin-dir", &bin]);
    assert!(out.contains("is installed and provides it"), "{out}");
    assert!(!out.contains("added mcpServers.glassbox"), "{out}");
    assert_eq!(entry(&read_json(&sb.desktop)), None, "{out}");
    let out = sb.run_ok(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    assert!(
        out.contains("the GlassBox extension provides the server"),
        "{out}"
    );
    assert!(!out.contains("install --desktop"), "{out}");
    fs::remove_dir_all(&old).unwrap();

    // A disabled extension does not count.
    sb.run_ok(&["uninstall", "--desktop"]);
    fs::write(&ext_settings, "{\"isEnabled\": false}").unwrap();
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(out.contains("installed but disabled"), "{out}");
}

#[test]
fn wrap_unwrap_list() {
    let sb = Sandbox::new();
    fs::create_dir_all(sb.desktop.parent().unwrap()).unwrap();
    let original = json!({
        "mcpServers": {
            "fs": {"command": r"C:\Program Files\nodejs\npx.cmd", "args": ["-y", "@modelcontextprotocol/server-filesystem", "C:\\My Files"]},
            "blender": {"command": "uvx", "args": ["blender-mcp"]},
            "remote": {"type": "http", "url": "https://example.com/mcp"}
        }
    });
    fs::write(&sb.desktop, pretty(&original)).unwrap();
    let bin = sb.bin_arg();

    let out = sb.run_ok(&["wrap", "--all", "--bin-dir", &bin]);
    assert!(out.contains("fs: wrapped"), "{out}");
    assert!(out.contains("remote: skipped (remote server"), "{out}");
    let cfg = read_json(&sb.desktop);
    assert_eq!(
        cfg["mcpServers"]["fs"]["args"],
        json!([
            "--name",
            "fs",
            "--",
            r"C:\Program Files\nodejs\npx.cmd",
            "-y",
            "@modelcontextprotocol/server-filesystem",
            "C:\\My Files"
        ])
    );
    assert_eq!(
        cfg["mcpServers"]["remote"],
        original["mcpServers"]["remote"]
    );

    let out = sb.run_ok(&["wrap", "blender", "--bin-dir", &bin]);
    assert!(out.contains("already wrapped"), "{out}");

    let out = sb.run_ok(&["list"]);
    assert!(out.contains("wrapped"), "{out}");
    assert!(out.contains("uvx blender-mcp"), "{out}");
    assert!(out.contains("remote"), "{out}");

    sb.run_ok(&["unwrap", "fs"]);
    assert_eq!(
        read_json(&sb.desktop)["mcpServers"]["fs"],
        original["mcpServers"]["fs"]
    );
    sb.run_ok(&["unwrap", "--all"]);
    assert_eq!(fs::read_to_string(&sb.desktop).unwrap(), pretty(&original));

    let out = sb.run_ok(&["wrap", "nope", "--bin-dir", &bin]);
    assert!(out.contains("nope: not found"), "{out}");
}

#[test]
fn servers_wrapped_by_a_moved_install_follow_the_new_proxy() {
    let sb = Sandbox::new();
    fs::create_dir_all(sb.desktop.parent().unwrap()).unwrap();
    let old_proxy = sb.root.join("old").join(exe("glassbox-proxy"));
    let old_proxy = old_proxy.to_string_lossy().into_owned();
    let wrapped = |name: &str| json!({"command": old_proxy, "args": ["--name", name, "--", "uvx", name], "env": {"K": "v"}});
    fs::write(
        &sb.desktop,
        pretty(&json!({"mcpServers": {"a": wrapped("a"), "b": wrapped("b")}})),
    )
    .unwrap();
    let bin = sb.bin_arg();

    // `wrap` points a server wrapped elsewhere at this proxy instead of calling it done.
    let out = sb.run_ok(&["wrap", "a", "--bin-dir", &bin]);
    assert!(out.contains("proxy updated"), "{out}");
    let cfg = read_json(&sb.desktop);
    assert_eq!(cfg["mcpServers"]["a"]["command"], sb.proxy_path());
    assert_eq!(cfg["mcpServers"]["a"]["args"], wrapped("a")["args"]);
    assert_eq!(cfg["mcpServers"]["b"], wrapped("b"));

    // `install --desktop` moves the rest along with the GlassBox server.
    let out = sb.run_ok(&["install", "--desktop", "--bin-dir", &bin]);
    assert!(
        out.contains("wrapped server \"b\" now runs through"),
        "{out}"
    );
    let cfg = read_json(&sb.desktop);
    assert_eq!(cfg["mcpServers"]["b"]["command"], sb.proxy_path());
    assert_eq!(cfg["mcpServers"]["b"]["env"], json!({"K": "v"}));
    let out = sb.run_ok(&["wrap", "--all", "--bin-dir", &bin]);
    assert!(out.contains("a: already wrapped"), "{out}");
}

#[test]
fn wrap_with_explicit_config() {
    let sb = Sandbox::new();
    let other = sb.root.join("other.json");
    fs::write(
        &other,
        "{\"mcpServers\":{\"x\":{\"command\":\"x-server\"}}}",
    )
    .unwrap();
    let bin = sb.bin_arg();
    sb.run_ok(&[
        "wrap",
        "x",
        "--config",
        &other.to_string_lossy(),
        "--bin-dir",
        &bin,
    ]);
    assert_eq!(
        read_json(&other)["mcpServers"]["x"]["command"],
        sb.proxy_path()
    );
    assert!(!sb.desktop.exists());
    let missing = sb.root.join("missing.json");
    let o = sb.run(&["unwrap", "--all", "--config", &missing.to_string_lossy()]);
    assert!(!o.status.success());
}

#[test]
fn doctor_reports_health() {
    let sb = Sandbox::new();
    let bin = sb.bin_arg();
    let o = sb.run(&["doctor", "--bin-dir", &bin]);
    assert_eq!(o.status.code(), Some(1));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("not connected to any Claude app"), "{out}");

    sb.run_ok(&["install", "--bin-dir", &bin]);
    let o = sb.run(&["doctor", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    assert!(out.contains("hooks installed for all 11 events"), "{out}");
    assert!(out.contains("app is not running"), "{out}");

    // A hook path that no longer exists is a failure.
    fs::remove_file(sb.bin.join(exe("glassbox-hook"))).unwrap();
    let o = sb.run(&["doctor", "--bin-dir", &bin]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn demo_print_emits_valid_envelopes() {
    let sb = Sandbox::new();
    let out = sb.run_ok(&["demo", "--print", "--preview"]);
    let mut n = 0;
    let mut saw_scene = false;
    let mut saw_hook = false;
    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        let env = glassbox_core::protocol::Envelope::decode_line(line.as_bytes()).unwrap();
        assert_eq!(env.src, glassbox_core::protocol::Source::Demo);
        saw_scene |= env.payload["tool"] == "scene_apply";
        saw_hook |= env.payload.get("hook_event_name").is_some();
        n += 1;
    }
    assert!(n > 40, "{n}");
    assert!(saw_scene && saw_hook);
    // --preview wrote the landing page into the sandbox under GLASSBOX_DATA_DIR.
    let root = sb.root.join("data").join("preview").join("demo");
    assert!(root.join("index.html").is_file());
    assert!(root.join("app.js").is_file());
}

#[test]
fn demo_without_app_and_no_launch_fails() {
    let sb = Sandbox::new();
    let o = sb.run(&["demo", "--no-launch"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("not running"));
}

#[test]
fn demo_sends_over_ipc() {
    use glassbox_core::paths::Endpoint;
    use interprocess::local_socket::prelude::*;
    let sb = Sandbox::new();
    let endpoint = if cfg!(windows) {
        Endpoint::Namespaced(sb.socket.clone())
    } else {
        Endpoint::File(PathBuf::from(&sb.socket))
    };
    // The app's own listener options: the demo checks that the pipe is owned by the current user,
    // and a default-security pipe created by an elevated process is owned by Administrators.
    let listener = glassbox_core::ipc::bind_test_listener(&endpoint).unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(conn).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
    });
    let o = sb.run(&["demo", "--scenario", "city", "--speed", "50", "--no-launch"]);
    assert!(
        o.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let mut got = Vec::new();
    while let Ok(line) = rx.recv_timeout(Duration::from_secs(5)) {
        got.push(glassbox_core::protocol::Envelope::decode_line(line.as_bytes()).unwrap());
        if got.len() == 14 {
            break;
        }
    }
    // 7 status notes + 7 scene batches, in scripted order.
    assert_eq!(got.len(), 14);
    assert_eq!(got[0].payload["tool"], "status_note");
    assert_eq!(got[1].payload["tool"], "scene_apply");
    assert_eq!(got[1].payload["arguments"]["ops"][0]["op"], "clear");
    assert!(
        got.iter()
            .all(|e| e.server.as_deref() == Some("GlassBox demo"))
    );
}

/// Puts a fake `claude` on the sandbox PATH. It logs its arguments to `claude-args.txt`; `mcp get`
/// writes the folder it runs in to `get-cwd.txt` and prints `local-get.txt` of the folder it runs in when there is one (a project's own entry, which
/// Claude Code shows first), else `get.txt` (exit 0) when that file exists, else fails; `mcp add`
/// fails while the file `add-fails` exists; everything else succeeds.
fn fake_claude(sb: &Sandbox) {
    if cfg!(windows) {
        fs::write(
            sb.path_dir.join("claude.cmd"),
            "@echo off\r\n\
             echo %*>>\"%~dp0claude-args.txt\"\r\n\
             if \"%2\"==\"get\" goto get\r\n\
             if \"%2\"==\"add\" if exist \"%~dp0add-fails\" exit /b 1\r\n\
             exit /b 0\r\n\
             :get\r\n\
             echo %CD%>\"%~dp0get-cwd.txt\"\r\n\
             if exist \"%CD%\\local-get.txt\" (type \"%CD%\\local-get.txt\" & exit /b 0)\r\n\
             if not exist \"%~dp0get.txt\" exit /b 1\r\n\
             type \"%~dp0get.txt\"\r\n\
             exit /b 0\r\n",
        )
        .unwrap();
    } else {
        let script = sb.path_dir.join("claude");
        fs::write(
            &script,
            "#!/bin/sh\n\
             d=\"$(dirname \"$0\")\"\n\
             echo \"$@\" >> \"$d/claude-args.txt\"\n\
             case \"$2\" in\n\
             get) pwd > \"$d/get-cwd.txt\"\n\
                  [ -f local-get.txt ] && { cat local-get.txt; exit 0; }\n\
                  [ -f \"$d/get.txt\" ] || exit 1; cat \"$d/get.txt\"; exit 0 ;;\n\
             add) [ -f \"$d/add-fails\" ] && exit 1; exit 0 ;;\n\
             esac\n\
             exit 0\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

/// Runs `glassbox args...` with the fake `claude` of [`fake_claude`]; returns (success, stdout,
/// the `claude` calls made, one per line).
fn run_with_fake_claude(sb: &Sandbox, args: &[&str]) -> (bool, String, Vec<String>) {
    run_with_fake_claude_in(sb, None, args)
}

/// [`run_with_fake_claude`] with `glassbox` run in the folder `cwd`.
fn run_with_fake_claude_in(
    sb: &Sandbox,
    cwd: Option<&Path>,
    args: &[&str],
) -> (bool, String, Vec<String>) {
    let log = sb.path_dir.join("claude-args.txt");
    let _ = fs::remove_file(&log);
    let mut c = sb.cmd(args);
    if let Some(dir) = cwd {
        c.current_dir(dir);
    }
    // The shell script needs a PATH with `dirname` and `cat`; cmd.exe is found via the system
    // directory.
    if !cfg!(windows) {
        c.env(
            "PATH",
            std::env::join_paths([
                sb.path_dir.clone(),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
            ])
            .unwrap(),
        );
    }
    let o = c.output().unwrap();
    let out = format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let calls = fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .collect();
    (o.status.success(), out, calls)
}

#[test]
fn fake_claude_cli_is_invoked() {
    let sb = Sandbox::new();
    fake_claude(&sb);
    let bin = sb.bin_arg();
    let (ok, out, lines) =
        run_with_fake_claude(&sb, &["install", "--code", "--no-hooks", "--bin-dir", &bin]);
    assert!(ok, "{out}");
    assert!(out.contains("registered (user scope)"), "{out}");
    // Not registered yet: checked, then added (nothing removed).
    assert_eq!(lines[0], "mcp get glassbox", "{lines:?}");
    assert!(
        lines[1].starts_with("mcp add --scope user glassbox --"),
        "{lines:?}"
    );
    assert!(lines[1].contains("glassbox-mcp"), "{lines:?}");
    assert_eq!(lines.len(), 2, "{lines:?}");
}

#[test]
fn claude_code_registration_is_kept_when_current_and_restored_when_add_fails() {
    let sb = Sandbox::new();
    fake_claude(&sb);
    let bin = sb.bin_arg();
    let install = ["install", "--code", "--no-hooks", "--bin-dir", bin.as_str()];
    let get = |command: &str| {
        format!(
            "glassbox:\n  Scope: User config (available in all your projects)\n  Status: Connected\n  Type: stdio\n  Command: {command}\n  Args: \n  Environment:\n"
        )
    };

    // Already registered as wanted: only checked.
    fs::write(sb.path_dir.join("get.txt"), get(&sb.mcp_path())).unwrap();
    let (ok, out, lines) = run_with_fake_claude(&sb, &install);
    assert!(ok, "{out}");
    assert!(out.contains("already registered"), "{out}");
    assert_eq!(lines, ["mcp get glassbox"]);

    // Registered for an older install: replaced.
    let old = sb.root.join("old").join(exe("glassbox-mcp"));
    let old = old.to_string_lossy().into_owned();
    fs::write(sb.path_dir.join("get.txt"), get(&old)).unwrap();
    let (ok, out, lines) = run_with_fake_claude(&sb, &install);
    assert!(ok, "{out}");
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[1], "mcp remove --scope user glassbox");
    assert!(lines[2].contains(&sb.mcp_path()), "{lines:?}");

    // `claude mcp add` fails: the old registration is put back, and the install still succeeds
    // (a warning, with the command to run).
    fs::write(sb.path_dir.join("add-fails"), "").unwrap();
    let (ok, out, lines) = run_with_fake_claude(&sb, &install);
    assert!(ok, "a failed `claude mcp add` is a warning: {out}");
    assert!(out.contains("warning: `claude mcp add` failed"), "{out}");
    assert!(
        out.contains("was put back") || out.contains("could not be put back"),
        "{out}"
    );
    assert!(
        out.contains("claude mcp add --scope user glassbox --"),
        "{out}"
    );
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert_eq!(lines[1], "mcp remove --scope user glassbox");
    assert!(lines[2].contains(&sb.mcp_path()), "{lines:?}");
    assert!(
        lines[3].starts_with("mcp add --scope user glassbox --"),
        "{lines:?}"
    );
    assert!(lines[3].contains(&old), "the old one, back: {lines:?}");

    // Not registered and the add fails: a warning too.
    fs::remove_file(sb.path_dir.join("get.txt")).unwrap();
    let (ok, out, lines) = run_with_fake_claude(&sb, &install);
    assert!(ok, "{out}");
    assert!(out.contains("warning: `claude mcp add` failed"), "{out}");
    assert_eq!(lines.len(), 2, "{lines:?}");
}

/// A local- or project-scope `glassbox` in the folder `glassbox install` runs in is what
/// `claude mcp get` shows there; the user-scope entry behind it is still checked, and replaced
/// when it is out of date.
#[test]
fn claude_code_user_registration_is_checked_behind_a_project_entry() {
    let sb = Sandbox::new();
    fake_claude(&sb);
    let bin = sb.bin_arg();
    let install = ["install", "--code", "--no-hooks", "--bin-dir", bin.as_str()];
    let get = |scope: &str, command: &str| {
        format!(
            "glassbox:\n  Scope: {scope}\n  Status: Connected\n  Type: stdio\n  Command: {command}\n  Args: \n  Environment:\n"
        )
    };
    let user = "User config (available in all your projects)";
    let project = sb.root.join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("local-get.txt"),
        get(
            "Local config (private to you in this project)",
            &sb.mcp_path(),
        ),
    )
    .unwrap();

    // The user-scope entry is an older install's: replaced, though the project's entry is current.
    let old = sb.root.join("old").join(exe("glassbox-mcp"));
    let old = old.to_string_lossy().into_owned();
    fs::write(sb.path_dir.join("get.txt"), get(user, &old)).unwrap();
    let (ok, out, lines) = run_with_fake_claude_in(&sb, Some(&project), &install);
    assert!(ok, "{out}");
    assert!(out.contains("registered (user scope)"), "{out}");
    // `mcp get` ran in GlassBox's own empty folder (the same one each time), not the project.
    let neutral = fs::canonicalize(sb.root.join("data").join("claude-cwd")).unwrap();
    let get_cwd = || {
        let text = fs::read_to_string(sb.path_dir.join("get-cwd.txt")).unwrap();
        fs::canonicalize(text.trim()).unwrap()
    };
    assert_eq!(get_cwd(), neutral, "{out}");
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[0], "mcp get glassbox");
    assert_eq!(lines[1], "mcp remove --scope user glassbox");
    assert!(
        lines[2].starts_with("mcp add --scope user glassbox --"),
        "{lines:?}"
    );
    assert!(lines[2].contains(&sb.mcp_path()), "{lines:?}");

    // And put back when the new one cannot be added.
    fs::write(sb.path_dir.join("add-fails"), "").unwrap();
    let (ok, out, lines) = run_with_fake_claude_in(&sb, Some(&project), &install);
    assert!(ok, "{out}");
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert!(lines[3].contains(&old), "the old one, back: {lines:?}");
    fs::remove_file(sb.path_dir.join("add-fails")).unwrap();

    // The user-scope entry is current: left alone.
    fs::write(sb.path_dir.join("get.txt"), get(user, &sb.mcp_path())).unwrap();
    let (ok, out, lines) = run_with_fake_claude_in(&sb, Some(&project), &install);
    assert!(ok, "{out}");
    assert!(out.contains("already registered"), "{out}");
    assert_eq!(lines, ["mcp get glassbox"]);
    assert_eq!(get_cwd(), neutral, "{out}");
    assert_eq!(fs::read_dir(&neutral).unwrap().count(), 0, "kept empty");
}

#[test]
fn glassbox_skill_is_installed_reported_and_removed() {
    let sb = Sandbox::new();
    let bin = sb.bin_arg();
    let skill = sb
        .claude_dir
        .join("skills")
        .join("glassbox")
        .join("SKILL.md");

    // Dry run: shown, not written.
    let out = sb.run_ok(&["install", "--code", "--dry-run", "--bin-dir", &bin]);
    assert!(out.contains("/glassbox command: would write"), "{out}");
    assert!(!skill.exists());

    let out = sb.run_ok(&["install", "--code", "--bin-dir", &bin]);
    assert!(out.contains("/glassbox command: created"), "{out}");
    let text = fs::read_to_string(&skill).unwrap();
    assert!(text.starts_with("---\nname: glassbox\n"), "{text}");
    assert!(text.contains("Managed by GlassBox"));
    assert!(text.contains("disable-model-invocation: true"));
    let out = sb.run_ok(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    assert!(out.contains("/glassbox command installed"), "{out}");

    // Idempotent.
    let out = sb.run_ok(&["install", "--code", "--bin-dir", &bin]);
    assert!(
        out.contains("/glassbox command: already up to date"),
        "{out}"
    );

    // Uninstall removes it and its folder.
    let out = sb.run_ok(&["uninstall", "--code"]);
    assert!(out.contains("/glassbox command: removed"), "{out}");
    assert!(!skill.exists());
    assert!(!skill.parent().unwrap().exists());

    // A skill of the user's own with the same name is never overwritten or removed.
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    let mine = "---\nname: glassbox\ndescription: mine\n---\nMy own notes.\n";
    fs::write(&skill, mine).unwrap();
    let out = sb.run_ok(&["install", "--code", "--bin-dir", &bin]);
    assert!(out.contains("is not GlassBox's; left as it is"), "{out}");
    assert_eq!(fs::read_to_string(&skill).unwrap(), mine);
    let out = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("another skill named glassbox"), "{text}");
    sb.run_ok(&["uninstall", "--code"]);
    assert_eq!(fs::read_to_string(&skill).unwrap(), mine);

    // --no-hooks installs no command (it needs the hooks).
    let sb = Sandbox::new();
    let skill = sb
        .claude_dir
        .join("skills")
        .join("glassbox")
        .join("SKILL.md");
    sb.run_ok(&["install", "--code", "--no-hooks", "--bin-dir", &bin]);
    assert!(!skill.exists());

    // Nor does a failed hooks install (no glassbox-hook next to the CLI).
    fs::remove_file(sb.bin.join(exe("glassbox-hook"))).unwrap();
    let o = sb.run(&["install", "--code", "--hooks", "--bin-dir", &sb.bin_arg()]);
    assert!(!o.status.success());
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        out.contains("/glassbox command: skipped (it needs the hooks)"),
        "{out}"
    );
    assert!(!skill.exists());
}

#[test]
fn chat_on_off_without_app() {
    let sb = Sandbox::new();
    let o = sb.run(&["chat", "on", "--no-launch"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("not running"));
    // Nothing to stop showing: not an error, and the app is not started for it.
    let out = sb.run_ok(&["chat", "off"]);
    assert!(out.contains("nothing to stop showing"), "{out}");
    let o = sb.run(&["chat", "on", "--session", "a b", "--no-launch"]);
    assert!(!o.status.success());
}

/// `chat off --session` with the app closed takes the chat off the list the app saved (in the
/// sandbox's data dir), as `/glassbox off` does, so it does not come back at the next start.
#[test]
fn chat_off_with_the_app_closed_updates_the_saved_list() {
    use glassbox_core::watch::WatchList;
    let sb = Sandbox::new();
    let file = sb.root.join("data").join("watched-chats.json");
    let now = glassbox_core::now_ms();
    let mut list = WatchList::new();
    list.watch("chat-gone", now);
    list.watch("chat-kept", now);
    list.save(&file).unwrap();
    let out = sb.run_ok(&["chat", "off", "--session", "chat-gone"]);
    assert!(
        out.contains("chat chat-gone stays off when it next starts"),
        "{out}"
    );
    let left = WatchList::load(&file, glassbox_core::now_ms());
    assert!(!left.contains("chat-gone"));
    assert!(left.is_off("chat-gone"));
    assert!(left.contains("chat-kept"));
    // Never started the app for it, and a second time is not an error.
    sb.run_ok(&["chat", "off", "--session", "chat-gone"]);
}

#[test]
fn chat_sends_a_watch_request() {
    use glassbox_core::paths::Endpoint;
    use interprocess::local_socket::prelude::*;
    let sb = Sandbox::new();
    let endpoint = if cfg!(windows) {
        Endpoint::Namespaced(sb.socket.clone())
    } else {
        Endpoint::File(PathBuf::from(&sb.socket))
    };
    let listener = glassbox_core::ipc::bind_test_listener(&endpoint).unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(conn).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
    });
    let out = sb.run_ok(&["chat", "on", "--session", "chat-42", "--no-launch"]);
    assert!(out.contains("now showing chat chat-42"), "{out}");
    assert!(
        out.contains("If nothing changes, update the GlassBox app."),
        "{out}"
    );
    let out = sb.run_ok(&["chat", "off", "--no-launch"]);
    assert!(
        out.contains("stopped showing the most recently active chat it was showing"),
        "{out}"
    );
    let mut got = Vec::new();
    while let Ok(line) = rx.recv_timeout(Duration::from_secs(5)) {
        let env = glassbox_core::protocol::Envelope::decode_line(line.as_bytes()).unwrap();
        // `is_app_running` probes connect without sending anything; only real lines count.
        got.push(env);
        if got.len() == 2 {
            break;
        }
    }
    assert_eq!(got.len(), 2);
    assert!(
        got.iter()
            .all(|e| e.src == glassbox_core::protocol::Source::Control)
    );
    assert_eq!(
        got[0].payload,
        json!({"cmd": "watch", "session": "chat-42", "on": true})
    );
    assert_eq!(got[1].payload, json!({"cmd": "watch", "on": false}));
}

#[test]
fn codex_hooks_and_skill_round_trip() {
    let sb = Sandbox::new();
    let bin = sb.bin_arg();
    let hooks_file = sb.codex_home().join("hooks.json");
    // No Codex folder: a plain install leaves Codex alone.
    let out = sb.run_ok(&["install", "--bin-dir", &bin]);
    assert!(!out.contains("\nCodex\n"), "{out}");
    assert!(!sb.codex_home().exists());

    // Codex is there, with a hook and a config of the user's own.
    fs::create_dir_all(sb.codex_home()).unwrap();
    let mine = json!({"hooks": {"PreToolUse": [{"matcher": "Bash",
        "hooks": [{"type": "command", "command": "my-check"}]}]}});
    fs::write(&hooks_file, pretty(&mine)).unwrap();
    let config = "model = \"gpt-5.5\"\n";
    fs::write(sb.codex_home().join("config.toml"), config).unwrap();

    // A plain install does not set Codex up unasked: it says how.
    let out = sb.run_ok(&["install", "--bin-dir", &bin]);
    assert!(out.contains("glassbox install --codex"), "{out}");
    assert_eq!(read_json(&hooks_file), mine);
    assert!(!sb.codex_skill().exists());
    let out = sb.run_ok(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    assert!(out.contains("GlassBox not set up for it"), "{out}");

    let out = sb.run_ok(&["install", "--codex", "--bin-dir", &bin]);
    assert!(out.contains("\nCodex\n"), "{out}");
    assert!(out.contains("trust GlassBox's hooks once"), "{out}");
    let doc = read_json(&hooks_file);
    let command = format!("\"{}\" --client codex", sb.hook_path());
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Stop",
        "SubagentStart",
        "SubagentStop",
        "PreCompact",
        "SessionEnd",
    ] {
        let groups = doc["hooks"][event].as_array().unwrap();
        let ours = groups.last().unwrap();
        assert_eq!(ours["hooks"][0]["command"], command, "{event}");
    }
    assert_eq!(
        doc["hooks"]["PreToolUse"][0],
        mine["hooks"]["PreToolUse"][0]
    );
    assert_eq!(sb.backups(&hooks_file), 1);
    let skill = fs::read_to_string(sb.codex_skill()).unwrap();
    assert!(skill.contains("$glassbox on"));
    // Codex's own config and trust are never written.
    assert_eq!(
        fs::read_to_string(sb.codex_home().join("config.toml")).unwrap(),
        config
    );

    // Idempotent, so Codex's trust holds; once set up, a plain install (an upgrade) keeps it up
    // to date.
    let text = fs::read_to_string(&hooks_file).unwrap();
    let out = sb.run_ok(&["install", "--codex", "--bin-dir", &bin]);
    assert!(out.contains("already up to date"), "{out}");
    assert!(!out.contains("Claude Desktop"), "--codex alone: {out}");
    assert_eq!(fs::read_to_string(&hooks_file).unwrap(), text);
    let out = sb.run_ok(&["install", "--bin-dir", &bin]);
    assert!(out.contains("\nCodex\n"), "{out}");
    assert_eq!(fs::read_to_string(&hooks_file).unwrap(), text);

    // Doctor: installed, not trusted yet, with the hint.
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("9 GlassBox hooks in"), "{out}");
    assert!(
        out.contains("has not trusted GlassBox's hooks yet (0/9 trusted)"),
        "{out}"
    );
    assert!(
        out.contains("Settings -> Hooks (or type /hooks) and trust GlassBox once"),
        "{out}"
    );
    assert!(out.contains("$glassbox skill installed"), "{out}");

    // The user trusts them in Codex (Codex writes this, never GlassBox).
    let mut trusted = String::from(config);
    for (label, gi) in [
        ("session_start", 0),
        ("user_prompt_submit", 0),
        ("pre_tool_use", 1),
        ("post_tool_use", 0),
        ("stop", 0),
        ("subagent_start", 0),
        ("subagent_stop", 0),
        ("pre_compact", 0),
        ("session_end", 0),
    ] {
        let key = format!("{}:{label}:{gi}:0", hooks_file.display()).replace('\\', "\\\\");
        trusted.push_str(&format!(
            "\n[hooks.state.\"{key}\"]\ntrusted_hash = \"sha256:x\"\n"
        ));
    }
    fs::write(sb.codex_home().join("config.toml"), &trusted).unwrap();
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("Codex trusts GlassBox's hooks"), "{out}");

    // GlassBox moves (an upgrade elsewhere): its hooks change, so Codex's trust is for an older
    // command line, and doctor says so rather than "not trusted yet".
    let moved = sb.root.join("moved");
    fs::create_dir_all(&moved).unwrap();
    for entry in fs::read_dir(&sb.bin).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), moved.join(entry.file_name())).unwrap();
    }
    let moved_arg = moved.to_string_lossy().into_owned();
    let out = sb.run_ok(&["install", "--codex", "--bin-dir", &moved_arg]);
    assert!(out.contains("trust them again in Codex"), "{out}");
    assert_eq!(
        fs::read_to_string(sb.codex_home().join("config.toml")).unwrap(),
        trusted,
        "Codex's trust is never written"
    );
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &moved_arg]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(
        out.contains("Codex trusted 9 GlassBox hook(s) for an older GlassBox command line"),
        "{out}"
    );
    assert!(out.contains("re-trust them after upgrading"), "{out}");
    assert!(
        !out.contains("has not trusted GlassBox's hooks yet"),
        "{out}"
    );
    // Not trusted again, but installed where it was: the hooks Codex trusted are back, and Codex
    // runs them again.
    let out = sb.run_ok(&["install", "--codex", "--bin-dir", &bin]);
    assert!(!out.contains("trust them again"), "{out}");
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("Codex trusts GlassBox's hooks"), "{out}");
    // Moved once more.
    let out = sb.run_ok(&["install", "--codex", "--bin-dir", &moved_arg]);
    assert!(out.contains("trust them again in Codex"), "{out}");
    // The user trusts them again in Codex: a new hash.
    let trusted = trusted.replace("sha256:x", "sha256:y");
    fs::write(sb.codex_home().join("config.toml"), &trusted).unwrap();
    let o = sb.run(&["doctor", "--skip-claude", "--bin-dir", &moved_arg]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("Codex trusts GlassBox's hooks"), "{out}");

    // Uninstall takes exactly GlassBox's out.
    let out = sb.run_ok(&["uninstall", "--codex"]);
    assert!(out.contains("9 GlassBox hook(s)"), "{out}");
    assert_eq!(read_json(&hooks_file), mine);
    assert!(!sb.codex_skill().exists());
    assert_eq!(
        fs::read_to_string(sb.codex_home().join("config.toml")).unwrap(),
        trusted
    );
}

/// A full uninstall offers to take back the app's notification registration only when the
/// app's marker says it made one (dry run only: a test never touches the registry).
#[test]
fn uninstall_takes_back_the_notification_registration_only_when_made() {
    let sb = Sandbox::new();
    let out = sb.run_ok(&["uninstall", "--dry-run"]);
    assert!(!out.contains("AppUserModelId"), "{out}");
    let data = sb.root.join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("notifications-registered"), "GlassBox.App").unwrap();
    let out = sb.run_ok(&["uninstall", "--dry-run"]);
    assert!(
        out.contains(r"would remove HKCU\Software\Classes\AppUserModelId\GlassBox.App"),
        "{out}"
    );
    assert!(
        data.join("notifications-registered").exists(),
        "a dry run keeps it"
    );
    // An uninstall of one agent leaves it.
    let out = sb.run_ok(&["uninstall", "--code", "--dry-run"]);
    assert!(!out.contains("AppUserModelId"), "{out}");
}

/// A plain `glassbox uninstall` (what the uninstall scripts run) also disconnects DeepSeek
/// Harness and Codewhale when GlassBox connected them, removing only GlassBox's own files and
/// hook entries; with neither connected it does not mention them.
#[test]
fn a_full_uninstall_disconnects_deepseeks_agents() {
    let sb = Sandbox::new();
    let out = sb.run_ok(&["uninstall", "--dry-run"]);
    assert!(!out.contains("DeepSeek Harness"), "{out}");
    assert!(!out.contains("Codewhale"), "{out}");

    let config = sb.codewhale_config();
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let theirs = "# my hooks\n[[hooks.hooks]]\nname = \"lint\"\nevent = \"tool_call_after\"\ncommand = \"lint.sh\"\n";
    fs::write(&config, theirs).unwrap();
    let bin = sb.bin_arg();
    sb.run_ok(&["install", "--dsh", "--codewhale", "--bin-dir", &bin]);
    let dsh_dir = sb.dsh_home().join("glassbox");
    assert!(dsh_dir.join("hooks.json").is_file());
    assert!(dsh_dir.join("glassbox.patch.yml").is_file());
    assert!(
        fs::read_to_string(&config)
            .unwrap()
            .contains("--client codewhale")
    );

    // A dry run names them and changes nothing.
    let out = sb.run_ok(&["uninstall", "--dry-run"]);
    assert!(out.contains("DeepSeek Harness"), "{out}");
    assert!(out.contains("Codewhale"), "{out}");
    assert!(dsh_dir.join("hooks.json").is_file());

    let out = sb.run_ok(&["uninstall"]);
    assert!(out.contains("DeepSeek Harness"), "{out}");
    assert!(!dsh_dir.exists(), "GlassBox's dsh folder removed");
    let left = fs::read_to_string(&config).unwrap();
    assert!(!left.contains("glassbox"), "{left}");
    assert!(
        left.contains("lint.sh"),
        "the user's own hook stays: {left}"
    );

    // Uninstalling again finds nothing to do.
    let out = sb.run_ok(&["uninstall"]);
    assert!(!out.contains("DeepSeek Harness"), "{out}");
}

/// `glassbox update` asks nothing; `--check` runs `curl` (here a fake one) once, for GitHub's
/// latest release, and says whether it is newer.
#[test]
fn update_check_is_opt_in_and_compares_versions() {
    let sb = Sandbox::new();
    let log = sb.root.join("curl-args.txt");
    let reply = sb.root.join("release.json");
    let curl = if cfg!(windows) {
        let p = sb.root.join("curl.cmd");
        fs::write(
            &p,
            "@echo off\r\necho %*>>\"%~dp0curl-args.txt\"\r\ntype \"%~dp0release.json\"\r\n",
        )
        .unwrap();
        p
    } else {
        let p = sb.root.join("curl");
        fs::write(
            &p,
            "#!/bin/sh\nd=\"$(dirname \"$0\")\"\necho \"$@\" >> \"$d/curl-args.txt\"\ncat \"$d/release.json\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };
    let run = |args: &[&str]| {
        let mut c = sb.cmd(args);
        c.env("GLASSBOX_CURL", &curl);
        if !cfg!(windows) {
            c.env("PATH", "/usr/bin:/bin");
        }
        let o = c.output().unwrap();
        (
            o.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
        )
    };

    let (ok, out) = run(&["update"]);
    assert!(ok, "{out}");
    assert!(out.contains("never checks for updates by itself"), "{out}");
    assert!(!log.exists(), "no request without --check");

    fs::write(
        &reply,
        r#"{"tag_name": "v999.0.0", "html_url": "https://github.com/x/y/releases/tag/v999.0.0"}"#,
    )
    .unwrap();
    let (ok, out) = run(&["update", "--check"]);
    assert!(ok, "{out}");
    assert!(out.contains("GlassBox 999.0.0 is available"), "{out}");
    let calls = fs::read_to_string(&log).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(
        calls.contains("https://api.github.com/repos/") && calls.contains("/releases/latest"),
        "{calls}"
    );
    assert!(calls.contains("=https"), "HTTPS only: {calls}");

    fs::write(
        &reply,
        format!(
            r#"{{"tag_name": "v{}", "html_url": "x"}}"#,
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();
    let (ok, out) = run(&["update", "--check"]);
    assert!(ok, "{out}");
    assert!(out.contains("is up to date"), "{out}");

    fs::write(&reply, r#"{"message": "Not Found"}"#).unwrap();
    let (ok, out) = run(&["update", "--check"]);
    assert!(!ok, "{out}");
    assert!(out.contains("Not Found"), "{out}");
}

/// Doctor compares the versions the binaries report with its own, offline.
#[test]
fn doctor_notices_binaries_from_another_release() {
    let sb = Sandbox::new();
    let bin = sb.bin_arg();
    // A real binary of this release answers `--version` with the same version: no warning.
    fs::copy(env!("CARGO_BIN_EXE_glassbox"), sb.bin.join(exe("glassbox"))).unwrap();
    let out = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(!out.contains("different releases"), "{out}");
    assert!(out.contains("glassbox update --check"), "{out}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = sb.bin.join("glassbox-hook");
        fs::write(&hook, "#!/bin/sh\necho glassbox-hook 0.0.1\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let out = sb.run(&["doctor", "--skip-claude", "--bin-dir", &bin]);
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.contains("glassbox-hook is version 0.0.1") && out.contains("different releases"),
            "{out}"
        );
    }
}
