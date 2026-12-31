//! What can be changed about each look.
//!
//! A look lists its options as [`OptDef`]s: the settings window draws them, `config.toml` stores
//! them (`[looks.<look>]`), and the look reads them through [`Opts`], which always answers with a
//! valid value (a missing or wrong one reads as the default).

use std::collections::BTreeMap;

use egui::Color32;
use serde::{Deserialize, Serialize};

/// A stored option value. In `config.toml` it is a plain string, boolean or number.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OptVal {
    /// On or off.
    Bool(bool),
    /// A number (a [`OptKind::Range`]).
    Num(f64),
    /// A choice's id, or a colour as `#rrggbb`.
    Text(String),
}

/// What an option can be set to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OptKind {
    /// One of a few named things: `(id, label)`. The first is the default.
    Choice(&'static [(&'static str, &'static str)]),
    /// On or off.
    Toggle(bool),
    /// A number in `min..=max`, in steps of `step`.
    Range {
        min: f64,
        max: f64,
        step: f64,
        default: f64,
        /// Shown after the number (`"%"`, `" lines"`).
        unit: &'static str,
    },
    /// A colour (`#rrggbb`); `""` keeps the look's own.
    Colour,
}

/// One option.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OptDef {
    /// Its key in `config.toml` (lower case, `_`).
    pub key: &'static str,
    /// Its name in the settings window.
    pub label: &'static str,
    /// One plain sentence on what it does.
    pub help: &'static str,
    pub kind: OptKind,
}

/// The options every look has.
pub const COMMON: &[OptDef] = &[
    OptDef {
        key: "motion",
        label: "Motion",
        help: "Calm keeps only the moves that show something happened. Still shows none.",
        kind: OptKind::Choice(&[("full", "Full"), ("calm", "Calm"), ("still", "Still")]),
    },
    OptDef {
        key: "scope",
        label: "Shows",
        help: "The task being worked on, or everything since the chat began.",
        kind: OptKind::Choice(&[("task", "This task"), ("chat", "Whole chat")]),
    },
    OptDef {
        key: "text",
        label: "Small text",
        help: "The size of labels and code. The big words keep theirs.",
        kind: OptKind::Choice(&[("normal", "Normal"), ("large", "Large"), ("small", "Small")]),
    },
    OptDef {
        key: "legend",
        label: "Explain the picture",
        help: "A short key that says what the colours and shapes mean.",
        kind: OptKind::Toggle(true),
    },
];

/// The options of one look: what the user set, read against the look's [`OptDef`]s.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Opts(pub BTreeMap<String, OptVal>);

/// The definition of `key` among `defs` and the common options.
fn def<'a>(defs: &'a [OptDef], key: &str) -> Option<&'a OptDef> {
    defs.iter().chain(COMMON).find(|d| d.key == key)
}

impl Opts {
    /// The id of a [`OptKind::Choice`].
    pub fn choice(&self, defs: &[OptDef], key: &str) -> &'static str {
        let Some(OptKind::Choice(items)) = def(defs, key).map(|d| d.kind) else {
            debug_assert!(false, "{key} is not a choice");
            return "";
        };
        let set = match self.0.get(key) {
            Some(OptVal::Text(s)) => items.iter().find(|(id, _)| id == s),
            _ => None,
        };
        set.or(items.first()).map_or("", |(id, _)| id)
    }

    /// A [`OptKind::Toggle`].
    pub fn on(&self, defs: &[OptDef], key: &str) -> bool {
        let Some(OptKind::Toggle(default)) = def(defs, key).map(|d| d.kind) else {
            debug_assert!(false, "{key} is not a toggle");
            return false;
        };
        match self.0.get(key) {
            Some(OptVal::Bool(b)) => *b,
            _ => default,
        }
    }

    /// A [`OptKind::Range`], clamped to its range.
    pub fn num(&self, defs: &[OptDef], key: &str) -> f32 {
        let Some(OptKind::Range {
            min, max, default, ..
        }) = def(defs, key).map(|d| d.kind)
        else {
            debug_assert!(false, "{key} is not a range");
            return 0.0;
        };
        #[allow(clippy::cast_possible_truncation)]
        match self.0.get(key) {
            Some(OptVal::Num(n)) if n.is_finite() => n.clamp(min, max) as f32,
            _ => default as f32,
        }
    }

    /// A [`OptKind::Colour`], or `own` when the user set none.
    pub fn colour(&self, key: &str, own: Color32) -> Color32 {
        match self.0.get(key) {
            Some(OptVal::Text(s)) => parse_colour(s).unwrap_or(own),
            _ => own,
        }
    }

    /// Sets `key`; setting the default removes it, so the file only holds what was changed.
    pub fn set(&mut self, defs: &[OptDef], key: &str, v: OptVal) {
        let default = def(defs, key).map(|d| default_of(d.kind));
        if default.as_ref() == Some(&v) {
            self.0.remove(key);
        } else {
            self.0.insert(key.to_owned(), v);
        }
    }

    /// Only the entries that `defs` knows and that have a valid value.
    pub fn sanitized(&self, defs: &[OptDef]) -> Opts {
        Opts(
            self.0
                .iter()
                .filter(|(k, v)| def(defs, k).is_some_and(|d| valid(d.kind, v)))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        )
    }
}

