//! `config.toml`: the app's preferences, commented and editable by hand (0.3; it replaces the
//! 0.2 `settings.json`). [`Settings`] stays the in-memory type; this module is its storage.
//!
//! - **Reading is lenient.** A file over 256 KB, or that is not TOML, is ignored. In a good
//!   file, a value that does not fit (a wrong type, an unknown word, a bad colour) keeps its
//!   default on its own, with a log line; unknown keys are ignored.
//! - **Writing edits the file in place.** Only the values that changed are rewritten, each
//!   keeping its comment; every other line, unknown keys included, stays as the user left it.
//!   Edits made to the file since the app last read it are merged, not overwritten. The write is
//!   atomic, like every settings write. While the file is not usable (mid-edit, say), the app
//!   does not write it: its changes are kept and written once the file is fixed.
//! - **Edits made while the app runs apply.** The file is read again only when its modification
//!   time changed, checked when the window gains focus and, at most once a second, when the app
//!   is awake for another reason. Nothing polls at idle.
//! - **Migration.** On the first 0.3 run, `settings.json` becomes `config.toml` (every setting
//!   has a key) and is kept as `settings.json.v2-backup`.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Map, Value as Json};
use toml_edit::{DocumentMut, Item, Table, TableLike, Value as Toml};

use glassbox_looks::{LookId, Opts};

use crate::settings::{LookOptions, Settings, atomic_write};

/// Largest config file read (anything bigger is certainly not ours).
pub const MAX_CONFIG_BYTES: u64 = 256 * 1024;
/// The file's schema version.
pub const VERSION: i64 = 3;
/// Shortest interval between two looks at the file while the app is awake (focus gain always
/// looks).
pub const CHECK_EVERY: Duration = Duration::from_secs(1);
/// What the 0.2 `settings.json` is renamed to once migrated.
pub const LEGACY_BACKUP_NAME: &str = "settings.json.v2-backup";

/// The file written on the first run; every key the app knows, at its default, with comments.
/// The first sections are the 0.3 schema; `[advanced]` holds the 0.2 settings that have no
/// better home.
const TEMPLATE: &str = r##"# GlassBox settings. Changes apply while GlassBox runs.
version = 3

[appearance]
theme = "system"            # system | dark | light (follows the OS by default)
accent = "#E8833A"
background_tint = "#0E1116"
translucency = 0.0          # not yet supported: the window stays solid
look = "panels"             # panels | deck | town | metro | tank | flaps | window | poster | score
look_hud = true             # the HUD wears the look too
look_hud_size = "normal"    # line | normal | large
extra_numbers = false       # counters in the header, the event rate in the status bar
zen = false                 # hide the 3D scene everywhere (Ctrl+Shift+Z; Cmd+Shift+Z on macOS)
ui_scale = 1.0
reduce_motion = "auto"      # auto (follow the OS) | on | off
density = "comfortable"     # comfortable | compact

[appearance.state_colors]
working   = "#E8A33A"
needs_you = "#F2C94C"
failed    = "#EB5757"
done      = "#3DBA7A"

[looks]
# Each look's own options go in a table of their own, for example [looks.deck]. Settings writes
# them; docs/CONFIG.md lists them.

[chats]
show = "turned_on"          # turned_on | every
auto_watch_new = false      # the tray checkbox mirrors this
order = "manual"            # manual: stays put, drag to reorder | recent: most recent first

[providers]
claude_code = true
codex = true
deepseek_harness = false    # experimental
codewhale = false

[notifications]
needs_you = true
done = false                # when a long turn finishes
native = true               # OS notification
chime = "subtle"            # off | subtle | system
respect_do_not_disturb = true
failed = false              # when a turn ends in an error
done_after_s = 60           # "done" only for turns that ran at least this long (seconds)
do_not_disturb = false      # GlassBox's own switch: no alerts at all

[research]
site_icons = false          # true: ask each site the agent opened (read or visited, not search results) for https://<site>/favicon.ico (network access)
friendly_errors = true

[privacy]
redact_secrets = true       # mask API keys, tokens, private keys and .env values in everything shown

[layout]
restore_last = true
lock = false                # panels keep their place (no automatic tab switching)
inspector_width = 400.0     # points, 360 to 480

[hotkeys]
# Shortcuts for the window toggles: modifiers and a key joined by "+", e.g. "Ctrl+Alt+Shift+H"
# (Ctrl, Alt or Option, Shift, Cmd or Win; A-Z, 0-9, F1-F12), or "off". They work system-wide;
# without Shift, Ctrl+Alt+letter would also catch AltGr+letter on Windows.
enabled = true              # false: the shortcuts work only while GlassBox has focus
toggle_hud = "Ctrl+Alt+Shift+H"   # the way out of HUD click-through
toggle_pin = "Ctrl+Alt+Shift+G"
open_preview = "Ctrl+Alt+Shift+P"
clear_session = "Ctrl+Alt+Shift+R"  # asks first

[advanced]
quality = "medium"          # 3D scene: low | medium | high
graphics = "auto"           # next start: auto | open_gl | native
pinned = false              # keep the window above others
start_in_hud = false
hud_opacity = 0.55          # the HUD's resting opacity, 0.35 to 1
hud_corner = "top_right"    # top_left | top_right | bottom_left | bottom_right
hud_click_through = false   # the HUD lets clicks through (needs a working toggle_hud shortcut)
hud_expanded_on_hover = true
usage_receiver = false      # OTLP usage receiver on 127.0.0.1:4318
read_files_from_disk = true # show edited files in full (up to 2 MiB)
follow_newest_file = true   # the code panel follows the newest file
seen_first_event = false    # set by GlassBox
zoom_hint_shown = false     # set by GlassBox
"##;

/// How a setting is spelled in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    /// As serde writes the [`Settings`] field (bool, number, snake_case word, colour).
    Plain,
    /// The `chime` word (`off`, `subtle`, `system`); the 0.2 switch is read too (`true` is
    /// `system`).
    Chime,
    /// A table per look, each with that look's options.
    Looks,
}

/// Where one [`Settings`] field lives in the file.
struct Slot {
    /// The tables, outermost first.
    table: &'static [&'static str],
    /// The key in the innermost table.
    key: &'static str,
    /// The [`Settings`] field (its serde name).
    field: &'static str,
    form: Form,
}

impl Slot {
    /// `table.key`, for log lines.
    fn name(&self) -> String {
        let mut parts = self.table.to_vec();
        parts.push(self.key);
        parts.join(".")
    }
}

const fn slot(table: &'static [&'static str], key: &'static str, field: &'static str) -> Slot {
    Slot {
        table,
        key,
        field,
        form: Form::Plain,
    }
}

const APPEARANCE: &[&str] = &["appearance"];
const STATE_COLORS: &[&str] = &["appearance", "state_colors"];
/// The table that holds a table per look.
const LOOKS: &str = "looks";
const CHATS: &[&str] = &["chats"];
const PROVIDERS: &[&str] = &["providers"];
const NOTIFICATIONS: &[&str] = &["notifications"];
const RESEARCH: &[&str] = &["research"];
const PRIVACY: &[&str] = &["privacy"];
const LAYOUT: &[&str] = &["layout"];
const HOTKEYS: &[&str] = &["hotkeys"];
const ADVANCED: &[&str] = &["advanced"];

