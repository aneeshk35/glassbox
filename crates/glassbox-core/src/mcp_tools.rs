//! The GlassBox MCP tools: names, descriptions, JSON Schemas and typed arguments.
//!
//! `glassbox-mcp` advertises these through `tools/list`, validates `tools/call` arguments by
//! deserialising into the typed structs below, and forwards the call to the app as a
//! [`crate::protocol::McpToolPayload`]. [`crate::normalize`] turns the payload into events.
//!
//! Descriptions are kept short on purpose: every word here is sent to the model as context in each
//! conversation where the server is enabled.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::scene::SceneOp;

pub const TOOL_SCENE_APPLY: &str = "scene_apply";
pub const TOOL_CODE_SHOW: &str = "code_show";
pub const TOOL_PREVIEW_WRITE: &str = "preview_write";
pub const TOOL_STATUS_NOTE: &str = "status_note";

/// All tool names, in the order they are listed.
pub const ALL_TOOLS: [&str; 4] = [
    TOOL_SCENE_APPLY,
    TOOL_CODE_SHOW,
    TOOL_PREVIEW_WRITE,
    TOOL_STATUS_NOTE,
];

/// Most files one `preview_write` call may write.
pub const MAX_PREVIEW_FILES: usize = 64;
/// Largest single preview file, in bytes.
pub const MAX_PREVIEW_FILE_BYTES: usize = 4 * 1024 * 1024;
/// Most ops in one `scene_apply` call.
pub const MAX_SCENE_OPS: usize = 2_000;

/// Arguments of `scene_apply`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SceneApplyArgs {
    pub ops: Vec<SceneOp>,
}

/// Arguments of `code_show`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CodeShowArgs {
    /// Display path / file name.
    pub path: String,
    pub content: String,
    /// Language id override (otherwise inferred from the extension).
    #[serde(default)]
    pub language: Option<String>,
}

/// One file of `preview_write`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PreviewFile {
    /// Relative path inside the preview project, `/`-separated, no `..`.
    pub path: String,
    pub content: String,
}

/// Arguments of `preview_write`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PreviewWriteArgs {
    pub files: Vec<PreviewFile>,
    /// Preview project name (sanitised); default "default".
    #[serde(default)]
    pub project: Option<String>,
    /// File to open, default "index.html".
    #[serde(default)]
    pub entry: Option<String>,
    /// Open the preview in the browser (default true on first write).
    #[serde(default)]
    pub open: Option<bool>,
}

/// Arguments of `status_note`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StatusNoteArgs {
    pub text: String,
    /// "info" | "success" | "warning" | "error".
    #[serde(default)]
    pub level: Option<crate::event::Level>,
}

/// Longest caller-provided string (path, project, tool name) echoed into a message, in chars.
pub const MAX_ECHO_CHARS: usize = 120;

/// Shortens a caller-provided string for an error or result message to at most
/// [`MAX_ECHO_CHARS`] characters plus an ellipsis, so bad input of many MiB is not copied back
/// into the model's context.
pub fn clip(s: &str) -> Cow<'_, str> {
    match s.char_indices().nth(MAX_ECHO_CHARS) {
        None => Cow::Borrowed(s),
        Some((cut, _)) => Cow::Owned(format!("{}\u{2026}", &s[..cut])),
    }
}

/// Validates a preview path: relative, `/` or `\` separated, no empty, `.` or `..` components, no
/// drive prefixes, at most 16 components of [A-Za-z0-9._-] each. Returns the normalised
/// `/`-separated path.
pub fn validate_preview_path(path: &str) -> Result<String, String> {
    let parts: Vec<&str> = path.split(['/', '\\']).collect();
    if parts.is_empty() || parts.len() > 16 {
        return Err(format!(
            "preview path '{}' must have 1..=16 components",
            clip(path)
        ));
    }
    for p in &parts {
        let ok = !p.is_empty()
            && *p != "."
            && *p != ".."
            && p.len() <= 128
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !ok {
            return Err(format!(
                "preview path '{}' is invalid: use relative paths of letters, digits, '.', '_', '-'",
                clip(path)
            ));
        }
    }
    Ok(parts.join("/"))
}

