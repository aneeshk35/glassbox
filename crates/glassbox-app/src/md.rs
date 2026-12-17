//! A small Markdown renderer for Claude's replies.
//!
//! Blocks: paragraphs, `#` headings, `-`/`*`/`+`/`1.` list items (nested by indentation) and
//! fenced code (coloured by [`glassbox_core::highlight`]). Inline: `**bold**` (Medium weight),
//! `*italic*`, `` `code` `` (mono on a chip) and `[text](https://…)` links. Anything else, and any
//! unbalanced marker, stays literal. Parsing is linear in the text length and never panics.

use std::sync::Arc;

use egui::epaint::text::cursor::LayoutCursor;
use egui::text::{CCursor, CharIndex, LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, FontFamily, FontId, Galley, Rect, Stroke, pos2};
use glassbox_core::highlight::{LineState, highlight_line};

use crate::theme;

/// Deepest list nesting kept (deeper items render at this depth).
const MAX_INDENT: u8 = 4;
/// Longest link text and URL, in bytes; longer brackets stay literal.
const MAX_LINK_TEXT: usize = 300;
const MAX_URL: usize = 2_000;
/// How far back a closing `*`/`_` looks for its opener.
const MAX_LOOKBACK: usize = 32;
/// Indentation per list level, and the marker column of a list item.
const INDENT_W: f32 = 14.0;
const MARKER_W: f32 = 16.0;
/// Horizontal padding inside a code block.
const CODE_PAD: f32 = 8.0;
/// Horizontal padding inside an inline code chip.
const CODE_CHIP_PAD: i8 = 3;

/// One block of a Markdown document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    /// A paragraph; single line breaks are kept.
    Para(String),
    /// A `#` heading, `level` 1–6.
    Heading { level: u8, text: String },
    /// A list item: `n` is its number when `ordered`; `indent` its nesting depth (0 = top).
    ListItem {
        ordered: bool,
        n: u32,
        indent: u8,
        text: String,
    },
    /// A fenced code block and its info-string language (may be empty).
    Code { lang: String, lines: Vec<String> },
}

/// Inline style of a [`Span`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    /// An `http(s)` link target.
    pub link: Option<String>,
}

/// A run of text in one style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

/// Parses `text` into blocks.
pub fn parse(text: &str) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut lines = text.lines();
    // Whether the last block may take the next plain line (no blank line in between).
    let mut open = false;
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if let Some((fence, lang)) = fence_open(trimmed) {
            let mut code = Vec::new();
            for l in lines.by_ref() {
                if is_fence_close(l.trim(), fence) {
                    break;
                }
                code.push(l.to_owned());
            }
            out.push(Block::Code {
                lang: lang.to_owned(),
                lines: code,
            });
            open = false;
            continue;
        }
        if trimmed.is_empty() {
            open = false;
            continue;
        }
        let lead = leading_columns(line);
        if lead < 4
            && let Some((level, rest)) = heading(trimmed)
        {
            out.push(Block::Heading {
                level,
                text: rest.to_owned(),
            });
            open = false;
            continue;
        }
        if let Some((ordered, n, rest)) = list_marker(trimmed) {
            #[allow(clippy::cast_possible_truncation)]
            let indent = (lead / 2).min(usize::from(MAX_INDENT)) as u8;
            out.push(Block::ListItem {
                ordered,
                n,
                indent,
                text: rest.to_owned(),
            });
            open = true;
            continue;
        }
        match out.last_mut() {
            // A continuation line: kept as a line break inside the item.
            Some(Block::ListItem { text, .. }) if open && lead >= 2 => {
                text.push('\n');
                text.push_str(trimmed);
            }
            Some(Block::Para(text)) if open => {
                text.push('\n');
                text.push_str(line.trim());
            }
            _ => out.push(Block::Para(line.trim().to_owned())),
        }
        open = true;
    }
    out
}

/// Width of a line's indentation (a tab counts four).
fn leading_columns(line: &str) -> usize {
    let mut n = 0;
    for c in line.chars() {
        match c {
            ' ' => n += 1,
            '\t' => n += 4,
            _ => break,
        }
    }
    n
}