/// Every [`Settings`] field, once, in file order (a test checks that none is missing).
const SLOTS: &[Slot] = &[
    slot(APPEARANCE, "theme", "theme"),
    slot(APPEARANCE, "accent", "accent"),
    slot(APPEARANCE, "background_tint", "background_tint"),
    slot(APPEARANCE, "translucency", "translucency"),
    slot(APPEARANCE, "look", "look"),
    slot(APPEARANCE, "look_hud", "look_hud"),
    slot(APPEARANCE, "look_hud_size", "look_hud_size"),
    slot(APPEARANCE, "extra_numbers", "extra_numbers"),
    slot(APPEARANCE, "zen", "zen"),
    slot(APPEARANCE, "ui_scale", "ui_scale"),
    slot(APPEARANCE, "reduce_motion", "reduce_motion"),
    slot(APPEARANCE, "density", "density"),
    slot(STATE_COLORS, "working", "state_working"),
    slot(STATE_COLORS, "needs_you", "state_needs_you"),
    slot(STATE_COLORS, "failed", "state_failed"),
    slot(STATE_COLORS, "done", "state_done"),
    Slot {
        form: Form::Looks,
        ..slot(&[], LOOKS, "look_options")
    },
    slot(CHATS, "show", "chats"),
    slot(CHATS, "auto_watch_new", "auto_watch_new"),
    slot(CHATS, "order", "chat_order"),
    slot(PROVIDERS, "claude_code", "provider_claude_code"),
    slot(PROVIDERS, "codex", "provider_codex"),
    slot(PROVIDERS, "deepseek_harness", "provider_deepseek_harness"),
    slot(PROVIDERS, "codewhale", "provider_codewhale"),
    slot(NOTIFICATIONS, "needs_you", "alert_permission"),
    slot(NOTIFICATIONS, "done", "alert_done"),
    slot(NOTIFICATIONS, "native", "notify_native"),
    Slot {
        form: Form::Chime,
        ..slot(NOTIFICATIONS, "chime", "alert_sound")
    },
    slot(NOTIFICATIONS, "respect_do_not_disturb", "respect_os_dnd"),
    slot(NOTIFICATIONS, "failed", "alert_error"),
    slot(NOTIFICATIONS, "done_after_s", "flash_done_after_s"),
    slot(NOTIFICATIONS, "do_not_disturb", "dnd"),
    slot(RESEARCH, "site_icons", "research_site_icons"),
    slot(RESEARCH, "friendly_errors", "research_friendly_errors"),
    slot(PRIVACY, "redact_secrets", "redact_secrets"),
    slot(LAYOUT, "restore_last", "restore_layout"),
    slot(LAYOUT, "lock", "lock_layout"),
    slot(LAYOUT, "inspector_width", "inspector_w"),
    slot(HOTKEYS, "enabled", "hotkeys_enabled"),
    slot(HOTKEYS, "toggle_hud", "hotkey_toggle_hud"),
    slot(HOTKEYS, "toggle_pin", "hotkey_toggle_pin"),
    slot(HOTKEYS, "open_preview", "hotkey_open_preview"),
    slot(HOTKEYS, "clear_session", "hotkey_clear_session"),
    slot(ADVANCED, "quality", "quality"),
    slot(ADVANCED, "graphics", "graphics"),
    slot(ADVANCED, "pinned", "pinned"),
    slot(ADVANCED, "start_in_hud", "start_in_hud"),
    slot(ADVANCED, "hud_opacity", "hud_opacity"),
    slot(ADVANCED, "hud_corner", "hud_corner"),
    slot(ADVANCED, "hud_click_through", "hud_click_through"),
    slot(ADVANCED, "hud_expanded_on_hover", "hud_expanded_on_hover"),
    slot(ADVANCED, "usage_receiver", "usage_receiver_enabled"),
    slot(ADVANCED, "read_files_from_disk", "read_files_from_disk"),
    slot(ADVANCED, "follow_newest_file", "follow_newest_file"),
    slot(ADVANCED, "seen_first_event", "seen_first_event"),
    slot(ADVANCED, "zoom_hint_shown", "zoom_hint_shown"),
];

/// What reading the file found.
enum Read {
    /// No file.
    Missing,
    /// The file is there but could not be read (locked, no permission): try again later.
    Unreadable(io::Error),
    /// The file is too big, not UTF-8 or not TOML: ignored.
    Invalid(String),
    /// A TOML document.
    Doc(DocumentMut),
}

fn read_doc(path: &Path) -> Read {
    let bytes = match std::fs::metadata(path) {
        Ok(m) if m.len() > MAX_CONFIG_BYTES => {
            return Read::Invalid(format!("larger than {} KB", MAX_CONFIG_BYTES / 1024));
        }
        Ok(_) => std::fs::read(path),
        Err(e) => Err(e),
    };
    let bytes = match bytes {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Read::Missing,
        Err(e) => return Read::Unreadable(e),
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Read::Invalid("not UTF-8 text".into());
    };
    match text.parse::<DocumentMut>() {
        Ok(doc) => Read::Doc(doc),
        Err(e) => Read::Invalid(e.to_string().trim().replace('\n', " ")),
    }
}

/// The template as a document.
fn template() -> DocumentMut {
    TEMPLATE.parse().unwrap_or_default()
}

/// The item at `key` in `table` of `doc`, if the file has one (tables may be inline or dotted).
fn lookup<'a>(doc: &'a DocumentMut, table: &[&str], key: &str) -> Option<&'a Item> {
    let mut t: &dyn TableLike = doc.as_table();
    for name in table {
        t = t.get(name)?.as_table_like()?;
    }
    t.get(key)
}

/// A file value as serde would write the field, or `None` when it cannot be one (an array, a
/// date, a word `chime` does not know).
fn from_toml(form: Form, v: &Toml) -> Option<Json> {
    match form {
        Form::Looks => None,
        Form::Chime => match v {
            Toml::String(s) => crate::settings::ChimeSetting::parse(s.value())
                .and_then(|c| serde_json::to_value(c).ok()),
            Toml::Boolean(b) => Some(Json::Bool(*b.value())),
            _ => None,
        },
        Form::Plain => match v {
            Toml::Boolean(b) => Some(Json::Bool(*b.value())),
            Toml::Integer(i) => Some(Json::from(*i.value())),
            Toml::Float(f) => serde_json::Number::from_f64(*f.value()).map(Json::Number),
            Toml::String(s) => Some(Json::String(s.value().clone())),
            _ => None,
        },
    }
}

/// A field's serde value as written to the file. Floats (all `f32` fields) are written in their
/// shortest form, `0.55` rather than `0.550000011920929`.
fn to_toml(form: Form, v: &Json) -> Option<Toml> {
    match (form, v) {
        (Form::Chime, Json::String(s)) => Some(Toml::from(s.as_str())),
        (Form::Chime, Json::Bool(b)) => Some(Toml::from(if *b { "system" } else { "off" })),
        (Form::Chime, _) | (Form::Looks, _) => None,
        (Form::Plain, Json::Bool(b)) => Some(Toml::from(*b)),
        (Form::Plain, Json::Number(n)) => match n.as_i64() {
            Some(i) => Some(Toml::from(i)),
            None => {
                let f = n.as_f64()?;
                // Every float field is an f32.
                let short = (f as f32).to_string().parse::<f64>().unwrap_or(f);
                Some(Toml::from(short))
            }
        },
        (Form::Plain, Json::String(s)) => Some(Toml::from(s.as_str())),
        (Form::Plain, _) => None,
    }
}