/// The `tools` array returned by `tools/list`.
pub fn tool_definitions() -> Value {
    let vec3 = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let color = json!({
        "description":"'#rrggbb', a name (orange, glass, concrete, grass, water...) or [r,g,b] 0..1",
        "anyOf":[{"type":"string"},{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":4}]
    });
    let shape = json!({
        "type":"object",
        "description":"Sits on y=0 at its position. box{size:[w,h,d]} | extrude{points:[[x,z]...] CCW, height} | cylinder{radius,height,segments?} | plane{size:[w,d]}",
        "properties":{
            "kind":{"type":"string","enum":["box","extrude","cylinder","plane"]},
            "size":{"type":"array","items":{"type":"number"}},
            "points":{"type":"array","items":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}},
            "height":{"type":"number"},
            "radius":{"type":"number"},
            "segments":{"type":"integer"}
        },
        "required":["kind"]
    });
    json!([
        {
            "name": TOOL_SCENE_APPLY,
            "title": "GlassBox: build 3D scene",
            "description": "Show a 3D scene in the user's GlassBox viewport, built up live. Send a batch of ops. \
    op=add{id,shape,position?,rotation?(deg),scale?,color?,opacity?,emissive?,wireframe?,tag?} | \
    update{id,...fields} | array{id,shape,count:[nx,ny,nz],spacing:[x,y,z],origin?,heights?:[y-scales],colors?,tag?} (instances are id/0..n; use for cities, grids) | \
    remove{ids?,tag?} | select{ids} (orange highlight) | clear | light{id,kind:sun|point|spot,position?,direction?,color?,intensity?,volumetric?} | \
    camera{target?,distance?,yaw_deg?,pitch_deg?,fit_all?} | grid{size?,spacing?,visible?}. Units are metres, y is up. Returns counts and any errors.",
            "inputSchema": {
                "type":"object",
                "properties":{
                    "ops":{
                        "type":"array",
                        "maxItems": MAX_SCENE_OPS,
                        "items":{
                            "type":"object",
                            "properties":{
                                "op":{"type":"string","enum":["add","update","array","remove","select","clear","light","camera","grid"]},
                                "id":{"type":"string"},
                                "ids":{"type":"array","items":{"type":"string"}},
                                "shape": shape,
                                "position": vec3, "rotation": vec3, "scale": vec3,
                                "origin": vec3, "spacing": vec3, "direction": vec3, "target": vec3,
                                "count":{"type":"array","items":{"type":"integer","minimum":1},"minItems":3,"maxItems":3},
                                "heights":{"type":"array","items":{"type":"number"}},
                                "colors":{"type":"array","items": color},
                                "color": color,
                                "opacity":{"type":"number"},
                                "emissive":{"type":"number"},
                                "wireframe":{"type":"boolean"},
                                "tag":{"type":"string"},
                                "kind":{"type":"string","enum":["sun","point","spot"]},
                                "intensity":{"type":"number"},
                                "volumetric":{"type":"boolean"},
                                "distance":{"type":"number"},
                                "yaw_deg":{"type":"number"},
                                "pitch_deg":{"type":"number"},
                                "fit_all":{"type":"boolean"},
                                "size":{"type":"number"},
                                "visible":{"type":"boolean"}
                            },
                            "required":["op"]
                        }
                    }
                },
                "required":["ops"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false}
        },
        {
            "name": TOOL_CODE_SHOW,
            "title": "GlassBox: show code",
            "description": "Stream a file's contents into the user's GlassBox code panel (display only; nothing is written to disk). Use when writing code in chat so the user can watch it.",
            "inputSchema": {
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"File name shown in the panel, e.g. src/app.tsx"},
                    "content":{"type":"string"},
                    "language":{"type":"string","description":"Optional, inferred from the extension"}
                },
                "required":["path","content"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true, "openWorldHint": false}
        },
        {
            "name": TOOL_PREVIEW_WRITE,
            "title": "GlassBox: live web preview",
            "description": "Write HTML/CSS/JS files into a private GlassBox preview folder and show them live in the user's browser (auto-reloads on each call). Paths are relative, e.g. index.html, css/site.css.",
            "inputSchema": {
                "type":"object",
                "properties":{
                    "files":{
                        "type":"array",
                        "maxItems": MAX_PREVIEW_FILES,
                        "items":{
                            "type":"object",
                            "properties":{"path":{"type":"string"},"content":{"type":"string"}},
                            "required":["path","content"],
                            "additionalProperties": false
                        }
                    },
                    "project":{"type":"string","description":"Preview project name, default 'default'"},
                    "entry":{"type":"string","description":"File to open, default index.html"},
                    "open":{"type":"boolean","description":"Open in the browser (default: only on first write)"}
                },
                "required":["files"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        },
        {
            "name": TOOL_STATUS_NOTE,
            "title": "GlassBox: status note",
            "description": "Show a one-line status in the GlassBox HUD (e.g. 'Laying out street grid'). Optional; costs tokens, so use sparingly.",
            "inputSchema": {
                "type":"object",
                "properties":{
                    "text":{"type":"string","maxLength": 200},
                    "level":{"type":"string","enum":["info","success","warning","error"]}
                },
                "required":["text"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true, "openWorldHint": false}
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definitions_cover_all_tools() {
        let defs = tool_definitions();
        let names: Vec<&str> = defs
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ALL_TOOLS);
        for d in defs.as_array().unwrap() {
            assert_eq!(d["inputSchema"]["type"], "object");
        }
    }

    #[test]
    fn preview_paths() {
        assert_eq!(
            validate_preview_path("css\\site.css").unwrap(),
            "css/site.css"
        );
        assert!(validate_preview_path("../x.html").is_err());
        assert!(validate_preview_path("/abs.html").is_err());
        assert!(validate_preview_path("C:/x.html").is_err());
        assert!(validate_preview_path("a//b").is_err());
        assert!(validate_preview_path("ok-file_1.min.js").is_ok());
        let huge = format!("{}!", "a".repeat(1_000_000));
        let err = validate_preview_path(&huge).unwrap_err();
        assert!(err.len() < 400, "{} bytes", err.len());
    }

    #[test]
    fn clip_bounds_echoed_text() {
        assert_eq!(clip("short"), "short");
        let exact = "x".repeat(MAX_ECHO_CHARS);
        assert_eq!(clip(&exact), exact.as_str());
        let long = "\u{e9}".repeat(MAX_ECHO_CHARS + 5);
        let c = clip(&long);
        assert_eq!(c.chars().count(), MAX_ECHO_CHARS + 1);
        assert!(c.ends_with('\u{2026}'));
    }

    #[test]
    fn typed_args_reject_unknown_fields() {
        let bad = json!({"path":"a","content":"b","extra":1});
        assert!(serde_json::from_value::<CodeShowArgs>(bad).is_err());
        let ok = json!({"ops":[{"op":"clear"}]});
        assert!(serde_json::from_value::<SceneApplyArgs>(ok).is_ok());
    }
}