/// The default of an option.
pub fn default_of(kind: OptKind) -> OptVal {
    match kind {
        OptKind::Choice(items) => OptVal::Text(items.first().map_or("", |(id, _)| id).to_owned()),
        OptKind::Toggle(b) => OptVal::Bool(b),
        OptKind::Range { default, .. } => OptVal::Num(default),
        OptKind::Colour => OptVal::Text(String::new()),
    }
}

/// Whether `v` can be the value of an option of `kind`.
pub fn valid(kind: OptKind, v: &OptVal) -> bool {
    match (kind, v) {
        (OptKind::Choice(items), OptVal::Text(s)) => items.iter().any(|(id, _)| id == s),
        (OptKind::Toggle(_), OptVal::Bool(_)) => true,
        (OptKind::Range { min, max, .. }, OptVal::Num(n)) => {
            n.is_finite() && *n >= min && *n <= max
        }
        (OptKind::Colour, OptVal::Text(s)) => s.is_empty() || parse_colour(s).is_some(),
        _ => false,
    }
}

/// `#rrggbb` as an opaque colour.
pub fn parse_colour(s: &str) -> Option<Color32> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(hex, 16).ok()?;
    let [_, r, g, b] = n.to_be_bytes();
    Some(Color32::from_rgb(r, g, b))
}

/// An opaque colour as `#rrggbb`.
pub fn colour_text(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFS: &[OptDef] = &[
        OptDef {
            key: "ink",
            label: "Ink",
            help: "",
            kind: OptKind::Choice(&[("black", "Black"), ("blue", "Blue")]),
        },
        OptDef {
            key: "rows",
            label: "Rows",
            help: "",
            kind: OptKind::Range {
                min: 5.0,
                max: 20.0,
                step: 1.0,
                default: 10.0,
                unit: "",
            },
        },
    ];

    #[test]
    fn wrong_or_missing_values_read_as_the_default() {
        let mut o = Opts::default();
        assert_eq!(o.choice(DEFS, "ink"), "black");
        o.0.insert("ink".into(), OptVal::Text("mauve".into()));
        o.0.insert("rows".into(), OptVal::Num(99.0));
        o.0.insert("nonsense".into(), OptVal::Bool(true));
        assert_eq!(o.choice(DEFS, "ink"), "black");
        assert!((o.num(DEFS, "rows") - 20.0).abs() < f32::EPSILON);
        assert_eq!(o.sanitized(DEFS), Opts::default());
        o.set(DEFS, "ink", OptVal::Text("blue".into()));
        assert_eq!(o.choice(DEFS, "ink"), "blue");
        o.set(DEFS, "ink", OptVal::Text("black".into()));
        assert!(!o.0.contains_key("ink"));
    }

    #[test]
    fn colours_round_trip() {
        let c = parse_colour("#ff8000").unwrap();
        assert_eq!(colour_text(c), "#ff8000");
        assert!(parse_colour("ff8000").is_none());
        assert!(parse_colour("#ff80zz").is_none());
    }
}