/// The `[looks]` table as serde would write [`Settings::look_options`]. What is not a value of a
/// table in it is skipped; what a look does not know is dropped by [`Settings::sanitized`].
fn looks_from_toml(item: &Item) -> Option<Json> {
    let mut looks = Map::new();
    for (look, opts) in item.as_table_like()?.iter() {
        let Some(opts) = opts.as_table_like() else {
            continue;
        };
        let opts: Map<String, Json> = opts
            .iter()
            .filter_map(|(k, v)| Some((k.to_owned(), from_toml(Form::Plain, v.as_value()?)?)))
            .collect();
        looks.insert(look.to_owned(), Json::Object(opts));
    }
    Some(Json::Object(looks))
}

/// Writes the looks' options into `[looks]`: what changed since `have`, and what went back to its
/// default is taken out. Looks and keys the app does not know stay as they are.
fn write_looks(doc: &mut DocumentMut, have: &LookOptions, want: &LookOptions) {
    let none = Opts::default();
    for look in LookId::ALL.map(LookId::id) {
        let (have, want) = (
            have.get(look).unwrap_or(&none),
            want.get(look).unwrap_or(&none),
        );
        for (key, v) in &want.0 {
            if have.0.get(key) == Some(v) {
                continue;
            }
            if let Some(v) = serde_json::to_value(v)
                .ok()
                .and_then(|v| to_toml(Form::Plain, &v))
            {
                set(doc, &[LOOKS, look], key, v);
            }
        }
        for key in have.0.keys().filter(|k| !want.0.contains_key(*k)) {
            if let Some(t) = doc
                .get_mut(LOOKS)
                .and_then(Item::as_table_like_mut)
                .and_then(|t| t.get_mut(look))
                .and_then(Item::as_table_like_mut)
            {
                t.remove(key);
            }
        }
    }
}

/// The settings in `doc`. A value that does not fit keeps its default on its own; `log` names the
/// file in the log lines that say so (`None`: quiet).
fn settings_from_doc(doc: &DocumentMut, log: Option<&Path>) -> Settings {
    let warn = |slot: &Slot| {
        if let Some(path) = log {
            log::warn!(
                "config file {}: ignoring invalid value for {}",
                path.display(),
                slot.name()
            );
        }
    };
    let mut file = Map::new();
    for slot in SLOTS {
        let Some(item) = lookup(doc, slot.table, slot.key) else {
            continue;
        };
        let read = match slot.form {
            Form::Looks => looks_from_toml(item),
            form => item.as_value().and_then(|v| from_toml(form, v)),
        };
        match read {
            Some(v) => {
                file.insert(slot.field.into(), v);
            }
            None => warn(slot),
        }
    }
    if let Ok(s) = serde_json::from_value::<Settings>(Json::Object(file.clone())) {
        return s.sanitized();
    }
    let Ok(Json::Object(mut merged)) = serde_json::to_value(Settings::default()) else {
        return Settings::default();
    };
    // One value at a time, each kept only if the whole still parses.
    for slot in SLOTS {
        let Some(v) = file.remove(slot.field) else {
            continue;
        };
        let default = merged.insert(slot.field.into(), v);
        if serde_json::from_value::<Settings>(Json::Object(merged.clone())).is_err() {
            warn(slot);
            if let Some(d) = default {
                merged.insert(slot.field.into(), d);
            }
        }
    }
    serde_json::from_value::<Settings>(Json::Object(merged))
        .unwrap_or_default()
        .sanitized()
}

/// Settings as a serde map (field name to value).
fn fields(s: &Settings) -> Map<String, Json> {
    match serde_json::to_value(s) {
        Ok(Json::Object(m)) => m,
        _ => Map::new(),
    }
}

/// [`merge3`] for the looks' options, one option of one look at a time: set, changed or taken
/// out in `local` since `base` wins, every other option is as in `remote`.
fn merge_looks(base: &LookOptions, local: &LookOptions, remote: &LookOptions) -> LookOptions {
    let none = Opts::default();
    let mut merged = remote.clone();
    for look in LookId::ALL.map(LookId::id) {
        let (base, local) = (
            base.get(look).unwrap_or(&none),
            local.get(look).unwrap_or(&none),
        );
        let opts = &mut merged.entry(look.to_owned()).or_default().0;
        for (key, v) in &local.0 {
            if base.0.get(key) != Some(v) {
                opts.insert(key.clone(), v.clone());
            }
        }
        for key in base.0.keys().filter(|k| !local.0.contains_key(*k)) {
            opts.remove(key);
        }
    }
    merged
}

/// Three-way merge, field by field (the looks' options one by one): what `local` changed since
/// `base` wins, every other field takes `remote` (the file).
fn merge3(base: &Settings, local: &Settings, remote: &Settings) -> Settings {
    if local == base {
        return remote.clone();
    }
    if remote == base || remote == local {
        return local.clone();
    }
    let (b, mut r) = (fields(base), fields(remote));
    for (k, v) in fields(local) {
        if b.get(&k) != Some(&v) {
            r.insert(k, v);
        }
    }
    let Ok(mut merged) = serde_json::from_value::<Settings>(Json::Object(r)) else {
        return local.clone();
    };
    merged.look_options = merge_looks(
        &base.look_options,
        &local.look_options,
        &remote.look_options,
    );
    merged.sanitized()
}

/// Sets `key` in `table`, keeping the comment of the value it replaces (a new key takes the
/// template's comment, except in an inline table, where a comment cannot go). Missing tables
/// are created.
fn set(doc: &mut DocumentMut, table: &[&str], key: &str, mut new: Toml) {
    let mut inline = false;
    let mut t: &mut dyn TableLike = doc.as_table_mut();
    for name in table {
        if !t.get(name).is_some_and(Item::is_table_like) {
            t.insert(name, Item::Table(Table::new()));
        }
        let Some(item) = t.get_mut(name) else {
            return;
        };
        inline |= item.is_inline_table();
        let Some(next) = item.as_table_like_mut() else {
            return;
        };
        t = next;
    }
    match t.get_mut(key) {
        Some(Item::Value(old)) => {
            *new.decor_mut() = old.decor().clone();
            *old = new;
        }
        Some(other) => *other = Item::Value(new),
        None => {
            if !inline && let Some(v) = lookup(&template(), table, key).and_then(Item::as_value) {
                *new.decor_mut() = v.decor().clone();
            }
            t.insert(key, Item::Value(new));
        }
    }
}

/// Writes `s` into `doc`: the values that differ from what `doc` says, and the keys it lacks.
/// Everything else in `doc` is left exactly as it is.
fn write_settings(doc: &mut DocumentMut, s: &Settings) {
    let old = settings_from_doc(doc, None);
    write_looks(doc, &old.look_options, &s.look_options);
    let (have, want) = (fields(&old), fields(s));
    for slot in SLOTS {
        let Some(value) = want.get(slot.field) else {
            continue;
        };
        if lookup(doc, slot.table, slot.key).is_some() && have.get(slot.field) == Some(value) {
            continue;
        }
        if let Some(v) = to_toml(slot.form, value) {
            set(doc, slot.table, slot.key, v);
        }
    }
    if doc.get("version").and_then(Item::as_integer) != Some(VERSION) {
        match doc.get_mut("version") {
            Some(Item::Value(old)) => {
                let mut v = Toml::from(VERSION);
                *v.decor_mut() = old.decor().clone();
                *old = v;
            }
            _ => {
                doc.insert("version", toml_edit::value(VERSION));
            }
        }
    }
}