/// An opening fence (three or more `` ` `` or `~`): its marker and the language word.
fn fence_open(trimmed: &str) -> Option<(&str, &str)> {
    let ch = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let len = trimmed.bytes().take_while(|b| char::from(*b) == ch).count();
    if len < 3 {
        return None;
    }
    let (fence, info) = trimmed.split_at(len);
    // A backtick fence's info string has no backtick (else it is inline code).
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some((fence, info.split_whitespace().next().unwrap_or("")))
}

/// Whether `trimmed` closes a block opened by `fence`.
fn is_fence_close(trimmed: &str, fence: &str) -> bool {
    let Some(ch) = fence.chars().next() else {
        return false;
    };
    trimmed.len() >= fence.len() && trimmed.chars().all(|c| c == ch)
}

/// `## Title` → (2, "Title").
fn heading(trimmed: &str) -> Option<(u8, &str)> {
    let level = trimmed.bytes().take_while(|b| *b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &trimmed[level..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim_end();
    #[allow(clippy::cast_possible_truncation)]
    Some((level as u8, text))
}

/// A list marker at the start of `trimmed`: (ordered, number, the rest).
fn list_marker(trimmed: &str) -> Option<(bool, u32, &str)> {
    for m in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(m) {
            return Some((false, 0, rest.trim_start()));
        }
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    let rest = &trimmed[digits..];
    let rest = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    let n = trimmed[..digits].parse().ok()?;
    Some((true, n, rest.trim_start()))
}

/// A token of inline text before emphasis is matched.
#[derive(Debug)]
enum Tok {
    Text(String),
    Code(String),
    /// Link text and (for `http(s)` targets) the URL.
    Link(String, Option<String>),
    /// A run of `*` or `_`.
    Delim {
        ch: char,
        len: usize,
        can_open: bool,
        can_close: bool,
        /// Emphasis this run opens and closes (2 = bold, 1 = italic), in order.
        opens: Vec<u8>,
        closes: Vec<u8>,
    },
}

/// Parses inline markup into styled spans (adjacent spans of one style are merged).
pub fn spans(text: &str) -> Vec<Span> {
    let mut toks = tokenize(text);
    match_emphasis(&mut toks);
    let (mut bold, mut italic) = (0u32, 0u32);
    let mut out: Vec<Span> = Vec::new();
    for tok in toks {
        let base = Style {
            bold: bold > 0,
            italic: italic > 0,
            ..Style::default()
        };
        match tok {
            Tok::Text(s) => push(&mut out, &s, base),
            Tok::Code(s) => push(&mut out, &s, Style { code: true, ..base }),
            Tok::Link(s, url) => push(&mut out, &s, Style { link: url, ..base }),
            Tok::Delim {
                ch,
                len,
                opens,
                closes,
                ..
            } => {
                for k in &closes {
                    let n = if *k == 2 { &mut bold } else { &mut italic };
                    *n = n.saturating_sub(1);
                }
                let used: usize = opens.iter().chain(&closes).map(|k| usize::from(*k)).sum();
                let literal: String = std::iter::repeat_n(ch, len.saturating_sub(used)).collect();
                push(
                    &mut out,
                    &literal,
                    Style {
                        bold: bold > 0,
                        italic: italic > 0,
                        ..Style::default()
                    },
                );
                for k in &opens {
                    let n = if *k == 2 { &mut bold } else { &mut italic };
                    *n += 1;
                }
            }
        }
    }
    out
}

/// Appends `s` in `style`, merged into the last span when it has the same style.
fn push(out: &mut Vec<Span>, s: &str, style: Style) {
    if s.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(last) if last.style == style => last.text.push_str(s),
        _ => out.push(Span {
            text: s.to_owned(),
            style,
        }),
    }
}

/// Splits inline text into plain text, code spans, links and delimiter runs.
fn tokenize(text: &str) -> Vec<Tok> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    // Next index (in `chars`) of a `]`, a `)` and a backtick run of each length, for linear scans.
    let mut next_bracket = vec![n; n + 1];
    let mut next_paren = vec![n; n + 1];
    for i in (0..n).rev() {
        next_bracket[i] = if chars[i].1 == ']' {
            i
        } else {
            next_bracket[i + 1]
        };
        next_paren[i] = if chars[i].1 == ')' {
            i
        } else {
            next_paren[i + 1]
        };
    }
    let run_len = |i: usize, ch: char| chars[i..].iter().take_while(|(_, c)| *c == ch).count();
    // Backtick runs: (start, length), and for each run the next run of the same length.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < n {
        if chars[i].1 == '`' {
            let l = run_len(i, '`');
            runs.push((i, l));
            i += l;
        } else {
            i += 1;
        }
    }
    let mut next_same = vec![usize::MAX; runs.len()];
    let mut last_of_len: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for (k, (_, l)) in runs.iter().enumerate().rev() {
        if let Some(j) = last_of_len.insert(*l, k) {
            next_same[k] = j;
        }
    }
    let byte = |i: usize| chars.get(i).map_or(text.len(), |(b, _)| *b);
    let mut toks = Vec::new();
    let mut plain = String::new();
    let flush = |toks: &mut Vec<Tok>, plain: &mut String| {
        if !plain.is_empty() {
            toks.push(Tok::Text(std::mem::take(plain)));
        }
    };
    let mut run_k = 0;
    let mut i = 0;
    while i < n {
        let c = chars[i].1;
        match c {
            '`' => {
                while runs.get(run_k).is_some_and(|(s, _)| *s < i) {
                    run_k += 1;
                }
                let l = runs.get(run_k).map_or(1, |r| r.1);
                match next_same.get(run_k).and_then(|j| runs.get(*j)) {
                    Some((close, _)) => {
                        let inner = &text[byte(i + l)..byte(*close)];
                        let inner = if inner.len() >= 2
                            && inner.starts_with(' ')
                            && inner.ends_with(' ')
                            && !inner.trim().is_empty()
                        {
                            &inner[1..inner.len() - 1]
                        } else {
                            inner
                        };
                        flush(&mut toks, &mut plain);
                        toks.push(Tok::Code(inner.replace('\n', " ")));
                        i = close + l;
                    }
                    None => {
                        plain.push_str(&text[byte(i)..byte(i + l)]);
                        i += l;
                    }
                }
            }
            '[' => {
                let close = next_bracket[i + 1];
                let paren_ok = close < n
                    && chars.get(close + 1).is_some_and(|(_, c)| *c == '(')
                    && byte(close) - byte(i) <= MAX_LINK_TEXT;
                let end = if paren_ok { next_paren[close + 2] } else { n };
                let label = &text[byte(i + 1)..byte(close.min(n))];
                let url = if end < n {
                    text[byte(close + 2)..byte(end)].trim()
                } else {
                    ""
                };
                if paren_ok
                    && end < n
                    && !label.is_empty()
                    && !label.contains('[')
                    && url.len() <= MAX_URL
                    && !url.contains(char::is_whitespace)
                {
                    let web = url.starts_with("http://") || url.starts_with("https://");
                    flush(&mut toks, &mut plain);
                    toks.push(Tok::Link(label.to_owned(), web.then(|| url.to_owned())));
                    i = end + 1;
                } else {
                    plain.push('[');
                    i += 1;
                }
            }
            '*' | '_' => {
                let l = run_len(i, c);
                let before = i.checked_sub(1).map(|k| chars[k].1);
                let after = chars.get(i + l).map(|(_, c)| *c);
                let ws = |c: Option<char>| c.is_none_or(char::is_whitespace);
                let alnum = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
                let mut can_open = !ws(after);
                let mut can_close = !ws(before);
                if c == '_' {
                    // `snake_case` never emphasises.
                    can_open &= !alnum(before);
                    can_close &= !alnum(after);
                }
                flush(&mut toks, &mut plain);
                toks.push(Tok::Delim {
                    ch: c,
                    len: l,
                    can_open,
                    can_close,
                    opens: Vec::new(),
                    closes: Vec::new(),
                });
                i += l;
            }
            _ => {
                plain.push(c);
                i += 1;
            }
        }
    }
    flush(&mut toks, &mut plain);
    toks
}