/// What identifies a version of the file: its modification time and length.
type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Reads the settings in `path`, or `None` (with a log line) when it is missing or unusable.
pub fn load(path: &Path) -> Option<Settings> {
    match read_doc(path) {
        Read::Doc(doc) => Some(settings_from_doc(&doc, Some(path))),
        Read::Missing => None,
        Read::Invalid(why) => {
            log::warn!("ignoring config file {}: {why}", path.display());
            None
        }
        Read::Unreadable(e) => {
            log::warn!("cannot read config file {}: {e}", path.display());
            None
        }
    }
}

/// The settings to start with: `config` (`config.toml`); else, on the first 0.3 run, `legacy`
/// (`settings.json`) migrated into a new `config.toml` and kept as `settings.json.v2-backup`;
/// else defaults, with a new `config.toml` written so there is a file to edit.
pub fn load_or_migrate(config: &Path, legacy: &Path) -> Settings {
    if std::fs::symlink_metadata(config).is_ok() {
        return load(config).unwrap_or_default();
    }
    let migrating = std::fs::symlink_metadata(legacy).is_ok();
    let settings = if migrating {
        from_v2(Settings::load(legacy))
    } else {
        Settings::default()
    };
    let mut file = ConfigFile::new(config.to_path_buf(), settings.clone());
    if let Err(e) = file.save(&settings) {
        log::warn!("cannot write config file {}: {e}", config.display());
        return settings;
    }
    if migrating {
        let backup = legacy.with_file_name(LEGACY_BACKUP_NAME);
        match std::fs::rename(legacy, &backup) {
            Ok(()) => log::info!(
                "settings moved to {}; the old file is kept as {}",
                config.display(),
                backup.display()
            ),
            Err(e) => log::warn!("cannot rename {}: {e}", legacy.display()),
        }
    }
    settings
}

/// A 0.2 `settings.json`'s settings as 0.3 starts with them.
///
/// `alert_done` changed meaning: in 0.2 it only glowed and flashed the taskbar (on by default),
/// in 0.3 it is `[notifications] done`, which also raises an OS notification for every long
/// turn. 0.2 wrote its whole struct, so a default `true` cannot be told from one the user
/// chose: the migration keeps 0.3's default (off) rather than turning notifications on for
/// everyone who upgrades.
fn from_v2(mut settings: Settings) -> Settings {
    settings.alert_done = false;
    settings
}

/// The config file as the running app knows it: what it held at the last read or write (the
/// base of the merge with the user's edits) and when the app last looked at it.
#[derive(Debug)]
pub struct ConfigFile {
    path: PathBuf,
    base: Settings,
    stamp: Option<Stamp>,
    checked_at: Option<Instant>,
    /// A save was held back because the file was not usable.
    held: bool,
    /// The file became usable after a held save: the app saves again.
    retry: bool,
}

impl ConfigFile {
    /// The file at `path`, just read as `base`.
    pub fn new(path: PathBuf, base: Settings) -> ConfigFile {
        let stamp = stamp(&path);
        ConfigFile {
            path,
            base,
            stamp,
            checked_at: None,
            held: false,
            retry: false,
        }
    }

    /// Whether a save held back while the file was not usable can now be made (once: this
    /// clears it). Set by [`Self::poll`] when it finds the file usable again.
    pub fn take_retry(&mut self) -> bool {
        std::mem::take(&mut self.retry)
    }

    /// Where the file is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Looks for edits made to the file outside the app: always when `focus_gained`, otherwise
    /// at most once per [`CHECK_EVERY`]. Only a changed modification time (or length) leads to
    /// a read. Returns the settings to use when they changed: the file's, with `current`'s
    /// changes that are not saved yet on top. A file that does not parse changes nothing.
    pub fn poll(
        &mut self,
        now: Instant,
        focus_gained: bool,
        current: &Settings,
    ) -> Option<Settings> {
        if !focus_gained
            && self
                .checked_at
                .is_some_and(|t| now.saturating_duration_since(t) < CHECK_EVERY)
        {
            return None;
        }
        self.checked_at = Some(now);
        let stamp = stamp(&self.path);
        if stamp == self.stamp {
            return None;
        }
        let remote = match read_doc(&self.path) {
            Read::Doc(doc) => settings_from_doc(&doc, Some(&self.path)),
            Read::Missing => {
                self.stamp = stamp;
                self.retry |= std::mem::take(&mut self.held);
                return None;
            }
            Read::Invalid(why) => {
                log::warn!(
                    "ignoring config file {} (keeping the current settings): {why}",
                    self.path.display()
                );
                self.stamp = stamp;
                return None;
            }
            // Maybe mid-write by an editor: looked at again next time.
            Read::Unreadable(_) => return None,
        };
        self.stamp = stamp;
        self.retry |= std::mem::take(&mut self.held);
        let merged = merge3(&self.base, current, &remote);
        self.base = remote;
        (merged != *current).then_some(merged)
    }

    /// Writes `current` to the file, keeping its comments, its unknown keys and any edit made to
    /// it since the app last read it. Returns the settings now in the file: `current` with those
    /// edits merged in.
    ///
    /// A file that is not usable (not TOML, too big) is left as it is, never replaced: the save
    /// is held back, `current` is returned, and once [`Self::poll`] finds the file usable again
    /// [`Self::take_retry`] says to save.
    pub fn save(&mut self, current: &Settings) -> io::Result<Settings> {
        let (mut doc, remote) = match read_doc(&self.path) {
            Read::Doc(doc) => {
                let remote = settings_from_doc(&doc, None);
                (doc, remote)
            }
            Read::Missing => (template(), self.base.clone()),
            Read::Invalid(why) => {
                if !self.held {
                    log::warn!(
                        "config file {} is not usable ({why}): settings changed in GlassBox are \
                         written to it once it is fixed",
                        self.path.display()
                    );
                }
                self.held = true;
                self.stamp = stamp(&self.path);
                return Ok(current.clone());
            }
            Read::Unreadable(e) => return Err(e),
        };
        let merged = merge3(&self.base, current, &remote);
        write_settings(&mut doc, &merged);
        let text = doc.to_string();
        // Never replace a file the app can read with one it cannot.
        if let Err(e) = text.parse::<DocumentMut>() {
            return Err(io::Error::other(format!(
                "not writing an invalid config file: {}",
                e.to_string().trim().replace('\n', " ")
            )));
        }
        atomic_write(&self.path, text.as_bytes())?;
        self.stamp = stamp(&self.path);
        self.base = merged.clone();
        self.held = false;
        Ok(merged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkeys::{Binding, Chord};
    use crate::settings::{
        ChatOrder, ChatsSetting, ChimeSetting, Corner, Density, GraphicsSetting, HexColor,
        LookHudSize, LookSetting, QualitySetting, ReduceMotionSetting, ThemeSetting,
    };
    use glassbox_looks::OptVal;

    /// Every field set away from its default.
    fn everything_changed() -> Settings {
        Settings {
            quality: QualitySetting::High,
            pinned: true,
            hud_opacity: 0.5,
            start_in_hud: true,
            usage_receiver_enabled: true,
            read_files_from_disk: false,
            follow_newest_file: false,
            graphics: GraphicsSetting::OpenGl,
            reduce_motion: ReduceMotionSetting::On,
            density: Density::Compact,
            alert_permission: false,
            alert_done: false,
            alert_error: true,
            chime: ChimeSetting::System,
            flash_done_after_s: 15,
            dnd: true,
            ui_scale: 1.3,
            seen_first_event: true,
            lock_layout: true,
            hud_click_through: true,
            hud_corner: Corner::BottomLeft,
            hud_expanded_on_hover: false,
            zoom_hint_shown: true,
            inspector_w: 420.0,
            chats: ChatsSetting::Every,
            theme: ThemeSetting::Dark,
            accent: HexColor([1, 2, 3]),
            background_tint: HexColor([4, 5, 6]),
            translucency: 0.3,
            look: LookSetting(Some(LookId::Town)),
            look_hud: false,
            look_hud_size: LookHudSize::Large,
            look_options: LookOptions::from([
                (
                    "town".into(),
                    Opts([("legend".into(), OptVal::Bool(true))].into()),
                ),
                (
                    "deck".into(),
                    Opts([("motion".into(), OptVal::Text("still".into()))].into()),
                ),
            ]),
            extra_numbers: true,
            zen: true,
            state_working: HexColor([7, 8, 9]),
            state_needs_you: HexColor([10, 11, 12]),
            state_failed: HexColor([13, 14, 15]),
            state_done: HexColor([16, 17, 18]),
            auto_watch_new: true,
            chat_order: ChatOrder::Recent,
            provider_claude_code: false,
            provider_codex: false,
            provider_deepseek_harness: true,
            provider_codewhale: true,
            notify_native: false,
            respect_os_dnd: false,
            research_site_icons: true,
            research_friendly_errors: false,
            restore_layout: false,
            redact_secrets: false,
            hotkeys_enabled: false,
            hotkey_toggle_hud: Binding(Chord::parse("Ctrl+Shift+F8").unwrap()),
            hotkey_toggle_pin: Binding(None),
            hotkey_open_preview: Binding(Chord::parse("Cmd+Alt+P").unwrap()),
            hotkey_clear_session: Binding(None),
        }
    }

    fn parse(text: &str) -> Settings {
        settings_from_doc(&text.parse::<DocumentMut>().unwrap(), None)
    }

    #[test]
    fn every_field_has_one_slot_and_the_template_is_the_defaults() {
        let mut want: Vec<_> = fields(&Settings::default()).keys().cloned().collect();
        let mut have: Vec<_> = SLOTS.iter().map(|s| s.field.to_string()).collect();
        want.sort();
        have.sort();
        assert_eq!(have, want, "one slot per Settings field");
        let doc = template();
        for slot in SLOTS {
            assert!(
                lookup(&doc, slot.table, slot.key).is_some(),
                "template has {}",
                slot.name()
            );
        }
        assert_eq!(settings_from_doc(&doc, None), Settings::default());
        // Writing the defaults into the template changes nothing.
        let mut doc = template();
        write_settings(&mut doc, &Settings::default());
        assert_eq!(doc.to_string(), TEMPLATE);
        // Every changed field survives the trip through the file.
        let mut doc = template();
        write_settings(&mut doc, &everything_changed());
        assert_eq!(parse(&doc.to_string()), everything_changed());
    }

    #[test]
    fn looks_keep_their_options_and_what_the_app_does_not_know() {
        let text = "[appearance]\nlook = \"deck\"\n\n[looks.deck]\nmotion = \"calm\"  # mine\n\
                    legend = false\nfrom_the_future = 3\ntext = \"huge\"\n\n[looks.someday]\na = 1\n";
        let s = parse(text);
        assert_eq!(s.look, LookSetting(Some(LookId::Deck)));
        let deck = &s.look_options["deck"];
        assert_eq!(deck.0["motion"], OptVal::Text("calm".into()));
        assert!(!deck.0.contains_key("text"), "not a size: {deck:?}");
        assert!(!s.look_options.contains_key("someday"));
        // An option changed, one back to its default, a look touched for the first time.
        let mut new = s.clone();
        let deck = new.look_options.get_mut("deck").unwrap();
        deck.0.insert("motion".into(), OptVal::Text("still".into()));
        deck.0.remove("legend");
        new.look_options.insert(
            "town".into(),
            Opts([("scope".into(), OptVal::Text("chat".into()))].into()),
        );
        let mut doc = text.parse::<DocumentMut>().unwrap();
        write_settings(&mut doc, &new);
        let text = doc.to_string();
        assert_eq!(parse(&text), new);
        for kept in [
            "motion = \"still\"  # mine",
            "from_the_future = 3",
            "[looks.someday]",
        ] {
            assert!(text.contains(kept), "{kept} in:\n{text}");
        }
        assert!(!text.contains("legend"), "{text}");
        // An unknown look is the panels.
        assert_eq!(
            parse("[appearance]\nlook = \"disco\"\n").look,
            LookSetting(None)
        );
    }

    #[test]
    fn hotkeys_can_be_changed_and_turned_off() {
        let s = parse(
            "[hotkeys]\nenabled = false\ntoggle_hud = \"ctrl+shift+f9\"\ntoggle_pin = \"off\"\n\
             open_preview = \"Shift+P\"\nclear_session = \"\"\n",
        );
        assert!(!s.hotkeys_enabled);
        assert_eq!(
            s.hotkey_toggle_hud,
            Binding(Chord::parse("Ctrl+Shift+F9").unwrap())
        );
        assert_eq!(s.hotkey_toggle_pin, Binding(None));
        assert_eq!(s.hotkey_clear_session, Binding(None));
        // Shift alone would eat capitals: that value keeps its default on its own.
        assert_eq!(
            s.hotkey_open_preview,
            Binding::default_for(crate::hotkeys::HotkeyAction::OpenPreview)
        );
        // Written back in the file's words.
        let mut doc = template();
        write_settings(&mut doc, &s);
        let text = doc.to_string();
        assert!(text.contains("toggle_hud = \"Ctrl+Shift+F9\""), "{text}");
        assert!(text.contains("toggle_pin = \"off\""), "{text}");
    }

    #[test]
    fn the_schema_sections_are_there() {
        let doc = template();
        assert_eq!(doc["version"].as_integer(), Some(3));
        for (table, keys) in [
            (
                "appearance",
                &[
                    "theme",
                    "accent",
                    "background_tint",
                    "translucency",
                    "zen",
                    "ui_scale",
                ][..],
            ),
            ("chats", &["show", "auto_watch_new", "order"][..]),
            (
                "providers",
                &["claude_code", "codex", "deepseek_harness", "codewhale"][..],
            ),
            (
                "notifications",
                &[
                    "needs_you",
                    "done",
                    "native",
                    "chime",
                    "respect_do_not_disturb",
                ][..],
            ),
            ("research", &["site_icons", "friendly_errors"][..]),
            ("privacy", &["redact_secrets"][..]),
            ("layout", &["restore_last"][..]),
            (
                "hotkeys",
                &[
                    "enabled",
                    "toggle_hud",
                    "toggle_pin",
                    "open_preview",
                    "clear_session",
                ][..],
            ),
        ] {
            for key in keys {
                assert!(doc[table].get(key).is_some(), "{table}.{key}");
            }
        }
        for key in ["working", "needs_you", "failed", "done"] {
            assert!(doc["appearance"]["state_colors"].get(key).is_some());
        }
    }

    /// The fields a 0.2 `settings.json` has.
    const V2_FIELDS: [&str; 25] = [
        "quality",
        "pinned",
        "hud_opacity",
        "start_in_hud",
        "usage_receiver_enabled",
        "read_files_from_disk",
        "follow_newest_file",
        "graphics",
        "reduce_motion",
        "density",
        "alert_permission",
        "alert_done",
        "alert_error",
        "alert_sound",
        "flash_done_after_s",
        "dnd",
        "ui_scale",
        "seen_first_event",
        "lock_layout",
        "hud_click_through",
        "hud_corner",
        "hud_expanded_on_hover",
        "zoom_hint_shown",
        "inspector_w",
        "chats",
    ];

    /// The line of `text` that starts with `start`.
    fn line<'a>(text: &'a str, start: &str) -> &'a str {
        text.lines()
            .find(|l| l.starts_with(start))
            .unwrap_or_else(|| panic!("no line {start:?} in:\n{text}"))
    }