/// Pairs delimiter runs into bold (two characters) and italic (one), CommonMark-style but with a
/// bounded look-back, so the work stays linear. Unpaired characters stay literal.
fn match_emphasis(toks: &mut [Tok]) {
    // Openers: (token index, characters still available).
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for k in 0..toks.len() {
        let Tok::Delim {
            ch,
            len,
            can_open,
            can_close,
            ..
        } = toks[k]
        else {
            continue;
        };
        let mut left = len;
        if can_close {
            while left > 0 {
                let found = stack
                    .iter()
                    .rev()
                    .take(MAX_LOOKBACK)
                    .position(|(o, _)| matches!(toks[*o], Tok::Delim { ch: c, .. } if c == ch));
                let Some(back) = found else { break };
                let at = stack.len() - 1 - back;
                let (o, avail) = stack[at];
                let used = if avail >= 2 && left >= 2 { 2 } else { 1 };
                if let Tok::Delim { opens, .. } = &mut toks[o] {
                    // Inner pairs close first, so they open last.
                    opens.insert(0, u8::try_from(used).unwrap_or(1));
                }
                if let Tok::Delim { closes, .. } = &mut toks[k] {
                    closes.push(u8::try_from(used).unwrap_or(1));
                }
                left -= used;
                // Openers between the pair can no longer match.
                stack.truncate(at + 1);
                if avail - used == 0 {
                    stack.pop();
                } else {
                    stack[at].1 = avail - used;
                }
            }
        }
        if can_open && left > 0 {
            stack.push((k, left));
        }
    }
}