    #[test]
    fn migrates_a_full_settings_json() {
        let dir = tempfile::tempdir().unwrap();
        let (config, legacy) = (
            dir.path().join("config.toml"),
            dir.path().join("settings.json"),
        );
        // A 0.2 file with every field away from its default, plus a key from another build.
        let changed = fields(&Settings {
            graphics: GraphicsSetting::Native,
            ..everything_changed()
        });
        let mut json: Map<String, Json> = V2_FIELDS
            .iter()
            .map(|k| (k.to_string(), changed[*k].clone()))
            .collect();
        json.insert("from_the_future".into(), Json::Bool(true));
        let bytes = serde_json::to_vec_pretty(&json).unwrap();
        std::fs::write(&legacy, &bytes).unwrap();
        let expect = Settings::load(&legacy);
        let got_fields = fields(&expect);
        for k in V2_FIELDS {
            assert_eq!(got_fields[k], changed[k], "{k} read from settings.json");
        }

        let got = load_or_migrate(&config, &legacy);
        assert_eq!(got, expect, "nothing lost");
        assert!(!legacy.exists(), "settings.json moved");
        let backup = dir.path().join(LEGACY_BACKUP_NAME);
        assert_eq!(std::fs::read(&backup).unwrap(), bytes, "kept as it was");
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(
            text.starts_with(
                "# GlassBox settings. Changes apply while GlassBox runs.\nversion = 3\n"
            )
        );
        assert!(line(&text, "chime = ").starts_with("chime = \"system\" "));
        assert_eq!(
            line(&text, "graphics = "),
            "graphics = \"native\"           # next start: auto | open_gl | native"
        );
        assert_eq!(
            line(&text, "ui_scale = "),
            "ui_scale = 1.3",
            "shortest floats"
        );
        assert_eq!(
            line(&text, "hud_opacity = "),
            "hud_opacity = 0.5          # the HUD's resting opacity, 0.35 to 1"
        );
        assert!(line(&text, "show = ").ends_with("# turned_on | every"));
        assert!(line(&text, "show = ").starts_with("show = \"every\" "));
        assert_eq!(load(&config), Some(expect.clone()));

        // The next start reads config.toml (a new settings.json is ignored).
        std::fs::write(&legacy, br#"{"pinned":false}"#).unwrap();
        assert_eq!(load_or_migrate(&config, &legacy), expect);
    }

    /// 0.2's `alert_done` (on by default, a taskbar flash) does not become 0.3's "done"
    /// notifications.
    #[test]
    fn migrating_0_2_does_not_turn_on_done_notifications() {
        let dir = tempfile::tempdir().unwrap();
        let (config, legacy) = (
            dir.path().join("config.toml"),
            dir.path().join("settings.json"),
        );
        // What 0.2 wrote for a user who never touched alerts (its defaults, in full).
        std::fs::write(
            &legacy,
            br#"{"alert_permission": true, "alert_done": true, "alert_error": false,
                 "alert_sound": false, "flash_done_after_s": 60, "pinned": true}"#,
        )
        .unwrap();
        let got = load_or_migrate(&config, &legacy);
        assert!(!got.alert_done, "done notifications stay off");
        assert!(got.alert_permission && got.pinned, "the rest is kept");
        let doc: DocumentMut = std::fs::read_to_string(&config).unwrap().parse().unwrap();
        assert_eq!(doc["notifications"]["done"].as_bool(), Some(false));
        assert_eq!(load(&config).map(|s| s.alert_done), Some(false));
        // Turned on again in 0.3, it stays on.
        let on = Settings {
            alert_done: true,
            ..got
        };
        let mut file = ConfigFile::new(config.clone(), load(&config).unwrap());
        file.save(&on).unwrap();
        assert!(load_or_migrate(&config, &legacy).alert_done);
    }

    /// `--graphics gl` and the README's word for OpenGL work in the file too.
    #[test]
    fn graphics_accepts_the_flag_words() {
        for word in ["open_gl", "gl", "opengl"] {
            let s = parse(&format!("[advanced]\ngraphics = \"{word}\"\n"));
            assert_eq!(s.graphics, GraphicsSetting::OpenGl, "{word}");
        }
        assert_eq!(
            parse("[advanced]\ngraphics = \"native\"\n").graphics,
            GraphicsSetting::Native
        );
    }

    #[test]
    fn first_run_writes_the_template() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("sub").join("config.toml");
        let s = load_or_migrate(&config, &dir.path().join("settings.json"));
        assert_eq!(s, Settings::default());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), TEMPLATE);
        assert!(!dir.path().join(LEGACY_BACKUP_NAME).exists());
    }

    #[test]
    fn comments_and_unknown_keys_survive_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text = r##"# my own notes up top
version = 3
mine = "keep me"

[appearance]
# the accent I like
accent = "#112233"   # orange is too loud
ui_scale = 1.25      # big screen
future_key = [1, 2, 3]

[notifications]
needs_you = false    # I watch it anyway