/// A laid-out block, positioned relative to the top-left of the text column.
pub struct MdBlock {
    /// The block's text.
    pub galley: Arc<Galley>,
    /// The list marker (bullet or number), drawn left of the text.
    pub marker: Option<Arc<Galley>>,
    /// Left edge of the marker (or the text when there is none).
    pub x: f32,
    /// Left edge of the text.
    pub text_x: f32,
    /// Top of the block, from the top of the column.
    pub y: f32,
    /// A fenced code block (drawn on a darker plate).
    pub code: bool,
    /// Clickable link regions (relative to the galley) and their `http(s)` URLs.
    pub links: Vec<(Rect, String)>,
}

/// The Medium weight at `size`.
fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

/// Lays out `blocks` in a column `width` points wide, in `base` colour, with inline code on
/// `code_bg` chips. Every block (marker and text) fits in `width`.
pub fn layout(
    painter: &egui::Painter,
    blocks: &[Block],
    width: f32,
    base: Color32,
    code_bg: Color32,
) -> Vec<MdBlock> {
    let width = width.max(8.0);
    let mut out = Vec::with_capacity(blocks.len());
    let mut y = 0.0;
    let mut prev: Option<&Block> = None;
    for b in blocks {
        let gap = match (prev, b) {
            (None, _) => 0.0,
            (Some(Block::ListItem { .. }), Block::ListItem { .. }) => 2.0,
            (_, Block::Heading { .. }) => 8.0,
            _ => 6.0,
        };
        y += gap;
        let block = match b {
            Block::Para(text) => {
                let (galley, links) =
                    inline_galley(painter, text, theme::body(), (base, code_bg), width);
                MdBlock {
                    galley,
                    marker: None,
                    x: 0.0,
                    text_x: 0.0,
                    y,
                    code: false,
                    links,
                }
            }
            Block::Heading { level, text } => {
                let font = if *level == 1 {
                    FontId::new(theme::FONT_HEADING, FontFamily::Name("semibold".into()))
                } else {
                    medium(theme::FONT_LABEL)
                };
                let (galley, links) =
                    inline_galley(painter, text, font, (*theme::TEXT, code_bg), width);
                MdBlock {
                    galley,
                    marker: None,
                    x: 0.0,
                    text_x: 0.0,
                    y,
                    code: false,
                    links,
                }
            }
            Block::ListItem {
                ordered,
                n,
                indent,
                text,
            } => {
                let x = (f32::from(*indent) * INDENT_W).min((width - MARKER_W - 8.0).max(0.0));
                let marker_text = if *ordered {
                    format!("{n}.")
                } else if *indent % 2 == 0 {
                    "\u{2022}".to_owned()
                } else {
                    "\u{2013}".to_owned()
                };
                let marker = painter.layout_no_wrap(marker_text, theme::body(), *theme::DIM);
                let text_x = x + marker.size().x.max(MARKER_W - 6.0) + 6.0;
                let w = (width - text_x).max(1.0);
                let (galley, links) =
                    inline_galley(painter, text, theme::body(), (base, code_bg), w);
                // A marker wider than the column (a huge number) is cut.
                let marker = (text_x <= width).then_some(marker);
                MdBlock {
                    galley,
                    marker,
                    x,
                    text_x: text_x.min(width - 1.0).max(0.0),
                    y,
                    code: false,
                    links,
                }
            }
            Block::Code { lang, lines } => MdBlock {
                galley: code_galley(painter, lang, lines, (width - 2.0 * CODE_PAD).max(1.0)),
                marker: None,
                x: 0.0,
                text_x: CODE_PAD.min(width / 2.0),
                y: y + 4.0,
                code: true,
                links: Vec::new(),
            },
        };
        y = block.y + block.galley.size().y + if block.code { 4.0 } else { 0.0 };
        out.push(block);
        prev = Some(b);
    }
    out
}