[plugins.thing]      # a table we know nothing about
x = 1
"##;
        std::fs::write(&path, text).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.accent, HexColor([0x11, 0x22, 0x33]));
        assert!(!loaded.alert_permission);
        let mut file = ConfigFile::new(path.clone(), loaded.clone());
        let changed = Settings {
            ui_scale: 1.5,
            pinned: true,
            ..loaded
        };
        assert_eq!(file.save(&changed).unwrap(), changed);
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.starts_with(
            "# my own notes up top\nversion = 3\nmine = \"keep me\"\n\n[appearance]\n# the accent I like\naccent = \"#112233\"   # orange is too loud\nui_scale = 1.5      # big screen\nfuture_key = [1, 2, 3]\n"
        ), "{out}");
        assert!(out.contains("needs_you = false    # I watch it anyway"));
        assert!(out.contains("[plugins.thing]      # a table we know nothing about\nx = 1\n"));
        // Keys the file lacked are added, with the template's comments.
        assert!(line(&out, "pinned = true ").ends_with(" # keep the window above others"));
        assert!(line(&out, "chime = \"subtle\" ").ends_with(" # off | subtle | system"));
        assert_eq!(load(&path), Some(changed.clone()));
        // A second save with nothing new leaves the file alone.
        file.save(&changed).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), out);
    }

    #[test]
    fn chime_words() {
        let chime = |text: &str| parse(&format!("[notifications]\nchime = {text}\n")).chime;
        assert_eq!(chime("\"subtle\""), ChimeSetting::Subtle);
        assert_eq!(chime("\" System \""), ChimeSetting::System);
        assert_eq!(chime("\"off\""), ChimeSetting::Off);
        // An unknown word keeps the default; the 0.2 switch still reads.
        assert_eq!(chime("\"loud\""), ChimeSetting::Subtle);
        assert_eq!(chime("true"), ChimeSetting::System);
        assert_eq!(chime("false"), ChimeSetting::Off);
        let mut doc: DocumentMut = "[notifications]\nchime = \"system\"\n".parse().unwrap();
        write_settings(&mut doc, &Settings::default());
        assert!(doc.to_string().contains("chime = \"subtle\""));
        write_settings(
            &mut doc,
            &Settings {
                chime: ChimeSetting::Off,
                ..Settings::default()
            },
        );
        assert!(doc.to_string().contains("chime = \"off\""));
        // A 0.2 `settings.json` said `alert_sound: true`: the system sound.
        let v2: Settings =
            serde_json::from_str(r#"{"alert_sound": true, "alert_done": true}"#).unwrap();
        assert_eq!(v2.chime, ChimeSetting::System);
        assert!(v2.alert_done, "kept as the user had it");
    }

    #[test]
    fn lenient_parse_of_broken_files() {
        let d = Settings::default();
        // Each bad value keeps its default, alone.
        let s = parse(
            r##"
[appearance]
accent = "#GGHHII"
background_tint = "#010203"
ui_scale = "big"
translucency = 4
theme = "neon"
zen = true
[appearance.state_colors]
working = 12
done = "#000000"
[chats]
show = "every"
order = ["manual"]
[notifications]
done_after_s = -5
needs_you = "yes"
failed = true
[advanced]
hud_corner = "middle"
pinned = true
inspector_width = 2000
quality = { tier = "high" }
"##,
        );
        assert_eq!(s.accent, d.accent, "invalid colour: default");
        assert_eq!(s.background_tint, HexColor([1, 2, 3]));
        assert!((s.ui_scale - d.ui_scale).abs() < f32::EPSILON);
        assert!((s.translucency - 1.0).abs() < f32::EPSILON, "clamped");
        assert_eq!(s.theme, d.theme);
        assert!(s.zen && s.alert_error && s.pinned);
        assert_eq!(s.state_working, d.state_working);
        assert_eq!(s.state_done, HexColor([0, 0, 0]));
        assert_eq!(s.chats, ChatsSetting::Every);
        assert_eq!(s.chat_order, d.chat_order);
        assert_eq!(s.flash_done_after_s, d.flash_done_after_s);
        assert_eq!(s.alert_permission, d.alert_permission);
        assert_eq!(s.hud_corner, d.hud_corner);
        assert_eq!(s.quality, d.quality);

        // Tables that are not tables, inline and dotted tables.
        assert_eq!(parse("appearance = 5\nchats = \"every\"\n"), d);
        let s = parse("appearance = { zen = true }\nadvanced.pinned = true\n");
        assert!(s.zen && s.pinned);

        // Whole files that are not usable: defaults (load says so with None).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for bad in [
            &b"[appearance\nzen = true"[..],
            b"zen = = 1",
            b"\xff\xfe\x00z",
        ] {
            std::fs::write(&path, bad).unwrap();
            assert_eq!(load(&path), None);
            assert_eq!(load_or_migrate(&path, &dir.path().join("settings.json")), d);
        }
        assert_eq!(load(&dir.path().join("missing.toml")), None);
    }

    #[test]
    fn oversized_files_are_ignored_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut big = String::from("[advanced]\npinned = true\n");
        while big.len() as u64 <= MAX_CONFIG_BYTES {
            big.push_str("# padding padding padding padding padding padding padding\n");
        }
        std::fs::write(&path, &big).unwrap();
        assert_eq!(load(&path), None, "over 256 KB: ignored");
        // Just under the cap is read.
        std::fs::write(&path, &big[..MAX_CONFIG_BYTES as usize - 100]).unwrap();
        assert!(load(&path).unwrap().pinned);

        std::fs::write(&path, &big).unwrap();
        let mut file = ConfigFile::new(path.clone(), Settings::default());
        let want = Settings {
            zen: true,
            ..Settings::default()
        };
        assert_eq!(file.save(&want).unwrap(), want, "kept in memory");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), big, "left alone");
        assert!(!file.take_retry());
    }

    #[test]
    fn a_broken_file_holds_saves_until_it_is_fixed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let base = load_or_migrate(&path, &dir.path().join("settings.json"));
        let mut file = ConfigFile::new(path.clone(), base.clone());
        let t0 = Instant::now();
        let s = Duration::from_secs;

        // The user saves the file mid-edit; the app then saves a change of its own.
        let broken = "# my notes\n[appearance]\naccent = \"#112233\n";
        std::fs::write(&path, broken).unwrap();
        touch(&path, 30);
        let mine = Settings {
            pinned: true,
            ..base.clone()
        };
        assert_eq!(file.save(&mine).unwrap(), mine, "kept in memory");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken, "untouched");
        assert_eq!(file.poll(t0, true, &mine), None, "already seen");
        assert!(!file.take_retry(), "still broken");
        // A second save while broken: still untouched, nothing else on disk.
        let mine = Settings {
            lock_layout: true,
            ..mine
        };
        assert_eq!(file.save(&mine).unwrap(), mine);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        // The user fixes it: their file is adopted with the app's changes on top, and saved.
        let fixed = "# my notes\n[appearance]\naccent = \"#112233\" # mine\n";
        std::fs::write(&path, fixed).unwrap();
        touch(&path, 31);
        let merged = file.poll(t0 + s(1), true, &mine).expect("changed");
        assert_eq!(merged.accent, HexColor([0x11, 0x22, 0x33]));
        assert!(
            merged.pinned && merged.lock_layout,
            "the app's changes are kept"
        );
        assert!(file.take_retry(), "save now");
        assert!(!file.take_retry(), "once");
        assert_eq!(file.save(&merged).unwrap(), merged);
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.contains(fixed), "{out}");
        assert_eq!(load(&path), Some(merged));
    }

    #[test]
    fn writes_into_inline_and_dotted_tables_stay_valid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for text in [
            "version = 3\nappearance = { theme = \"dark\" }\n",
            "version = 3\nnotifications = { needs_you = false }\n",
            "version = 3\nappearance = { theme = \"dark\", state_colors = { done = \"#000000\" } }\n",
            "version = 3\nappearance.theme = \"dark\"\nadvanced.pinned = true # on top\n",
        ] {
            std::fs::write(&path, text).unwrap();
            let loaded = load(&path).unwrap();
            let mut file = ConfigFile::new(path.clone(), loaded.clone());
            let changed = Settings {
                translucency: 0.5,
                chime: ChimeSetting::System,
                zen: true,
                ..loaded
            };
            assert_eq!(file.save(&changed).unwrap(), changed, "{text}");
            let out = std::fs::read_to_string(&path).unwrap();
            let doc = out
                .parse::<DocumentMut>()
                .unwrap_or_else(|e| panic!("{e}\n{out}"));
            assert_eq!(settings_from_doc(&doc, None), changed, "{out}");
            assert!(out.contains("theme = \"dark\"") || out.contains("needs_you = false"));
        }
    }

    /// Gives the file a new modification time (file systems can store two writes in a row
    /// with the same one).
    fn touch(path: &Path, secs: u64) {
        let f = std::fs::File::options().write(true).open(path).unwrap();
        f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + secs))
            .unwrap();
    }

    #[test]
    fn live_reload_looks_only_on_focus_or_once_a_second() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let current = load_or_migrate(&path, &dir.path().join("settings.json"));
        let mut file = ConfigFile::new(path.clone(), current.clone());
        let t0 = Instant::now();
        assert_eq!(file.poll(t0, false, &current), None, "unchanged");

        std::fs::write(&path, "[appearance]\nzen = true\n").unwrap();
        touch(&path, 1);
        let ms = Duration::from_millis;
        assert_eq!(
            file.poll(t0 + ms(500), false, &current),
            None,
            "not within a second of the last look"
        );
        let got = file.poll(t0 + ms(1000), false, &current).expect("changed");
        assert!(got.zen);
        let current = got;
        assert_eq!(
            file.poll(t0 + ms(2500), false, &current),
            None,
            "same file: not read again"
        );

        // Focus gain looks at once.
        std::fs::write(&path, "[appearance]\nzen = true\nui_scale = 1.2\n").unwrap();
        touch(&path, 2);
        let got = file.poll(t0 + ms(2600), true, &current).expect("changed");
        assert!((got.ui_scale - 1.2).abs() < f32::EPSILON);
        let current = got;

        // A broken edit keeps the current settings, and is not reported again.
        std::fs::write(&path, "[appearance\n").unwrap();
        touch(&path, 3);
        assert_eq!(file.poll(t0 + ms(4000), true, &current), None);
        assert_eq!(file.poll(t0 + ms(5000), true, &current), None);

        // The app's own writes are not read back.
        let mut file = ConfigFile::new(path.clone(), current.clone());
        let mine = Settings {
            pinned: true,
            ..current
        };
        file.save(&mine).unwrap();
        assert_eq!(file.poll(t0 + ms(9000), true, &mine), None);
    }

    #[test]
    fn edits_on_both_sides_merge() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let base = load_or_migrate(&path, &dir.path().join("settings.json"));
        let mut file = ConfigFile::new(path.clone(), base.clone());
        // The app turns pinned on (not saved yet); the user edits zen in the file.
        let local = Settings {
            pinned: true,
            ..base.clone()
        };
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("zen = false ", "zen = true  ");
        std::fs::write(&path, text).unwrap();
        touch(&path, 10);
        let merged = file.poll(Instant::now(), true, &local).expect("changed");
        assert!(merged.pinned && merged.zen, "both kept");
        // Saving writes the app's change and keeps the user's.
        assert_eq!(file.save(&merged).unwrap(), merged);
        assert_eq!(load(&path), Some(merged.clone()));

        // An edit the app has not seen yet survives a save of something else.
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("density = \"comfortable\"", "density = \"compact\"");
        std::fs::write(&path, text).unwrap();
        touch(&path, 11);
        let local = Settings {
            lock_layout: true,
            ..merged
        };
        let saved = file.save(&local).unwrap();
        assert!(saved.lock_layout);
        assert_eq!(saved.density, Density::Compact, "the user's edit is kept");
        assert_eq!(load(&path), Some(saved));
    }

    /// The looks' options merge one by one: an option typed into the file is kept when the app
    /// saves another one, of the same look or of any other.
    #[test]
    fn look_options_edited_on_both_sides_merge() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text = |s: &str| OptVal::Text(s.into());
        std::fs::write(
            &path,
            "[looks.deck]\nbody = \"red\"\nlegend = false\n\n[looks.metro]\ntext = \"large\"\n",
        )
        .unwrap();
        let base = load(&path).unwrap();
        let mut file = ConfigFile::new(path.clone(), base.clone());
        let mut polled = ConfigFile::new(path.clone(), base.clone());
        // In the app: the deck's motion, its legend back on, and the metro reset.
        let mut local = base;
        let deck = &mut local.look_options.get_mut("deck").unwrap().0;
        deck.insert("motion".into(), text("calm"));
        deck.remove("legend");
        local.look_options.remove("metro");
        // In an editor, before the app saved: the deck's body taken out and its text set, a
        // metro option added, the town's season set.
        std::fs::write(
            &path,
            "[looks.deck]\nlegend = false\ntext = \"small\"\n\n[looks.metro]\ntext = \"large\"\n\
             motion = \"still\"\n\n[looks.town]\nseason = \"autumn\"\n",
        )
        .unwrap();
        touch(&path, 1);
        let want = LookOptions::from([
            (
                "deck".into(),
                Opts(
                    [
                        ("motion".into(), text("calm")),
                        ("text".into(), text("small")),
                    ]
                    .into(),
                ),
            ),
            (
                "metro".into(),
                Opts([("motion".into(), text("still"))].into()),
            ),
            (
                "town".into(),
                Opts([("season".into(), text("autumn"))].into()),
            ),
        ]);
        // Whether the app sees the edit first or finds it when it saves.
        let seen = polled.poll(Instant::now(), true, &local).expect("changed");
        assert_eq!(seen.look_options, want);
        let saved = file.save(&local).unwrap();
        assert_eq!(saved.look_options, want);
        assert_eq!(load(&path), Some(saved));
    }

    /// The running app adopts an edit made to the file while it is awake, and acts on it.
    #[test]
    fn the_app_picks_up_an_edit() {
        use crate::app::{GlassBoxApp, StartOptions};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let settings = load_or_migrate(&path, &dir.path().join("settings.json"));
        let settings_path = path.clone();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1000.0, 700.0))
            .build_eframe(move |cc| {
                GlassBoxApp::new(
                    cc,
                    StartOptions {
                        settings,
                        settings_path,
                        hud: false,
                        pinned: false,
                        quality: QualitySetting::Medium,
                        ipc: Err("headless".into()),
                        transparent_surface: true,
                        headless: true,
                        watch_path: None,
                    },
                )
            });
        h.step();
        assert!(!h.state().test_settings().pinned);
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("pinned = false", "pinned = true")
            .replace("do_not_disturb = false", "do_not_disturb = true");
        std::fs::write(&path, text).unwrap();
        touch(&path, 20);
        h.state_mut().test_clear_commands();
        h.state_mut().test_skip_time(CHECK_EVERY * 2);
        h.step();
        let s = h.state().test_settings();
        assert!(s.pinned && s.dnd, "adopted");
        assert!(
            h.state()
                .test_viewport_commands()
                .contains(&egui::ViewportCommand::WindowLevel(
                    egui::WindowLevel::AlwaysOnTop
                )),
            "pinned on top"
        );
    }
}