/// Total height of laid-out blocks.
pub fn height(blocks: &[MdBlock]) -> f32 {
    blocks.last().map_or(0.0, |b| {
        b.y + b.galley.size().y + if b.code { 4.0 } else { 0.0 }
    })
}

/// Wrapping that keeps a galley within `width`.
fn wrap(width: f32) -> TextWrapping {
    TextWrapping {
        max_width: width.max(1.0),
        max_rows: usize::MAX,
        break_anywhere: false,
        overflow_character: None,
    }
}

/// Lays out one block's inline text in the `(text, code chip)` colours; returns the galley and
/// its link regions.
fn inline_galley(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    (base, code_bg): (Color32, Color32),
    width: f32,
) -> (Arc<Galley>, Vec<(Rect, String)>) {
    let spans = spans(text);
    // Wrapping does not count a chip's padding: leave room for it at the end of a row.
    let pad = if spans.iter().any(|s| s.style.code) {
        2.0 * f32::from(CODE_CHIP_PAD)
    } else {
        0.0
    };
    let mut job = LayoutJob {
        wrap: wrap(width - pad),
        ..LayoutJob::default()
    };
    // (first char, end char, url) of each link.
    let mut link_ranges: Vec<(usize, usize, String)> = Vec::new();
    let mut chars = 0usize;
    for s in spans {
        let mut f = TextFormat::simple(font.clone(), base);
        if s.style.bold {
            f.font_id = medium(font.size);
            f.color = *theme::TEXT;
        }
        f.italics = s.style.italic;
        if s.style.code {
            f.font_id = theme::num(font.size - 1.0);
            f.background = code_bg;
            // A little room inside the chip (it takes layout space, so neighbours never touch).
            f.background_margin = egui::Margin::symmetric(CODE_CHIP_PAD, 0);
            f.background_corner_radius = egui::CornerRadius::same(3);
            f.color = *theme::TEXT;
        }
        if let Some(url) = &s.style.link {
            f.color = *theme::INFO;
            f.underline = Stroke::new(1.0, theme::INFO.gamma_multiply(0.6));
            let n = s.text.chars().count();
            link_ranges.push((chars, chars + n, url.clone()));
        }
        chars += s.text.chars().count();
        job.append(&s.text, 0.0, f);
    }
    let galley = painter.layout_job(job);
    let links = link_ranges
        .into_iter()
        .flat_map(|(a, b, url)| {
            link_rects(&galley, a, b)
                .into_iter()
                .map(move |r| (r, url.clone()))
        })
        .collect();
    (galley, links)
}

/// The rectangles (one per row) covering characters `a..b` of `galley`.
fn link_rects(galley: &Galley, a: usize, b: usize) -> Vec<Rect> {
    let start = galley.layout_from_cursor(CCursor::new(a));
    let end = galley.layout_from_cursor(CCursor::new(b));
    let mut out = Vec::new();
    for row in start.row..=end.row {
        let Some(placed) = galley.rows.get(row) else {
            break;
        };
        let c0 = if row == start.row {
            start.column
        } else {
            CharIndex(0)
        };
        let c1 = if row == end.row {
            end.column
        } else {
            placed.char_count_excluding_newline()
        };
        let r0 = galley.pos_from_layout_cursor(&LayoutCursor { row, column: c0 });
        let r1 = galley.pos_from_layout_cursor(&LayoutCursor { row, column: c1 });
        if r1.min.x > r0.min.x {
            out.push(Rect::from_min_max(
                pos2(r0.min.x, r0.min.y),
                pos2(r1.min.x, r1.max.y),
            ));
        }
    }
    out
}

/// Lays out a fenced code block, each line coloured by the highlighter.
fn code_galley(painter: &egui::Painter, lang: &str, lines: &[String], width: f32) -> Arc<Galley> {
    let mut job = LayoutJob {
        wrap: wrap(width),
        ..LayoutJob::default()
    };
    let font = theme::mono();
    let mut state = LineState::default();
    for (k, line) in lines.iter().enumerate() {
        if k > 0 {
            job.append("\n", 0.0, TextFormat::simple(font.clone(), *theme::TEXT));
        }
        let mut at = 0;
        for sp in highlight_line(lang, line, &mut state) {
            // Spans are byte ranges on char boundaries; anything else falls back to plain.
            let (Some(gap), Some(tok)) = (line.get(at..sp.start), line.get(sp.start..sp.end))
            else {
                continue;
            };
            job.append(gap, 0.0, TextFormat::simple(font.clone(), *theme::TEXT));
            job.append(
                tok,
                0.0,
                TextFormat::simple(font.clone(), theme::token_color(sp.kind)),
            );
            at = sp.end;
        }
        if let Some(rest) = line.get(at..) {
            job.append(rest, 0.0, TextFormat::simple(font.clone(), *theme::TEXT));
        }
    }
    if lines.is_empty() {
        job.append(" ", 0.0, TextFormat::simple(font, *theme::TEXT));
    }
    painter.layout_job(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(s: &str) -> Span {
        Span {
            text: s.into(),
            style: Style::default(),
        }
    }

    fn styled(s: &str, f: impl FnOnce(&mut Style)) -> Span {
        let mut style = Style::default();
        f(&mut style);
        Span {
            text: s.into(),
            style,
        }
    }

    #[test]
    fn bold_and_italic() {
        assert_eq!(
            spans("a **Landing page**: b"),
            vec![
                plain("a "),
                styled("Landing page", |s| s.bold = true),
                plain(": b")
            ]
        );
        assert_eq!(
            spans("*it* and _em_"),
            vec![
                styled("it", |s| s.italic = true),
                plain(" and "),
                styled("em", |s| s.italic = true)
            ]
        );
        assert_eq!(
            spans("**bold *both* bold**"),
            vec![
                styled("bold ", |s| s.bold = true),
                styled("both", |s| {
                    s.bold = true;
                    s.italic = true;
                }),
                styled(" bold", |s| s.bold = true)
            ]
        );
        assert_eq!(spans("snake_case_name"), vec![plain("snake_case_name")]);
        assert_eq!(spans("2 * 3 * 4"), vec![plain("2 * 3 * 4")]);
    }

    #[test]
    fn inline_code() {
        assert_eq!(
            spans("run `npm test` now"),
            vec![
                plain("run "),
                styled("npm test", |s| s.code = true),
                plain(" now")
            ]
        );
        assert_eq!(spans("``a ` b``"), vec![styled("a ` b", |s| s.code = true)]);
        // Markers inside code stay literal.
        assert_eq!(spans("`**x**`"), vec![styled("**x**", |s| s.code = true)]);
    }

    #[test]
    fn links() {
        assert_eq!(
            spans("see [docs](https://example.com/a) ok"),
            vec![
                plain("see "),
                styled("docs", |s| s.link = Some("https://example.com/a".into())),
                plain(" ok")
            ]
        );
        // Other schemes keep their text, unlinked.
        assert_eq!(spans("[main](src/main.rs)"), vec![plain("main")]);
        assert_eq!(spans("[x] (y)"), vec![plain("[x] (y)")]);
        assert_eq!(spans("[open](https://x"), vec![plain("[open](https://x")]);
    }

    #[test]
    fn unbalanced_markers_stay_literal() {
        assert_eq!(spans("**open"), vec![plain("**open")]);
        assert_eq!(spans("a `tick"), vec![plain("a `tick")]);
        assert_eq!(spans("*a **b"), vec![plain("*a **b")]);
        assert_eq!(
            spans("**a*"),
            vec![plain("*"), styled("a", |s| s.italic = true)]
        );
        assert_eq!(spans("[x"), vec![plain("[x")]);
        assert_eq!(spans(""), Vec::<Span>::new());
    }

    #[test]
    fn headings_lists_and_paragraphs() {
        let b =
            parse("# Title\n\nFirst line\nsecond line\n\n- one\n  more\n  - nested\n2. two\n#nope");
        assert_eq!(
            b,
            vec![
                Block::Heading {
                    level: 1,
                    text: "Title".into()
                },
                Block::Para("First line\nsecond line".into()),
                Block::ListItem {
                    ordered: false,
                    n: 0,
                    indent: 0,
                    text: "one\nmore".into()
                },
                Block::ListItem {
                    ordered: false,
                    n: 0,
                    indent: 1,
                    text: "nested".into()
                },
                Block::ListItem {
                    ordered: true,
                    n: 2,
                    indent: 0,
                    text: "two".into()
                },
                Block::Para("#nope".into()),
            ]
        );
        assert_eq!(
            parse("**Bold**: not a list"),
            vec![Block::Para("**Bold**: not a list".into())]
        );
    }

    #[test]
    fn fences() {
        let b = parse("Before\n```rust\nfn main() {}\n\nlet x = 1;\n```\nAfter\n~~~\nraw\n");
        assert_eq!(
            b,
            vec![
                Block::Para("Before".into()),
                Block::Code {
                    lang: "rust".into(),
                    lines: vec!["fn main() {}".into(), String::new(), "let x = 1;".into()]
                },
                Block::Para("After".into()),
                // An unclosed fence runs to the end.
                Block::Code {
                    lang: String::new(),
                    lines: vec!["raw".into()]
                },
            ]
        );
        assert_eq!(
            parse("```not a fence``` text"),
            vec![Block::Para("```not a fence``` text".into())]
        );
    }

    /// Runs `f` with a painter that has the app's fonts.
    fn with_painter(f: impl FnOnce(&egui::Painter)) {
        let ctx = egui::Context::default();
        ctx.set_fonts(theme::font_definitions());
        let mut f = Some(f);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            if let Some(f) = f.take() {
                f(ui.painter());
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn layout_links_and_widths() {
        with_painter(|p| {
            let blocks = parse(
                "## Done\n\n- **Landing page**: see [the docs](https://example.com) for more words here\n\n```js\nconst a = 1;\n```",
            );
            let out = layout(p, &blocks, 220.0, *theme::TEXT, *theme::SURFACE_3);
            assert_eq!(out.len(), 3);
            assert!(out[1].marker.is_some());
            assert_eq!(out[1].links.len(), 1, "one row of link");
            assert_eq!(out[1].links[0].1, "https://example.com");
            assert!(out[2].code);
            assert!(!out[1].galley.text().contains("**"), "no asterisks");
            for b in &out {
                assert!(b.text_x + b.galley.size().x <= 220.5, "{}", b.galley.text());
            }
            assert!(height(&out) > 0.0);
        });
    }

    /// Hostile inputs (random bytes, deep nesting, huge runs) never panic, and every block fits.
    #[test]
    fn fuzz_never_panics_and_fits() {
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            seed >> 33
        };
        const ALPHABET: &[u8] = b"*_`[]()#-+. \n\t1abc~!>h:/\\";
        let mut inputs: Vec<String> = Vec::new();
        for _ in 0..10_000 {
            let len = usize::try_from(next() % 40).unwrap_or(0);
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    let r = next();
                    if r % 7 == 0 {
                        u8::try_from(r % 256).unwrap_or(b'x')
                    } else {
                        ALPHABET[usize::try_from(r).unwrap_or(0) % ALPHABET.len()]
                    }
                })
                .collect();
            inputs.push(String::from_utf8_lossy(&bytes).into_owned());
        }
        let extreme = [
            "*".repeat(20_000),
            "`".repeat(9_999),
            "[".repeat(5_000) + &"](".repeat(5_000),
            "**a".repeat(3_000),
            format!(
                "请重构整个项目 🚀 {}",
                "and **make** it _fast_ ".repeat(400)
            ),
            "日本語|한국어|العربية|\u{202e}reversed `code` **bold**".to_owned(),
            format!("```\n{}", "x".repeat(10_000)),
            "- ".repeat(1_000),
            "#".repeat(100),
            format!("{}1. deep", " ".repeat(400)),
        ];
        for s in inputs.iter().chain(&extreme) {
            let blocks = parse(s);
            for b in &blocks {
                if let Block::Para(t)
                | Block::Heading { text: t, .. }
                | Block::ListItem { text: t, .. } = b
                {
                    let _ = spans(t);
                }
            }
        }
        with_painter(|p| {
            for (k, s) in inputs.iter().step_by(50).chain(&extreme).enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let width = 40.0 + (k % 13) as f32 * 37.0;
                for b in layout(p, &parse(s), width, *theme::TEXT, *theme::SURFACE_3) {
                    assert!(
                        b.text_x + b.galley.size().x <= width + 0.5,
                        "{width} {}: {:?}",
                        b.galley.size().x,
                        b.galley.text().chars().take(40).collect::<String>()
                    );
                }
            }
        });
    }
}
