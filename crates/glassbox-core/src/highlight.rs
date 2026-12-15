//! Small, dependency-free syntax highlighter for the code stream.
//!
//! INTERFACE CONTRACT (the app depends on these exact names/signatures):
//! * `enum TokenKind { Plain, Keyword, Type, String, Number, Comment, Punct, Function, Tag,
//!    Attribute, Macro }`
//! * `struct Span { start: usize, end: usize, kind: TokenKind }` (byte offsets into the line)
//! * `struct LineState` (Default + Clone + Copy + PartialEq): carries block comments / multi-line
//!   strings across lines
//! * `fn highlight_line(language: &str, line: &str, state: &mut LineState) -> Vec<Span>` — spans
//!   cover the whole line, in order, with no gaps or overlaps, on char boundaries.
//!
//! Additional public item: [`canonical_language`] maps names and aliases ("py", "tsx", "c++",
//! "PowerShell", ...) to the language ids of [`crate::event::language_for_path`].
//!
//! Languages: a table-driven C-like lexer serves rust, typescript, javascript, go, java, c,
//! csharp, swift, shader, python, ruby, shell and sql; html, css, json, markdown, toml and yaml
//! have dedicated lexers; anything else ("text") is one plain span. Every lexer runs in time
//! linear in the line length and never panics. Adjacent spans of the same kind are merged.

/// Token classes the code panel colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Plain,
    Keyword,
    Type,
    String,
    Number,
    Comment,
    Punct,
    Function,
    Tag,
    Attribute,
    Macro,
}

/// A highlighted byte range of one line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: TokenKind,
}

/// State carried from one line to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LineState {
    pub in_block_comment: bool,
    /// Inside a multi-line string; the byte is the closing delimiter (`"`, `'`, `` ` ``) and the
    /// bool says whether it is tripled (Python `"""`). `#` marks a Rust raw string (`r#"…"#`).
    pub in_string: Option<(u8, bool)>,
    /// Language-specific sub-mode: HTML tag / script / style context, Markdown fenced-code
    /// language, YAML block-scalar indentation. 0 = none.
    pub mode: u8,
    /// Brace depth (CSS: inside a declaration block when > 0).
    pub depth: u8,
}

/// Highlights one line (without its newline).
pub fn highlight_line(language: &str, line: &str, state: &mut LineState) -> Vec<Span> {
    if line.is_empty() {
        return Vec::new();
    }
    let lang = canonical_language(language).unwrap_or("text");
    lex_language(lang, line, state)
}

/// Maps a language name or alias (case-insensitive) to a highlighter language id, or `None`
/// when unknown.
pub fn canonical_language(name: &str) -> Option<&'static str> {
    let lower = name.trim().to_ascii_lowercase();
    let id = match lower.as_str() {
        "rust" | "rs" => "rust",
        "typescript" | "ts" | "tsx" | "mts" | "cts" => "typescript",
        "javascript" | "js" | "jsx" | "mjs" | "cjs" | "node" => "javascript",
        "python" | "py" | "python3" | "pyi" | "bpy" => "python",
        "html" | "htm" | "xhtml" | "xml" | "svg" | "vue" | "svelte" => "html",
        "css" | "scss" | "sass" | "less" => "css",
        "json" | "jsonc" | "json5" => "json",
        "markdown" | "md" | "mdx" => "markdown",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "shell" | "sh" | "bash" | "zsh" | "fish" | "console" | "shellscript" | "powershell"
        | "ps1" | "pwsh" | "bat" | "cmd" => "shell",
        "go" | "golang" => "go",
        "java" | "kotlin" | "kt" | "kts" | "scala" => "java",
        "c" | "h" | "cpp" | "c++" | "cc" | "cxx" | "hpp" | "objc" | "objective-c" => "c",
        "csharp" | "c#" | "cs" => "csharp",
        "swift" => "swift",
        "ruby" | "rb" => "ruby",
        "sql" | "postgres" | "postgresql" | "mysql" | "sqlite" | "plpgsql" => "sql",
        "shader" | "glsl" | "wgsl" | "hlsl" | "metal" | "frag" | "vert" => "shader",
        "text" | "txt" | "plain" | "plaintext" => "text",
        _ => return None,
    };
    Some(id)
}

fn lex_language(lang: &str, line: &str, st: &mut LineState) -> Vec<Span> {
    match lang {
        "html" => html(line, st),
        "css" => css(line, st),
        "json" => json(line, st),
        "markdown" => markdown(line, st),
        "toml" => toml(line, st),
        "yaml" => yaml(line, st),
        other => match code_spec(other) {
            Some(spec) => code(line, spec, st),
            None => plain(line),
        },
    }
}

fn plain(line: &str) -> Vec<Span> {
    if line.is_empty() {
        Vec::new()
    } else {
        vec![Span {
            start: 0,
            end: line.len(),
            kind: TokenKind::Plain,
        }]
    }
}

// ----------------------------------------------------------------------------------------------
// Lexer plumbing
// ----------------------------------------------------------------------------------------------

struct Lexer<'a> {
    s: &'a str,
    b: &'a [u8],
    i: usize,
    done: usize,
    spans: Vec<Span>,
}

impl<'a> Lexer<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            s,
            b: s.as_bytes(),
            i: 0,
            done: 0,
            spans: Vec::new(),
        }
    }

    fn len(&self) -> usize {
        self.b.len()
    }

    fn at_end(&self) -> bool {
        self.i >= self.b.len()
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn peek_at(&self, j: usize) -> Option<u8> {
        self.b.get(j).copied()
    }

    fn rest(&self) -> &'a [u8] {
        self.b.get(self.i..).unwrap_or(&[])
    }

    fn starts_with(&self, pat: &str) -> bool {
        self.rest().starts_with(pat.as_bytes())
    }

    /// Emits everything not yet emitted up to `end` (clamped and rounded up to a char boundary)
    /// as `kind`, and moves the cursor there if it is behind.
    fn emit(&mut self, end: usize, kind: TokenKind) {
        let mut end = end.min(self.b.len());
        while end < self.b.len() && !self.s.is_char_boundary(end) {
            end += 1;
        }
        if end <= self.done {
            return;
        }
        match self.spans.last_mut() {
            Some(last) if last.kind == kind && last.end == self.done => last.end = end,
            _ => self.spans.push(Span {
                start: self.done,
                end,
                kind,
            }),
        }
        self.done = end;
        if self.i < end {
            self.i = end;
        }
    }

    /// Emits the token from the current cursor to `end`.
    fn token(&mut self, end: usize, kind: TokenKind) {
        self.i = end.max(self.i);
        self.emit(self.i, kind);
    }

    /// Emits the rest of the line as `kind`.
    fn rest_as(&mut self, kind: TokenKind) {
        let n = self.len();
        self.token(n, kind);
    }

    /// Byte length of the char at `j`.
    fn char_len_at(&self, j: usize) -> usize {
        match self.b.get(j) {
            Some(&c) if c < 0x80 => 1,
            Some(&c) if c >= 0xF0 => 4,
            Some(&c) if c >= 0xE0 => 3,
            Some(&c) if c >= 0xC0 => 2,
            Some(_) => 1,
            None => 0,
        }
    }

    fn char_at(&self, j: usize) -> Option<char> {
        self.s.get(j..).and_then(|r| r.chars().next())
    }

    /// Consumes one char as `kind`.
    fn one(&mut self, kind: TokenKind) {
        let n = self.char_len_at(self.i).max(1);
        self.token(self.i + n, kind);
    }

    /// Consumes a run of spaces/tabs as plain text. Returns whether anything was consumed.
    fn whitespace(&mut self) -> bool {
        let start = self.i;
        let mut j = self.i;
        while matches!(self.peek_at(j), Some(b' ' | b'\t' | b'\r' | b'\x0c')) {
            j += 1;
        }
        if j > start {
            self.token(j, TokenKind::Plain);
            true
        } else {
            false
        }
    }

    /// End of an identifier starting at `j` (which must be an identifier start).
    fn ident_end(&self, j: usize, extra: &[u8]) -> usize {
        let mut k = j;
        while let Some(c) = self.char_at(k) {
            let ok =
                c.is_alphanumeric() || c == '_' || (c.is_ascii() && extra.contains(&(c as u8)));
            if !ok {
                break;
            }
            k += c.len_utf8();
        }
        k
    }

    fn is_ident_start_at(&self, j: usize, extra: &[u8]) -> bool {
        match self.char_at(j) {
            Some(c) => {
                c.is_alphabetic() || c == '_' || (c.is_ascii() && extra.contains(&(c as u8)))
            }
            None => false,
        }
    }

    /// Next byte after `j` that is not a space or tab.
    fn next_non_space(&self, mut j: usize) -> Option<u8> {
        while matches!(self.peek_at(j), Some(b' ' | b'\t')) {
            j += 1;
        }
        self.peek_at(j)
    }

    /// Position of `pat` at or after `from`.
    fn find(&self, from: usize, pat: &str) -> Option<usize> {
        self.s.get(from..)?.find(pat).map(|p| p + from)
    }

    /// Appends spans produced for `self.s[offset..]` by a nested lexer.
    fn splice(&mut self, offset: usize, spans: Vec<Span>) {
        for sp in spans {
            if offset + sp.start > self.done {
                self.emit(offset + sp.start, TokenKind::Plain);
            }
            self.emit(offset + sp.end, sp.kind);
        }
    }

    fn finish(mut self) -> Vec<Span> {
        let n = self.len();
        self.emit(n, TokenKind::Plain);
        self.spans
    }
}

/// End of a number literal starting at `j` (a digit, or `.` followed by a digit).
fn number_end(b: &[u8], j: usize) -> usize {
    let digit = |k: usize| b.get(k).is_some_and(u8::is_ascii_digit);
    let mut k = j;
    if b.get(k) == Some(&b'0')
        && matches!(b.get(k + 1), Some(b'x' | b'X' | b'b' | b'B' | b'o' | b'O'))
    {
        k += 2;
        while b
            .get(k)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            k += 1;
        }
        return k;
    }
    while b.get(k).is_some_and(|c| c.is_ascii_digit() || *c == b'_') {
        k += 1;
    }
    if b.get(k) == Some(&b'.') && digit(k + 1) {
        k += 1;
        while b.get(k).is_some_and(|c| c.is_ascii_digit() || *c == b'_') {
            k += 1;
        }
    }
    if matches!(b.get(k), Some(b'e' | b'E')) {
        if digit(k + 1) {
            k += 1;
        } else if matches!(b.get(k + 1), Some(b'+' | b'-')) && digit(k + 2) {
            k += 2;
        }
        while b.get(k).is_some_and(u8::is_ascii_digit) {
            k += 1;
        }
    }
    while b
        .get(k)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    {
        k += 1;
    }
    k
}

/// Scans a quoted string body starting at `j` (just after the opening delimiter). Returns the
/// end of the closing delimiter, or `None` if the line ends first.
fn string_end(b: &[u8], j: usize, quote: u8, triple: bool, escapes: bool) -> Option<usize> {
    let mut k = j;
    while k < b.len() {
        let c = b[k];
        if escapes && c == b'\\' {
            k += 2;
            continue;
        }
        if quote == b'#' {
            // Rust raw string with one hash: ends at `"#`.
            if c == b'"' && b.get(k + 1) == Some(&b'#') {
                return Some(k + 2);
            }
        } else if c == quote {
            if !triple {
                return Some(k + 1);
            }
            if b.get(k + 1) == Some(&quote) && b.get(k + 2) == Some(&quote) {
                return Some(k + 3);
            }
        }
        k += 1;
    }
    None
}

fn eq_word(word: &str, list: &[&str], case_insensitive: bool) -> bool {
    if case_insensitive {
        list.iter().any(|k| k.eq_ignore_ascii_case(word))
    } else {
        list.contains(&word)
    }
}

// ----------------------------------------------------------------------------------------------
// C-like table-driven lexer
// ----------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct CodeSpec {
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    /// Identifiers coloured as functions even without a following `(` (shell builtins).
    builtins: &'static [&'static str],
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    quotes: &'static [u8],
    /// Quotes whose strings may continue on the next line.
    multiline_quotes: &'static [u8],
    /// `"""` / `'''` strings (Python, Swift, TOML-like).
    triple_quotes: bool,
    /// Prefixes glued to a quote that belong to the string (`r`, `b`, `f`, `@`, `$`, `r#`).
    string_prefixes: &'static [&'static str],
    /// Rust `ident!` macros.
    macro_bang: bool,
    /// Rust `#[attr]` / `#![attr]`.
    hash_attributes: bool,
    /// Rust lifetimes (`'a`).
    lifetimes: bool,
    /// `@decorator` / `@ivar` → Attribute.
    decorators: bool,
    /// Shell `$VAR`, `${VAR}`, `$1` → Macro.
    dollar_vars: bool,
    /// Line comments only at a word start (shell `#`), and `-flag` options → Attribute.
    shell_words: bool,
    /// C preprocessor `#include` → Macro.
    preprocessor: bool,
    case_insensitive: bool,
    capitalized_types: bool,
    /// Extra identifier characters (`$` in JavaScript).
    ident_extra: &'static [u8],
    escapes: bool,
}

const BASE: CodeSpec = CodeSpec {
    keywords: &[],
    types: &[],
    builtins: &[],
    line_comments: &["//"],
    block_comment: Some(("/*", "*/")),
    quotes: b"\"'",
    multiline_quotes: b"",
    triple_quotes: false,
    string_prefixes: &[],
    macro_bang: false,
    hash_attributes: false,
    lifetimes: false,
    decorators: false,
    dollar_vars: false,
    shell_words: false,
    preprocessor: false,
    case_insensitive: false,
    capitalized_types: true,
    ident_extra: b"",
    escapes: true,
};

const RUST: CodeSpec = CodeSpec {
    keywords: &[
        "as",
        "async",
        "await",
        "break",
        "const",
        "continue",
        "crate",
        "dyn",
        "else",
        "enum",
        "extern",
        "false",
        "fn",
        "for",
        "if",
        "impl",
        "in",
        "let",
        "loop",
        "match",
        "mod",
        "move",
        "mut",
        "pub",
        "ref",
        "return",
        "self",
        "Self",
        "static",
        "struct",
        "super",
        "trait",
        "true",
        "type",
        "unsafe",
        "use",
        "where",
        "while",
        "yield",
        "union",
        "macro_rules",
    ],
    types: &[
        "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32",
        "i64", "i128", "isize", "f32", "f64",
    ],
    multiline_quotes: b"\"#",
    string_prefixes: &["br#", "r#", "br", "b", "r", "c"],
    macro_bang: true,
    hash_attributes: true,
    lifetimes: true,
    ..BASE
};

const JS_KEYWORDS: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "of",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "async",
    "await",
    "static",
    "get",
    "set",
    "true",
    "false",
    "null",
    "undefined",
    "as",
];

const JAVASCRIPT: CodeSpec = CodeSpec {
    keywords: JS_KEYWORDS,
    quotes: b"\"'`",
    multiline_quotes: b"`",
    decorators: true,
    ident_extra: b"$",
    ..BASE
};

const TYPESCRIPT: CodeSpec = CodeSpec {
    keywords: &[
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "export",
        "extends",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "import",
        "in",
        "instanceof",
        "let",
        "new",
        "of",
        "return",
        "super",
        "switch",
        "this",
        "throw",
        "try",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
        "async",
        "await",
        "static",
        "get",
        "set",
        "true",
        "false",
        "null",
        "undefined",
        "as",
        "interface",
        "type",
        "enum",
        "implements",
        "namespace",
        "declare",
        "abstract",
        "readonly",
        "private",
        "protected",
        "public",
        "keyof",
        "infer",
        "is",
        "satisfies",
        "module",
    ],
    types: &[
        "string", "number", "boolean", "any", "unknown", "never", "object", "symbol", "bigint",
    ],
    ..JAVASCRIPT
};

const PYTHON: CodeSpec = CodeSpec {
    keywords: &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
        "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return",
        "try", "while", "with", "yield", "match", "case", "self", "cls",
    ],
    types: &[
        "int",
        "float",
        "str",
        "bool",
        "list",
        "dict",
        "set",
        "tuple",
        "bytes",
        "object",
        "type",
        "complex",
        "frozenset",
        "bytearray",
    ],
    builtins: &[],
    line_comments: &["#"],
    block_comment: None,
    triple_quotes: true,
    multiline_quotes: b"",
    string_prefixes: &["rb", "br", "fr", "rf", "r", "b", "f", "u"],
    decorators: true,
    ..BASE
};

const GO: CodeSpec = CodeSpec {
    keywords: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "type",
        "var",
        "true",
        "false",
        "nil",
        "iota",
    ],
    types: &[
        "bool",
        "byte",
        "complex64",
        "complex128",
        "error",
        "float32",
        "float64",
        "int",
        "int8",
        "int16",
        "int32",
        "int64",
        "rune",
        "string",
        "uint",
        "uint8",
        "uint16",
        "uint32",
        "uint64",
        "uintptr",
        "any",
    ],
    quotes: b"\"'`",
    multiline_quotes: b"`",
    ..BASE
};

const JAVA: CodeSpec = CodeSpec {
    keywords: &[
        "abstract",
        "assert",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "default",
        "do",
        "else",
        "enum",
        "extends",
        "final",
        "finally",
        "for",
        "goto",
        "if",
        "implements",
        "import",
        "instanceof",
        "interface",
        "native",
        "new",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "static",
        "strictfp",
        "super",
        "switch",
        "synchronized",
        "this",
        "throw",
        "throws",
        "transient",
        "try",
        "volatile",
        "while",
        "var",
        "record",
        "sealed",
        "permits",
        "yield",
        "true",
        "false",
        "null",
        "fun",
        "val",
        "when",
        "object",
        "companion",
        "data",
        "override",
        "open",
        "internal",
        "is",
        "in",
        "out",
        "by",
        "lateinit",
        "suspend",
    ],
    types: &[
        "void", "boolean", "byte", "char", "double", "float", "int", "long", "short",
    ],
    triple_quotes: true,
    decorators: true,
    ..BASE
};

const C: CodeSpec = CodeSpec {
    keywords: &[
        "auto",
        "break",
        "case",
        "const",
        "continue",
        "default",
        "do",
        "else",
        "enum",
        "extern",
        "for",
        "goto",
        "if",
        "inline",
        "register",
        "restrict",
        "return",
        "sizeof",
        "static",
        "struct",
        "switch",
        "typedef",
        "union",
        "volatile",
        "while",
        "true",
        "false",
        "NULL",
        "nullptr",
        "class",
        "namespace",
        "template",
        "typename",
        "public",
        "private",
        "protected",
        "virtual",
        "override",
        "new",
        "delete",
        "this",
        "using",
        "operator",
        "friend",
        "constexpr",
        "noexcept",
        "static_cast",
        "dynamic_cast",
        "reinterpret_cast",
        "const_cast",
        "try",
        "catch",
        "throw",
        "explicit",
        "mutable",
        "final",
    ],
    types: &[
        "void", "char", "short", "int", "long", "float", "double", "signed", "unsigned", "bool",
        "size_t", "ssize_t", "int8_t", "int16_t", "int32_t", "int64_t", "uint8_t", "uint16_t",
        "uint32_t", "uint64_t", "auto", "wchar_t",
    ],
    preprocessor: true,
    ..BASE
};

const CSHARP: CodeSpec = CodeSpec {
    keywords: &[
        "abstract",
        "as",
        "base",
        "break",
        "case",
        "catch",
        "checked",
        "class",
        "const",
        "continue",
        "default",
        "delegate",
        "do",
        "else",
        "enum",
        "event",
        "explicit",
        "extern",
        "false",
        "finally",
        "fixed",
        "for",
        "foreach",
        "goto",
        "if",
        "implicit",
        "in",
        "interface",
        "internal",
        "is",
        "lock",
        "namespace",
        "new",
        "null",
        "operator",
        "out",
        "override",
        "params",
        "private",
        "protected",
        "public",
        "readonly",
        "ref",
        "return",
        "sealed",
        "sizeof",
        "stackalloc",
        "static",
        "struct",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "unchecked",
        "unsafe",
        "using",
        "virtual",
        "void",
        "volatile",
        "while",
        "async",
        "await",
        "var",
        "get",
        "set",
        "init",
        "record",
        "yield",
        "when",
        "where",
        "nameof",
    ],
    types: &[
        "bool", "byte", "char", "decimal", "double", "float", "int", "long", "object", "sbyte",
        "short", "string", "uint", "ulong", "ushort", "dynamic",
    ],
    string_prefixes: &["$@", "@$", "$", "@"],
    multiline_quotes: b"",
    ..BASE
};

const SWIFT: CodeSpec = CodeSpec {
    keywords: &[
        "associatedtype",
        "class",
        "deinit",
        "enum",
        "extension",
        "fileprivate",
        "func",
        "import",
        "init",
        "inout",
        "internal",
        "let",
        "open",
        "operator",
        "private",
        "protocol",
        "public",
        "rethrows",
        "static",
        "struct",
        "subscript",
        "typealias",
        "var",
        "break",
        "case",
        "continue",
        "default",
        "defer",
        "do",
        "else",
        "fallthrough",
        "for",
        "guard",
        "if",
        "in",
        "repeat",
        "return",
        "switch",
        "where",
        "while",
        "as",
        "catch",
        "is",
        "nil",
        "super",
        "self",
        "Self",
        "throw",
        "throws",
        "true",
        "false",
        "try",
        "async",
        "await",
        "some",
        "any",
        "weak",
        "lazy",
        "override",
        "mutating",
        "final",
    ],
    quotes: b"\"",
    triple_quotes: true,
    decorators: true,
    ..BASE
};

const RUBY: CodeSpec = CodeSpec {
    keywords: &[
        "BEGIN",
        "END",
        "alias",
        "and",
        "begin",
        "break",
        "case",
        "class",
        "def",
        "defined?",
        "do",
        "else",
        "elsif",
        "end",
        "ensure",
        "false",
        "for",
        "if",
        "in",
        "module",
        "next",
        "nil",
        "not",
        "or",
        "redo",
        "rescue",
        "retry",
        "return",
        "self",
        "super",
        "then",
        "true",
        "undef",
        "unless",
        "until",
        "when",
        "while",
        "yield",
        "require",
        "require_relative",
        "attr_accessor",
        "attr_reader",
        "attr_writer",
        "lambda",
        "proc",
        "private",
        "protected",
        "public",
    ],
    builtins: &["puts", "print", "p", "raise"],
    line_comments: &["#"],
    block_comment: None,
    quotes: b"\"'`",
    multiline_quotes: b"",
    decorators: true,
    ..BASE
};

const SQL: CodeSpec = CodeSpec {
    keywords: &[
        "select",
        "from",
        "where",
        "insert",
        "into",
        "values",
        "update",
        "set",
        "delete",
        "create",
        "table",
        "drop",
        "alter",
        "add",
        "column",
        "index",
        "primary",
        "key",
        "foreign",
        "references",
        "not",
        "null",
        "and",
        "or",
        "as",
        "join",
        "left",
        "right",
        "inner",
        "outer",
        "full",
        "cross",
        "on",
        "group",
        "by",
        "order",
        "having",
        "limit",
        "offset",
        "distinct",
        "union",
        "all",
        "exists",
        "in",
        "is",
        "like",
        "ilike",
        "between",
        "case",
        "when",
        "then",
        "else",
        "end",
        "default",
        "unique",
        "check",
        "view",
        "trigger",
        "begin",
        "commit",
        "rollback",
        "transaction",
        "if",
        "returning",
        "with",
        "asc",
        "desc",
        "count",
        "sum",
        "avg",
        "min",
        "max",
        "cascade",
        "constraint",
        "database",
        "schema",
        "grant",
        "revoke",
        "true",
        "false",
        "using",
        "function",
        "returns",
        "language",
        "replace",
        "explain",
        "analyze",
        "upsert",
        "conflict",
        "do",
        "nothing",
    ],
    types: &[
        "int",
        "integer",
        "bigint",
        "smallint",
        "serial",
        "bigserial",
        "text",
        "varchar",
        "char",
        "boolean",
        "bool",
        "date",
        "time",
        "timestamp",
        "timestamptz",
        "interval",
        "float",
        "real",
        "double",
        "precision",
        "numeric",
        "decimal",
        "json",
        "jsonb",
        "uuid",
        "blob",
        "bytea",
    ],
    line_comments: &["--"],
    quotes: b"'\"`",
    case_insensitive: true,
    capitalized_types: false,
    escapes: false,
    ..BASE
};

const SHELL: CodeSpec = CodeSpec {
    keywords: &[
        "if", "then", "else", "elif", "fi", "case", "esac", "for", "while", "until", "do", "done",
        "in", "function", "return", "select", "time", "local", "export", "readonly", "declare",
        "unset", "shift", "break", "continue", "exit", "trap", "source", "alias", "param",
        "foreach", "true", "false",
    ],
    builtins: &[
        "echo", "printf", "cd", "pwd", "ls", "cat", "grep", "sed", "awk", "find", "rm", "cp", "mv",
        "mkdir", "touch", "chmod", "chown", "curl", "wget", "git", "npm", "npx", "yarn", "pnpm",
        "cargo", "rustup", "python", "python3", "pip", "node", "make", "docker", "kubectl", "test",
        "read", "eval", "exec", "set", "sudo", "tar", "head", "tail", "sort", "uniq", "wc",
        "xargs", "tee", "kill", "ps", "env", "which", "go", "deno", "bun", "uv", "uvx", "brew",
        "apt", "ssh", "scp", "jq",
    ],
    line_comments: &["#"],
    block_comment: None,
    quotes: b"\"'`",
    multiline_quotes: b"\"'",
    dollar_vars: true,
    shell_words: true,
    capitalized_types: false,
    ..BASE
};

const SHADER: CodeSpec = CodeSpec {
    keywords: &[
        "attribute",
        "const",
        "uniform",
        "varying",
        "layout",
        "centroid",
        "flat",
        "smooth",
        "break",
        "continue",
        "do",
        "for",
        "while",
        "switch",
        "case",
        "default",
        "if",
        "else",
        "in",
        "out",
        "inout",
        "true",
        "false",
        "discard",
        "return",
        "struct",
        "precision",
        "highp",
        "mediump",
        "lowp",
        "fn",
        "let",
        "var",
        "loop",
        "override",
        "cbuffer",
        "register",
        "static",
        "kernel",
        "vertex",
        "fragment",
        "using",
        "namespace",
    ],
    types: &[
        "void",
        "bool",
        "int",
        "uint",
        "float",
        "double",
        "vec2",
        "vec3",
        "vec4",
        "ivec2",
        "ivec3",
        "ivec4",
        "uvec2",
        "uvec3",
        "uvec4",
        "bvec2",
        "bvec3",
        "bvec4",
        "mat2",
        "mat3",
        "mat4",
        "mat2x2",
        "mat3x3",
        "mat4x4",
        "sampler2D",
        "samplerCube",
        "f32",
        "i32",
        "u32",
        "f16",
        "vec2f",
        "vec3f",
        "vec4f",
        "mat4x4f",
        "array",
        "ptr",
        "sampler",
        "texture_2d",
        "float2",
        "float3",
        "float4",
        "float4x4",
        "half",
        "half2",
        "half3",
        "half4",
    ],
    preprocessor: true,
    decorators: true,
    ..BASE
};

fn code_spec(lang: &str) -> Option<&'static CodeSpec> {
    Some(match lang {
        "rust" => &RUST,
        "typescript" => &TYPESCRIPT,
        "javascript" => &JAVASCRIPT,
        "python" => &PYTHON,
        "go" => &GO,
        "java" => &JAVA,
        "c" => &C,
        "csharp" => &CSHARP,
        "swift" => &SWIFT,
        "ruby" => &RUBY,
        "sql" => &SQL,
        "shell" => &SHELL,
        "shader" => &SHADER,
        _ => return None,
    })
}

fn code(line: &str, spec: &CodeSpec, st: &mut LineState) -> Vec<Span> {
    let mut lx = Lexer::new(line);
    let b = lx.b;

    // Continuations from the previous line.
    if st.in_block_comment {
        match spec.block_comment {
            Some((_, close)) => match lx.find(0, close) {
                Some(p) => {
                    lx.token(p + close.len(), TokenKind::Comment);
                    st.in_block_comment = false;
                }
                None => {
                    lx.rest_as(TokenKind::Comment);
                    return lx.finish();
                }
            },
            None => st.in_block_comment = false,
        }
    }
    if let Some((q, triple)) = st.in_string {
        match string_end(b, 0, q, triple, spec.escapes && q != b'#') {
            Some(end) => {
                lx.token(end, TokenKind::String);
                st.in_string = None;
            }
            None => {
                lx.rest_as(TokenKind::String);
                return lx.finish();
            }
        }
    }

    let first_non_space = b
        .iter()
        .position(|c| !matches!(c, b' ' | b'\t'))
        .unwrap_or(b.len());
    let mut after_def = false;
    while !lx.at_end() {
        if lx.whitespace() {
            continue;
        }
        let i = lx.i;
        let c = b[i];
        let word_start = i == 0 || matches!(b[i - 1], b' ' | b'\t' | b';' | b'|' | b'&' | b'(');

        // C preprocessor directives.
        if spec.preprocessor && c == b'#' && i == first_non_space {
            let mut j = i + 1;
            while matches!(b.get(j), Some(b' ' | b'\t')) {
                j += 1;
            }
            let end = lx.ident_end(j, b"");
            let directive = &line[j..end];
            lx.token(end, TokenKind::Macro);
            if directive == "include" || directive == "import" {
                lx.whitespace();
                if lx.peek() == Some(b'<') {
                    let close = lx.find(lx.i, ">").map_or(lx.len(), |p| p + 1);
                    lx.token(close, TokenKind::String);
                }
            }
            continue;
        }

        // Rust attributes.
        if spec.hash_attributes
            && c == b'#'
            && (b.get(i + 1) == Some(&b'[')
                || (b.get(i + 1) == Some(&b'!') && b.get(i + 2) == Some(&b'[')))
        {
            let mut depth = 0i32;
            let mut j = i;
            let mut end = lx.len();
            while j < b.len() {
                match b[j] {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            end = j + 1;
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            lx.token(end, TokenKind::Attribute);
            continue;
        }

        // Line comments.
        if let Some(lc) = spec.line_comments.iter().find(|lc| lx.starts_with(lc))
            && (!spec.shell_words || word_start)
            // `#!` shebangs are comments too; `$#` is handled by the variable branch below.
            && !(lc.starts_with('#') && i > 0 && b[i - 1] == b'$')
        {
            lx.rest_as(TokenKind::Comment);
            break;
        }

        // Block comments.
        if let Some((open, close)) = spec.block_comment
            && lx.starts_with(open)
        {
            match lx.find(i + open.len(), close) {
                Some(p) => lx.token(p + close.len(), TokenKind::Comment),
                None => {
                    lx.rest_as(TokenKind::Comment);
                    st.in_block_comment = true;
                    break;
                }
            }
            continue;
        }

        // Prefixed strings (r"..", b'..', f"..", @"..", $"..", r#".."#).
        if let Some(prefix) = spec.string_prefixes.iter().find(|p| {
            let n = p.len();
            b.len() > i + n
                && b[i..i + n].eq_ignore_ascii_case(p.as_bytes())
                && if p.ends_with('#') {
                    b[i + n] == b'"'
                } else {
                    spec.quotes.contains(&b[i + n])
                }
        }) {
            let n = prefix.len();
            let q = if prefix.ends_with('#') {
                b'#'
            } else {
                b[i + n]
            };
            lex_string(&mut lx, spec, st, i + n, q);
            if st.in_string.is_some() {
                break;
            }
            continue;
        }

        // Lifetimes ('a) vs char literals.
        if spec.lifetimes && c == b'\'' && lx.is_ident_start_at(i + 1, b"") {
            let end = lx.ident_end(i + 1, b"");
            if b.get(end) != Some(&b'\'') {
                lx.token(end, TokenKind::Attribute);
                continue;
            }
        }

        // Strings.
        if spec.quotes.contains(&c) {
            lex_string(&mut lx, spec, st, i, c);
            if st.in_string.is_some() {
                break;
            }
            continue;
        }

        // Decorators / instance variables.
        if spec.decorators && c == b'@' && lx.is_ident_start_at(i + 1, b"") {
            let mut end = lx.ident_end(i + 1, b"");
            while b.get(end) == Some(&b'.') && lx.is_ident_start_at(end + 1, b"") {
                end = lx.ident_end(end + 1, b"");
            }
            lx.token(end, TokenKind::Attribute);
            continue;
        }

        // Shell variables.
        if spec.dollar_vars && c == b'$' {
            match b.get(i + 1) {
                Some(b'{') => {
                    let end = lx.find(i + 2, "}").map_or(lx.len(), |p| p + 1);
                    lx.token(end, TokenKind::Macro);
                }
                Some(d) if d.is_ascii_digit() || b"@#?*!$-".contains(d) => {
                    lx.token(i + 2, TokenKind::Macro);
                }
                _ if lx.is_ident_start_at(i + 1, b"") => {
                    let end = lx.ident_end(i + 1, b"");
                    lx.token(end, TokenKind::Macro);
                }
                _ => lx.one(TokenKind::Punct),
            }
            continue;
        }

        // Shell options (-f, --force).
        if spec.shell_words
            && c == b'-'
            && word_start
            && b.get(i + 1)
                .is_some_and(|n| n.is_ascii_alphabetic() || *n == b'-')
        {
            let mut j = i + 1;
            while b
                .get(j)
                .is_some_and(|n| n.is_ascii_alphanumeric() || matches!(n, b'-' | b'_'))
            {
                j += 1;
            }
            lx.token(j, TokenKind::Attribute);
            continue;
        }

        // Numbers.
        if c.is_ascii_digit()
            || (c == b'.'
                && b.get(i + 1).is_some_and(u8::is_ascii_digit)
                && !(i > 0 && (b[i - 1] == b'.' || lx.is_ident_start_at(i - 1, b""))))
        {
            let end = number_end(b, i);
            lx.token(end, TokenKind::Number);
            continue;
        }

        // Identifiers.
        if lx.is_ident_start_at(i, spec.ident_extra) {
            let end = lx.ident_end(i, spec.ident_extra);
            let word = &line[i..end];
            let follows_def = after_def;
            after_def = DEF_WORDS.contains(&word);
            let kind = if eq_word(word, spec.keywords, spec.case_insensitive) {
                TokenKind::Keyword
            } else if follows_def {
                TokenKind::Function
            } else if eq_word(word, spec.types, spec.case_insensitive) {
                TokenKind::Type
            } else if spec.macro_bang && b.get(end) == Some(&b'!') && b.get(end + 1) != Some(&b'=')
            {
                lx.token(end + 1, TokenKind::Macro);
                continue;
            } else if lx.next_non_space(end) == Some(b'(') || eq_word(word, spec.builtins, false) {
                TokenKind::Function
            } else if spec.capitalized_types && word.chars().next().is_some_and(char::is_uppercase)
            {
                TokenKind::Type
            } else {
                TokenKind::Plain
            };
            lx.token(end, kind);
            continue;
        }

        after_def = false;
        if c.is_ascii_punctuation() {
            lx.one(TokenKind::Punct);
        } else {
            lx.one(TokenKind::Plain);
        }
    }
    lx.finish()
}

/// Keywords after which the next identifier is a function name.
const DEF_WORDS: [&str; 5] = ["fn", "def", "func", "function", "fun"];

/// Lexes a string whose opening delimiter (`q`, or the raw-string `"` when `q == b'#'`) is at
/// `open`; everything from the cursor (prefix included) is part of the token.
fn lex_string(lx: &mut Lexer<'_>, spec: &CodeSpec, st: &mut LineState, open: usize, q: u8) {
    let b = lx.b;
    let triple = spec.triple_quotes
        && q != b'#'
        && b.get(open + 1) == Some(&q)
        && b.get(open + 2) == Some(&q);
    let body = if triple { open + 3 } else { open + 1 };
    let escapes = spec.escapes && q != b'#';
    match string_end(b, body, q, triple, escapes) {
        Some(end) => lx.token(end, TokenKind::String),
        None => {
            lx.rest_as(TokenKind::String);
            if triple || spec.multiline_quotes.contains(&q) {
                st.in_string = Some((q, triple));
            }
        }
    }
}

// ----------------------------------------------------------------------------------------------
// HTML
// ----------------------------------------------------------------------------------------------

const HTML_IN_TAG: u8 = 1;
const HTML_TAG_SCRIPT: u8 = 2;
const HTML_TAG_STYLE: u8 = 4;
const HTML_IN_SCRIPT: u8 = 8;
const HTML_IN_STYLE: u8 = 16;

fn find_ci(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (from..=hay.len() - needle.len())
        .find(|&k| hay[k..k + needle.len()].eq_ignore_ascii_case(needle))
}

fn html(line: &str, st: &mut LineState) -> Vec<Span> {
    let mut lx = Lexer::new(line);
    let b = lx.b;
    while !lx.at_end() {
        let i = lx.i;
        // Embedded script / style.
        if st.mode & (HTML_IN_SCRIPT | HTML_IN_STYLE) != 0 {
            let script = st.mode & HTML_IN_SCRIPT != 0;
            let close: &[u8] = if script { b"</script" } else { b"</style" };
            let end = find_ci(b, i, close).unwrap_or(b.len());
            if end > i {
                let mut inner = LineState {
                    in_block_comment: st.in_block_comment,
                    in_string: st.in_string,
                    mode: 0,
                    depth: st.depth,
                };
                let sub = &line[i..end];
                let spans = if script {
                    code(sub, &JAVASCRIPT, &mut inner)
                } else {
                    css(sub, &mut inner)
                };
                lx.splice(i, spans);
                lx.i = end;
                st.in_block_comment = inner.in_block_comment;
                st.in_string = inner.in_string;
                st.depth = inner.depth;
            }
            if end < b.len() {
                st.mode &= !(HTML_IN_SCRIPT | HTML_IN_STYLE);
                st.in_block_comment = false;
                st.in_string = None;
                st.depth = 0;
            }
            continue;
        }
        // Comment continuation.
        if st.in_block_comment {
            match lx.find(i, "-->") {
                Some(p) => {
                    lx.token(p + 3, TokenKind::Comment);
                    st.in_block_comment = false;
                }
                None => lx.rest_as(TokenKind::Comment),
            }
            continue;
        }
        // Attribute value continuation.
        if let Some((q, _)) = st.in_string {
            match b[i..].iter().position(|c| *c == q) {
                Some(p) => {
                    lx.token(i + p + 1, TokenKind::String);
                    st.in_string = None;
                }
                None => lx.rest_as(TokenKind::String),
            }
            continue;
        }
        if st.mode & HTML_IN_TAG != 0 {
            if lx.whitespace() {
                continue;
            }
            match b[i] {
                b'>' => {
                    lx.one(TokenKind::Tag);
                    let enter = if st.mode & HTML_TAG_SCRIPT != 0 {
                        HTML_IN_SCRIPT
                    } else if st.mode & HTML_TAG_STYLE != 0 {
                        HTML_IN_STYLE
                    } else {
                        0
                    };
                    st.mode = enter;
                }
                b'/' if b.get(i + 1) == Some(&b'>') => {
                    lx.token(i + 2, TokenKind::Tag);
                    st.mode = 0;
                }
                b'?' if b.get(i + 1) == Some(&b'>') => {
                    lx.token(i + 2, TokenKind::Tag);
                    st.mode = 0;
                }
                b'=' => lx.one(TokenKind::Punct),
                q @ (b'"' | b'\'') => match b[i + 1..].iter().position(|c| *c == q) {
                    Some(p) => lx.token(i + p + 2, TokenKind::String),
                    None => {
                        lx.rest_as(TokenKind::String);
                        st.in_string = Some((q, false));
                    }
                },
                _ => {
                    let after_eq = lx.spans.last().is_some_and(|s| s.kind == TokenKind::Punct);
                    let mut j = i;
                    while j < b.len()
                        && !matches!(b[j], b' ' | b'\t' | b'=' | b'>' | b'"' | b'\'')
                        && !(b[j] == b'/' && b.get(j + 1) == Some(&b'>'))
                    {
                        j += lx.char_len_at(j).max(1);
                    }
                    if j == i {
                        lx.one(TokenKind::Punct);
                    } else {
                        lx.token(
                            j,
                            if after_eq {
                                TokenKind::String
                            } else {
                                TokenKind::Attribute
                            },
                        );
                    }
                }
            }
            continue;
        }
        // Text content.
        if lx.starts_with("<!--") {
            match lx.find(i + 4, "-->") {
                Some(p) => lx.token(p + 3, TokenKind::Comment),
                None => {
                    lx.rest_as(TokenKind::Comment);
                    st.in_block_comment = true;
                }
            }
            continue;
        }
        if b[i] == b'<' {
            let (name_start, closing) = match b.get(i + 1) {
                Some(b'/') => (i + 2, true),
                Some(b'!' | b'?') => (i + 2, false),
                _ => (i + 1, false),
            };
            if lx.is_ident_start_at(name_start, b"") || name_start == i + 2 {
                let end = lx.ident_end(name_start, b"-:.");
                let name = &b[name_start..end];
                lx.token(end, TokenKind::Tag);
                st.mode = HTML_IN_TAG;
                if !closing {
                    if name.eq_ignore_ascii_case(b"script") {
                        st.mode |= HTML_TAG_SCRIPT;
                    } else if name.eq_ignore_ascii_case(b"style") {
                        st.mode |= HTML_TAG_STYLE;
                    }
                }
                continue;
            }
            lx.one(TokenKind::Punct);
            continue;
        }
        if b[i] == b'&' {
            let window = &b[i + 1..(i + 12).min(b.len())];
            if let Some(p) = window.iter().position(|c| *c == b';')
                && p > 0
                && window[..p]
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || *c == b'#')
            {
                lx.token(i + p + 2, TokenKind::Macro);
                continue;
            }
            lx.one(TokenKind::Plain);
            continue;
        }
        let mut j = i;
        while j < b.len() && !matches!(b[j], b'<' | b'&') {
            j += 1;
        }
        lx.token(j, TokenKind::Plain);
    }
    lx.finish()
}

// ----------------------------------------------------------------------------------------------
// CSS
// ----------------------------------------------------------------------------------------------

fn css(line: &str, st: &mut LineState) -> Vec<Span> {
    let mut lx = Lexer::new(line);
    let b = lx.b;
    let mut decl_start = st.depth > 0;
    let mut after_property = false;
    if st.in_block_comment {
        match lx.find(0, "*/") {
            Some(p) => {
                lx.token(p + 2, TokenKind::Comment);
                st.in_block_comment = false;
            }
            None => {
                lx.rest_as(TokenKind::Comment);
                return lx.finish();
            }
        }
    }
    while !lx.at_end() {
        if lx.whitespace() {
            continue;
        }
        let i = lx.i;
        let c = b[i];
        if lx.starts_with("/*") {
            match lx.find(i + 2, "*/") {
                Some(p) => lx.token(p + 2, TokenKind::Comment),
                None => {
                    lx.rest_as(TokenKind::Comment);
                    st.in_block_comment = true;
                }
            }
            continue;
        }
        if lx.starts_with("//") && (i == 0 || matches!(b[i - 1], b' ' | b'\t' | b';' | b'{' | b'}'))
        {
            lx.rest_as(TokenKind::Comment);
            continue;
        }
        match c {
            b'{' => {
                lx.one(TokenKind::Punct);
                st.depth = st.depth.saturating_add(1);
                decl_start = true;
                after_property = false;
            }
            b'}' => {
                lx.one(TokenKind::Punct);
                st.depth = st.depth.saturating_sub(1);
                decl_start = st.depth > 0;
                after_property = false;
            }
            b';' => {
                lx.one(TokenKind::Punct);
                decl_start = st.depth > 0;
                after_property = false;
            }
            b'"' | b'\'' => {
                let end = string_end(b, i + 1, c, false, true).unwrap_or(b.len());
                lx.token(end, TokenKind::String);
                decl_start = false;
            }
            b'@' if lx.is_ident_start_at(i + 1, b"-") => {
                let end = lx.ident_end(i + 1, b"-");
                lx.token(end, TokenKind::Keyword);
                decl_start = false;
            }
            b'!' if lx.is_ident_start_at(i + 1, b"") => {
                let end = lx.ident_end(i + 1, b"");
                lx.token(end, TokenKind::Keyword);
            }
            b'#' if after_property && b.get(i + 1).is_some_and(u8::is_ascii_hexdigit) => {
                let mut j = i + 1;
                while b.get(j).is_some_and(u8::is_ascii_alphanumeric) {
                    j += 1;
                }
                lx.token(j, TokenKind::Number);
            }
            b'#' | b'.' if !after_property && lx.is_ident_start_at(i + 1, b"-") => {
                let end = lx.ident_end(i + 1, b"-");
                lx.token(end, TokenKind::Type);
                decl_start = false;
            }
            b':' => {
                if after_property {
                    lx.one(TokenKind::Punct);
                } else {
                    let mut j = i + 1;
                    if b.get(j) == Some(&b':') {
                        j += 1;
                    }
                    if lx.is_ident_start_at(j, b"-") {
                        let end = lx.ident_end(j, b"-");
                        lx.token(end, TokenKind::Keyword);
                    } else {
                        lx.one(TokenKind::Punct);
                    }
                }
            }
            _ if c.is_ascii_digit()
                || ((c == b'.' || c == b'-' || c == b'+')
                    && b.get(i + 1).is_some_and(u8::is_ascii_digit)) =>
            {
                let start = if c.is_ascii_digit() { i } else { i + 1 };
                let mut end = number_end(b, start);
                if b.get(end) == Some(&b'%') {
                    end += 1;
                }
                lx.token(end, TokenKind::Number);
                decl_start = false;
            }
            _ if lx.is_ident_start_at(i, b"-") => {
                let end = lx.ident_end(i, b"-");
                let next = lx.next_non_space(end);
                let kind = if st.depth > 0 && decl_start && next == Some(b':') {
                    after_property = true;
                    TokenKind::Attribute
                } else if next == Some(b'(') {
                    TokenKind::Function
                } else if st.depth == 0 || !after_property {
                    TokenKind::Tag
                } else {
                    TokenKind::Plain
                };
                lx.token(end, kind);
                decl_start = false;
            }
            _ if c.is_ascii_punctuation() => lx.one(TokenKind::Punct),
            _ => lx.one(TokenKind::Plain),
        }
    }
    lx.finish()
}

// ----------------------------------------------------------------------------------------------
// JSON
// ----------------------------------------------------------------------------------------------

fn json(line: &str, st: &mut LineState) -> Vec<Span> {
    let mut lx = Lexer::new(line);
    let b = lx.b;
    if st.in_block_comment {
        match lx.find(0, "*/") {
            Some(p) => {
                lx.token(p + 2, TokenKind::Comment);
                st.in_block_comment = false;
            }
            None => {
                lx.rest_as(TokenKind::Comment);
                return lx.finish();
            }
        }
    }
    while !lx.at_end() {
        if lx.whitespace() {
            continue;
        }
        let i = lx.i;
        let c = b[i];
        if lx.starts_with("//") {
            lx.rest_as(TokenKind::Comment);
            continue;
        }
        if lx.starts_with("/*") {
            match lx.find(i + 2, "*/") {
                Some(p) => lx.token(p + 2, TokenKind::Comment),
                None => {
                    lx.rest_as(TokenKind::Comment);
                    st.in_block_comment = true;
                }
            }
            continue;
        }
        if c == b'"' || c == b'\'' {
            let end = string_end(b, i + 1, c, false, true).unwrap_or(b.len());
            let kind = if lx.next_non_space(end) == Some(b':') {
                TokenKind::Attribute
            } else {
                TokenKind::String
            };
            lx.token(end, kind);
            continue;
        }
        if c.is_ascii_digit() || (c == b'-' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = if c == b'-' { i + 1 } else { i };
            let end = number_end(b, start);
            lx.token(end, TokenKind::Number);
            continue;
        }
        if lx.is_ident_start_at(i, b"$") {
            let end = lx.ident_end(i, b"$");
            let word = &line[i..end];
            let kind = if matches!(word, "true" | "false" | "null") {
                TokenKind::Keyword
            } else if lx.next_non_space(end) == Some(b':') {
                TokenKind::Attribute
            } else {
                TokenKind::Plain
            };
            lx.token(end, kind);
            continue;
        }
        if c.is_ascii_punctuation() {
            lx.one(TokenKind::Punct);
        } else {
            lx.one(TokenKind::Plain);
        }
    }
    lx.finish()
}

// ----------------------------------------------------------------------------------------------
// Markdown
// ----------------------------------------------------------------------------------------------

/// Languages a Markdown fence can delegate to (index stored in `LineState::mode`).
const FENCE_LANGS: [&str; 18] = [
    "text",
    "rust",
    "typescript",
    "javascript",
    "python",
    "css",
    "json",
    "toml",
    "yaml",
    "shell",
    "go",
    "java",
    "c",
    "csharp",
    "swift",
    "ruby",
    "sql",
    "shader",
];
const MD_FENCE: u8 = 0x80;
const MD_TILDE: u8 = 0x40;

fn markdown(line: &str, st: &mut LineState) -> Vec<Span> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    if st.mode & MD_FENCE != 0 {
        let fence = if st.mode & MD_TILDE != 0 {
            "~~~"
        } else {
            "```"
        };
        if trimmed.starts_with(fence)
            && trimmed
                .trim_start_matches(fence.as_bytes()[0] as char)
                .trim()
                .is_empty()
        {
            *st = LineState::default();
            return single(line, TokenKind::Comment);
        }
        let idx = usize::from(st.mode & 0x3F);
        let lang = FENCE_LANGS.get(idx).copied().unwrap_or("text");
        if lang == "text" {
            return single(line, TokenKind::String);
        }
        let mut inner = LineState { mode: 0, ..*st };
        let spans = lex_language(lang, line, &mut inner);
        let mode = st.mode;
        *st = LineState { mode, ..inner };
        return spans;
    }
    for (fence, tilde) in [("```", false), ("~~~", true)] {
        if let Some(info) = trimmed.strip_prefix(fence) {
            let info = info.trim_start_matches(fence.as_bytes()[0] as char).trim();
            let word = info
                .split(|c: char| c.is_whitespace() || c == '{' || c == ',')
                .next()
                .unwrap_or("");
            let lang = canonical_language(word).unwrap_or("text");
            let idx = FENCE_LANGS.iter().position(|l| *l == lang).unwrap_or(0);
            let idx = u8::try_from(idx).unwrap_or(0) & 0x3F;
            *st = LineState {
                mode: MD_FENCE | if tilde { MD_TILDE } else { 0 } | idx,
                ..LineState::default()
            };
            return single(line, TokenKind::Comment);
        }
    }
    let hashes = trimmed.bytes().take_while(|c| *c == b'#').count();
    if (1..=6).contains(&hashes)
        && trimmed
            .as_bytes()
            .get(hashes)
            .is_none_or(|c| *c == b' ' || *c == b'\t')
    {
        return single(line, TokenKind::Keyword);
    }
    let rule = trimmed.trim_end();
    if rule.len() >= 3
        && (rule.bytes().all(|c| c == b'-' || c == b' ')
            || rule.bytes().all(|c| c == b'*' || c == b' ')
            || rule.bytes().all(|c| c == b'_' || c == b' '))
        && rule.bytes().filter(|c| *c != b' ').count() >= 3
    {
        return single(line, TokenKind::Punct);
    }

    let mut lx = Lexer::new(line);
    let b = lx.b;
    lx.token(indent, TokenKind::Plain);
    // Block quote markers.
    while lx.peek() == Some(b'>') {
        lx.one(TokenKind::Comment);
        lx.whitespace();
    }
    // List markers.
    let i = lx.i;
    if matches!(b.get(i), Some(b'-' | b'*' | b'+')) && matches!(b.get(i + 1), Some(b' ' | b'\t')) {
        lx.one(TokenKind::Punct);
    } else {
        let digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0
            && matches!(b.get(i + digits), Some(b'.' | b')'))
            && matches!(b.get(i + digits + 1), Some(b' ' | b'\t'))
        {
            lx.token(i + digits + 1, TokenKind::Punct);
        }
    }
    markdown_inline(&mut lx);
    lx.finish()
}

fn single(line: &str, kind: TokenKind) -> Vec<Span> {
    if line.is_empty() {
        Vec::new()
    } else {
        vec![Span {
            start: 0,
            end: line.len(),
            kind,
        }]
    }
}

fn markdown_inline(lx: &mut Lexer<'_>) {
    let b = lx.b;
    // Delimiters known to be absent from some position on (keeps the scan linear).
    // Backtick runs at least this long have no closing run later in the line.
    let mut backtick_absent_from = usize::MAX;
    let mut no_star2 = false;
    let mut no_under2 = false;
    let mut no_star = false;
    let mut no_under = false;
    let mut no_bracket = false;
    while !lx.at_end() {
        let i = lx.i;
        match b[i] {
            b'\\' => {
                let n = 1 + lx.char_len_at(i + 1);
                lx.token(i + n, TokenKind::Plain);
            }
            b'`' => {
                let run = b[i..].iter().take_while(|c| **c == b'`').count();
                let fence = &lx.s[i..i + run];
                let found = if run >= backtick_absent_from {
                    None
                } else {
                    lx.find(i + run, fence)
                };
                match found {
                    Some(p) => lx.token(p + run, TokenKind::String),
                    None => {
                        backtick_absent_from = backtick_absent_from.min(run);
                        lx.token(i + run, TokenKind::Punct);
                    }
                }
            }
            c @ (b'*' | b'_') => {
                let double = b.get(i + 1) == Some(&c);
                let (absent, pat): (&mut bool, &str) = match (c, double) {
                    (b'*', true) => (&mut no_star2, "**"),
                    (b'*', false) => (&mut no_star, "*"),
                    (_, true) => (&mut no_under2, "__"),
                    _ => (&mut no_under, "_"),
                };
                let word_inner = c == b'_'
                    && i > 0
                    && lx.is_ident_start_at(i - 1, b"")
                    && b.get(i + pat.len())
                        .is_some_and(|n| n.is_ascii_alphanumeric());
                let open_ok = b
                    .get(i + pat.len())
                    .is_some_and(|n| !matches!(n, b' ' | b'\t'));
                let found = if *absent || word_inner || !open_ok {
                    None
                } else {
                    let f = lx.find(i + pat.len() + 1, pat);
                    if f.is_none() {
                        *absent = true;
                    }
                    f
                };
                match found {
                    Some(p) => lx.token(p + pat.len(), TokenKind::Type),
                    None if word_inner => lx.token(i + pat.len(), TokenKind::Plain),
                    None => lx.token(i + pat.len(), TokenKind::Punct),
                }
            }
            b'[' if !no_bracket => match lx.find(i + 1, "]") {
                Some(close) => {
                    lx.token(close + 1, TokenKind::Attribute);
                    if b.get(close + 1) == Some(&b'(') {
                        let end = lx.find(close + 2, ")").map_or(b.len(), |p| p + 1);
                        lx.token(end, TokenKind::String);
                    }
                }
                None => {
                    no_bracket = true;
                    lx.one(TokenKind::Punct);
                }
            },
            b'!' if b.get(i + 1) == Some(&b'[') => lx.one(TokenKind::Punct),
            _ => {
                let mut j = i;
                while j < b.len() && !matches!(b[j], b'\\' | b'`' | b'*' | b'_' | b'[' | b'!') {
                    j += 1;
                }
                if j == i {
                    j = i + lx.char_len_at(i).max(1);
                }
                lx.token(j, TokenKind::Plain);
            }
        }
    }
}

// ----------------------------------------------------------------------------------------------
// TOML
// ----------------------------------------------------------------------------------------------

fn toml(line: &str, st: &mut LineState) -> Vec<Span> {
    let mut lx = Lexer::new(line);
    let b = lx.b;
    if let Some((q, _)) = st.in_string {
        match string_end(b, 0, q, true, q == b'"') {
            Some(end) => {
                lx.token(end, TokenKind::String);
                st.in_string = None;
            }
            None => {
                lx.rest_as(TokenKind::String);
                return lx.finish();
            }
        }
    } else {
        lx.whitespace();
        if lx.peek() == Some(b'[') {
            let mut j = lx.i;
            while j < b.len() && b[j] != b'#' {
                if b[j] == b']' {
                    while b.get(j + 1) == Some(&b']') {
                        j += 1;
                    }
                    j += 1;
                    break;
                }
                j += 1;
            }
            lx.token(j, TokenKind::Tag);
        } else {
            toml_key(&mut lx);
        }
    }
    toml_values(&mut lx, st);
    lx.finish()
}

/// Lexes `key =` (bare, dotted or quoted keys) if the line has one at the cursor.
fn toml_key(lx: &mut Lexer<'_>) {
    let b = lx.b;
    let start = lx.i;
    let mut j = start;
    let mut last_key_end = start;
    while j < b.len() {
        match b[j] {
            b'=' => break,
            b'#' => return,
            q @ (b'"' | b'\'') => {
                j = string_end(b, j + 1, q, false, q == b'"').unwrap_or(b.len());
                last_key_end = j;
            }
            b' ' | b'\t' => j += 1,
            _ => {
                j += lx.char_len_at(j).max(1);
                last_key_end = j;
            }
        }
    }
    if j >= b.len() || last_key_end == start {
        return;
    }
    lx.token(last_key_end, TokenKind::Attribute);
    lx.whitespace();
    lx.one(TokenKind::Punct);
}

fn toml_values(lx: &mut Lexer<'_>, st: &mut LineState) {
    let b = lx.b;
    while !lx.at_end() {
        if lx.whitespace() {
            continue;
        }
        let i = lx.i;
        let c = b[i];
        match c {
            b'#' => lx.rest_as(TokenKind::Comment),
            b'"' | b'\'' => {
                let triple = b.get(i + 1) == Some(&c) && b.get(i + 2) == Some(&c);
                let body = if triple { i + 3 } else { i + 1 };
                match string_end(b, body, c, triple, c == b'"') {
                    Some(end) => lx.token(end, TokenKind::String),
                    None => {
                        lx.rest_as(TokenKind::String);
                        if triple {
                            st.in_string = Some((c, true));
                        }
                    }
                }
            }
            _ if c.is_ascii_digit()
                || ((c == b'+' || c == b'-') && b.get(i + 1).is_some_and(u8::is_ascii_digit)) =>
            {
                let mut j = i + 1;
                while b.get(j).is_some_and(|n| {
                    n.is_ascii_alphanumeric() || matches!(n, b'.' | b'_' | b':' | b'-' | b'+')
                }) {
                    j += 1;
                }
                lx.token(j, TokenKind::Number);
            }
            _ if lx.is_ident_start_at(i, b"-") => {
                let end = lx.ident_end(i, b"-.");
                let word = &lx.s[i..end];
                let kind = if matches!(word, "true" | "false" | "inf" | "nan") {
                    TokenKind::Keyword
                } else if lx.next_non_space(end) == Some(b'=') {
                    TokenKind::Attribute
                } else {
                    TokenKind::Plain
                };
                lx.token(end, kind);
            }
            _ if c.is_ascii_punctuation() => lx.one(TokenKind::Punct),
            _ => lx.one(TokenKind::Plain),
        }
    }
}

// ----------------------------------------------------------------------------------------------
// YAML
// ----------------------------------------------------------------------------------------------

fn yaml(line: &str, st: &mut LineState) -> Vec<Span> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    // Block scalar continuation (`key: |` / `key: >`): mode = 1 + indentation of the key.
    if st.mode > 0 {
        let key_indent = usize::from(st.mode - 1);
        if trimmed.is_empty() || indent > key_indent {
            return single(line, TokenKind::String);
        }
        st.mode = 0;
    }
    if trimmed.starts_with('#') {
        return single(line, TokenKind::Comment);
    }
    let t = trimmed.trim_end();
    if t == "---" || t == "..." {
        return single(line, TokenKind::Keyword);
    }
    let mut lx = Lexer::new(line);
    let b = lx.b;
    lx.token(indent, TokenKind::Plain);
    let mut item_indent = indent;
    while lx.peek() == Some(b'-') && matches!(lx.peek_at(lx.i + 1), Some(b' ' | b'\t') | None) {
        lx.one(TokenKind::Punct);
        lx.whitespace();
        item_indent = lx.i;
    }
    // Key detection: `key:` followed by space or end of line, outside quotes, before a comment.
    let start = lx.i;
    let mut j = start;
    let mut key_end = None;
    if !matches!(
        b.get(j),
        Some(b'[' | b'{' | b'#' | b'&' | b'*' | b'!' | b'|' | b'>')
    ) {
        while j < b.len() {
            match b[j] {
                q @ (b'"' | b'\'') if j == start => {
                    j = string_end(b, j + 1, q, false, q == b'"').unwrap_or(b.len());
                    continue;
                }
                b'#' if j > start && matches!(b[j - 1], b' ' | b'\t') => break,
                b':' if matches!(b.get(j + 1), None | Some(b' ' | b'\t')) => {
                    key_end = Some(j);
                    break;
                }
                _ => j += 1,
            }
        }
    }
    if let Some(k) = key_end
        && k > start
    {
        lx.token(k, TokenKind::Attribute);
        lx.one(TokenKind::Punct);
    }
    yaml_values(&mut lx, st, item_indent);
    lx.finish()
}

fn yaml_values(lx: &mut Lexer<'_>, st: &mut LineState, key_indent: usize) {
    let b = lx.b;
    let mut flow = 0u32;
    while !lx.at_end() {
        if lx.whitespace() {
            continue;
        }
        let i = lx.i;
        let c = b[i];
        match c {
            b'#' if i == 0 || matches!(b[i - 1], b' ' | b'\t') => lx.rest_as(TokenKind::Comment),
            b'"' | b'\'' => {
                let end = string_end(b, i + 1, c, false, c == b'"').unwrap_or(b.len());
                lx.token(end, TokenKind::String);
            }
            b'&' | b'*' if lx.is_ident_start_at(i + 1, b"-") => {
                let end = lx.ident_end(i + 1, b"-");
                lx.token(end, TokenKind::Macro);
            }
            b'!' => {
                let mut j = i + 1;
                while j < b.len() && !matches!(b[j], b' ' | b'\t') {
                    j += 1;
                }
                lx.token(j, TokenKind::Type);
            }
            b'|' | b'>' if flow == 0 => {
                let rest = &lx.s[i + 1..];
                let indicator = rest
                    .trim_start_matches(|ch: char| ch.is_ascii_digit() || ch == '-' || ch == '+');
                lx.one(TokenKind::Punct);
                if indicator.trim().is_empty() || indicator.trim_start().starts_with('#') {
                    st.mode = u8::try_from(key_indent.min(253)).unwrap_or(253) + 1;
                }
            }
            b'[' | b'{' => {
                flow += 1;
                lx.one(TokenKind::Punct);
            }
            b']' | b'}' => {
                flow = flow.saturating_sub(1);
                lx.one(TokenKind::Punct);
            }
            b',' | b':' if flow > 0 || c == b',' => lx.one(TokenKind::Punct),
            _ => {
                // Plain scalar up to a comment, or a flow indicator inside flow collections.
                let mut j = i;
                while j < b.len() {
                    let d = b[j];
                    if d == b'#' && j > i && matches!(b[j - 1], b' ' | b'\t') {
                        break;
                    }
                    if flow > 0 && matches!(d, b',' | b']' | b'}' | b':') {
                        break;
                    }
                    j += lx.char_len_at(j).max(1);
                }
                let mut end = j;
                while end > i && matches!(b[end - 1], b' ' | b'\t') {
                    end -= 1;
                }
                if end == i {
                    lx.one(TokenKind::Punct);
                    continue;
                }
                let word = &lx.s[i..end];
                let kind = if matches!(
                    word.to_ascii_lowercase().as_str(),
                    "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~"
                ) {
                    TokenKind::Keyword
                } else if is_yaml_number(word) {
                    TokenKind::Number
                } else {
                    TokenKind::Plain
                };
                lx.token(end, kind);
            }
        }
    }
}

fn is_yaml_number(w: &str) -> bool {
    let w = w.strip_prefix(['-', '+']).unwrap_or(w);
    !w.is_empty()
        && w.as_bytes()[0].is_ascii_digit()
        && w.bytes().all(|c| {
            c.is_ascii_hexdigit()
                || matches!(c, b'.' | b'_' | b'x' | b'o' | b'e' | b'E' | b'+' | b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the span invariants and returns (text, kind) pairs.
    fn check<'a>(lang: &str, line: &'a str, st: &mut LineState) -> Vec<(&'a str, TokenKind)> {
        let spans = highlight_line(lang, line, st);
        if line.is_empty() {
            assert!(spans.is_empty());
            return Vec::new();
        }
        assert_eq!(spans.first().map(|s| s.start), Some(0), "{lang}: {line:?}");
        assert_eq!(
            spans.last().map(|s| s.end),
            Some(line.len()),
            "{lang}: {line:?}"
        );
        for w in spans.windows(2) {
            assert_eq!(
                w[0].end, w[1].start,
                "{lang}: gap/overlap in {line:?}: {spans:?}"
            );
        }
        for s in &spans {
            assert!(s.start < s.end, "{lang}: empty span in {line:?}");
            assert!(line.is_char_boundary(s.start) && line.is_char_boundary(s.end));
        }
        spans
            .iter()
            .map(|s| (&line[s.start..s.end], s.kind))
            .collect()
    }

    fn kind_of(tokens: &[(&str, TokenKind)], text: &str) -> Option<TokenKind> {
        tokens
            .iter()
            .find(|(t, _)| t.trim() == text)
            .map(|(_, k)| *k)
    }

    fn one(lang: &str, line: &str) -> Vec<(String, TokenKind)> {
        let mut st = LineState::default();
        check(lang, line, &mut st)
            .into_iter()
            .map(|(t, k)| (t.to_string(), k))
            .collect()
    }

    fn has(tokens: &[(String, TokenKind)], text: &str, kind: TokenKind) -> bool {
        tokens.iter().any(|(t, k)| t.trim() == text && *k == kind)
    }

    const ALL: [&str; 20] = [
        "rust",
        "typescript",
        "javascript",
        "python",
        "html",
        "css",
        "json",
        "markdown",
        "toml",
        "yaml",
        "shell",
        "go",
        "java",
        "c",
        "csharp",
        "swift",
        "ruby",
        "sql",
        "shader",
        "text",
    ];

    #[test]
    fn invariants_hold_for_tricky_lines() {
        let lines = [
            "",
            " ",
            "é✓🙂",
            "let s = \"é✓🙂\"; // 🙂 comment",
            "\"unterminated é",
            "/* open 🙂",
            "close */ x",
            "'a 'é' '🙂",
            "<div class=\"é\">🙂</div>",
            "a { color: #fff; } /* x",
            "{\"k\": [1, -2.5e3, true, null, \"✓\"]}",
            "# Title 🙂 `code` **b** _i_ [l](u)",
            "key = \"v\" # c",
            "- key: value # c",
            "echo \"$HOME\" ${x} $1 # c",
            "SELECT * FROM t WHERE x = 'é';",
            "#include <stdio.h>",
            "@decorator(x) def f(): pass",
            "0x1F 1.5e-3f 1_000u64 .5 1..2",
            "\\ \\\\ ` `` *** ___ [ ] ( ) ! @ $ % ^ & * = + | ~",
            "r#\"raw\"# b'x' f\"{x}\" @\"verb\" $\"i\"",
            "\u{0}\u{7f}\u{80}\u{10FFFF}",
        ];
        for lang in ALL {
            let mut st = LineState::default();
            for line in lines {
                check(lang, line, &mut st);
            }
            // Fresh state per line too.
            for line in lines {
                check(lang, line, &mut LineState::default());
            }
        }
    }

    #[test]
    fn pseudo_random_lines_never_break_invariants() {
        let alphabet: Vec<char> = "ab_Z09 \t\"'`#/*-<>!=&{}[]():;.,@$%\\é✓🙂\u{301}|~?+r"
            .chars()
            .collect();
        let mut seed = 0x1234_5678_9ABC_DEF1u64;
        for lang in ALL {
            let mut st = LineState::default();
            for _ in 0..400 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let len = (seed % 60) as usize;
                let mut line = String::new();
                let mut s = seed;
                for _ in 0..len {
                    s = s
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    line.push(alphabet[(s >> 33) as usize % alphabet.len()]);
                }
                check(lang, &line, &mut st);
            }
        }
    }

    #[test]
    fn long_lines_are_fast() {
        let patterns = [
            "*", "_a", "`", "``x", "[", "#", "'a", "&amp", "<a ", "\"", "/*", "$", "-x ", "@a",
            "{", ": ", "- ", "r#", "é🙂",
        ];
        let start = std::time::Instant::now();
        for p in patterns {
            let line = p.repeat(60_000 / p.len().max(1));
            for lang in ALL {
                let t = std::time::Instant::now();
                check(lang, &line, &mut LineState::default());
                assert!(t.elapsed().as_secs() < 2, "{lang} slow on {p:?}");
            }
        }
        assert!(start.elapsed().as_secs() < 30);
    }

    #[test]
    fn unknown_language_is_plain() {
        let t = one("klingon", "foo bar");
        assert_eq!(t, vec![("foo bar".to_string(), TokenKind::Plain)]);
        assert_eq!(canonical_language("C++"), Some("c"));
        assert_eq!(canonical_language("PowerShell"), Some("shell"));
        assert_eq!(canonical_language("nope"), None);
    }

    #[test]
    fn rust() {
        let t = one(
            "rust",
            "#[derive(Debug)] pub fn main<'a>(x: &'a str) -> Vec<u8> { println!(\"hi {}\", 0x1F); foo(1.5e3); 'c' }",
        );
        assert!(has(&t, "#[derive(Debug)]", TokenKind::Attribute));
        assert!(has(&t, "pub", TokenKind::Keyword));
        assert!(has(&t, "fn", TokenKind::Keyword));
        assert!(has(&t, "main", TokenKind::Function));
        assert!(has(&t, "'a", TokenKind::Attribute));
        assert!(has(&t, "str", TokenKind::Type));
        assert!(has(&t, "Vec", TokenKind::Type));
        assert!(has(&t, "println!", TokenKind::Macro));
        assert!(has(&t, "\"hi {}\"", TokenKind::String));
        assert!(has(&t, "0x1F", TokenKind::Number));
        assert!(has(&t, "1.5e3", TokenKind::Number));
        assert!(has(&t, "'c'", TokenKind::String));
        let t = one("rust", "for i in 0..10 {}");
        assert!(has(&t, "0", TokenKind::Number));
        assert!(has(&t, "10", TokenKind::Number));
        let t = one("rust", "let r = r#\"a \"quoted\" b\"#; x != y");
        assert!(has(&t, "r#\"a \"quoted\" b\"#", TokenKind::String));
    }

    #[test]
    fn block_comments_and_strings_span_lines() {
        let mut st = LineState::default();
        let t = check("rust", "let x = 1; /* start", &mut st);
        assert_eq!(t.last().map(|x| x.1), Some(TokenKind::Comment));
        assert!(st.in_block_comment);
        let t = check("rust", "still comment", &mut st);
        assert_eq!(t, vec![("still comment", TokenKind::Comment)]);
        let t = check("rust", "end */ let", &mut st);
        assert_eq!(t[0], ("end */", TokenKind::Comment));
        assert_eq!(kind_of(&t, "let"), Some(TokenKind::Keyword));
        assert!(!st.in_block_comment);

        let mut st = LineState::default();
        check("javascript", "const s = `multi", &mut st);
        assert_eq!(st.in_string, Some((b'`', false)));
        let t = check("javascript", "line` + 1", &mut st);
        assert_eq!(t[0], ("line`", TokenKind::String));
        assert_eq!(st.in_string, None);
        // Ordinary quotes do not continue.
        let mut st = LineState::default();
        check("javascript", "const s = 'oops", &mut st);
        assert_eq!(st.in_string, None);
    }

    #[test]
    fn typescript_and_javascript() {
        let t = one(
            "typescript",
            "export interface Props { name: string } @Component() class A {}",
        );
        assert!(has(&t, "export", TokenKind::Keyword));
        assert!(has(&t, "interface", TokenKind::Keyword));
        assert!(has(&t, "Props", TokenKind::Type));
        assert!(has(&t, "string", TokenKind::Type));
        assert!(has(&t, "@Component", TokenKind::Attribute));
        let t = one(
            "javascript",
            "const $el = document.querySelector('#x'); // done",
        );
        assert!(has(&t, "const", TokenKind::Keyword));
        assert!(has(&t, "$el", TokenKind::Plain));
        assert!(has(&t, "querySelector", TokenKind::Function));
        assert!(has(&t, "'#x'", TokenKind::String));
        assert!(has(&t, "// done", TokenKind::Comment));
    }

    #[test]
    fn python() {
        let mut st = LineState::default();
        let t = check("python", "@app.route('/') # c", &mut st);
        assert_eq!(kind_of(&t, "@app.route"), Some(TokenKind::Attribute));
        assert_eq!(kind_of(&t, "# c"), Some(TokenKind::Comment));
        let t = check(
            "python",
            "def f(x: int) -> None: return f\"{x}\" + rb'y'",
            &mut st,
        );
        assert_eq!(kind_of(&t, "def"), Some(TokenKind::Keyword));
        assert_eq!(kind_of(&t, "f"), Some(TokenKind::Function));
        assert_eq!(kind_of(&t, "int"), Some(TokenKind::Type));
        assert_eq!(kind_of(&t, "None"), Some(TokenKind::Keyword));
        assert_eq!(kind_of(&t, "f\"{x}\""), Some(TokenKind::String));
        assert_eq!(kind_of(&t, "rb'y'"), Some(TokenKind::String));
        check("python", "doc = \"\"\"start", &mut st);
        assert_eq!(st.in_string, Some((b'"', true)));
        let t = check("python", "middle \" still", &mut st);
        assert_eq!(t, vec![("middle \" still", TokenKind::String)]);
        let t = check("python", "end\"\"\" + 1", &mut st);
        assert_eq!(t[0], ("end\"\"\"", TokenKind::String));
        assert_eq!(st.in_string, None);
        assert_eq!(kind_of(&t, "1"), Some(TokenKind::Number));
    }

    #[test]
    fn html() {
        let mut st = LineState::default();
        let t = check(
            "html",
            "<a href=\"/x\" data-id=3>Tom &amp; Jerry</a>",
            &mut st,
        );
        assert_eq!(kind_of(&t, "<a"), Some(TokenKind::Tag));
        assert_eq!(kind_of(&t, "href"), Some(TokenKind::Attribute));
        assert_eq!(kind_of(&t, "\"/x\""), Some(TokenKind::String));
        assert_eq!(kind_of(&t, "3"), Some(TokenKind::String));
        assert_eq!(kind_of(&t, "&amp;"), Some(TokenKind::Macro));
        assert_eq!(kind_of(&t, "</a>"), Some(TokenKind::Tag));
        assert_eq!(st, LineState::default());

        check("html", "<!-- a comment", &mut st);
        assert!(st.in_block_comment);
        let t = check("html", "ends --> <b>", &mut st);
        assert_eq!(t[0], ("ends -->", TokenKind::Comment));

        let mut st = LineState::default();
        check("html", "<div", &mut st);
        let t = check("html", "  class=\"x\">text", &mut st);
        assert_eq!(kind_of(&t, "class"), Some(TokenKind::Attribute));
        assert_eq!(kind_of(&t, "text"), Some(TokenKind::Plain));

        let mut st = LineState::default();
        check("html", "<script type=\"module\">", &mut st);
        let t = check("html", "  const x = 1; /* c", &mut st);
        assert_eq!(kind_of(&t, "const"), Some(TokenKind::Keyword));
        let t = check("html", "  */ </script><p>", &mut st);
        assert_eq!(kind_of(&t, "*/"), Some(TokenKind::Comment));
        assert_eq!(kind_of(&t, "</script><p>"), Some(TokenKind::Tag));
        assert_eq!(st, LineState::default());
        let mut st = LineState::default();
        let t = check("html", "<style>body { margin: 0 }</style>", &mut st);
        assert_eq!(kind_of(&t, "margin"), Some(TokenKind::Attribute));
        assert_eq!(st, LineState::default());
    }

    #[test]
    fn css() {
        let mut st = LineState::default();
        let t = check("css", "@media (min-width: 600px) {", &mut st);
        assert_eq!(kind_of(&t, "@media"), Some(TokenKind::Keyword));
        assert_eq!(kind_of(&t, "600px"), Some(TokenKind::Number));
        let t = check("css", "  .card > a:hover, #main {", &mut st);
        assert_eq!(kind_of(&t, ".card"), Some(TokenKind::Type));
        assert_eq!(kind_of(&t, "a"), Some(TokenKind::Tag));
        assert_eq!(kind_of(&t, ":hover"), Some(TokenKind::Keyword));
        assert_eq!(kind_of(&t, "#main"), Some(TokenKind::Type));
        let t = check(
            "css",
            "    color: #ff0 !important; width: calc(100% - 2em); /* c */",
            &mut st,
        );
        assert_eq!(kind_of(&t, "color"), Some(TokenKind::Attribute));
        assert_eq!(kind_of(&t, "#ff0"), Some(TokenKind::Number));
        assert_eq!(kind_of(&t, "!important"), Some(TokenKind::Keyword));
        assert_eq!(kind_of(&t, "width"), Some(TokenKind::Attribute));
        assert_eq!(kind_of(&t, "calc"), Some(TokenKind::Function));
        assert_eq!(kind_of(&t, "100%"), Some(TokenKind::Number));
        assert_eq!(kind_of(&t, "/* c */"), Some(TokenKind::Comment));
        check("css", "  } }", &mut st);
        assert_eq!(st.depth, 0);
    }

    #[test]
    fn json() {
        let t = one(
            "json",
            "{\"name\": \"x\", \"n\": -1.5e2, \"ok\": true, \"v\": null} // c",
        );
        assert!(has(&t, "\"name\"", TokenKind::Attribute));
        assert!(has(&t, "\"x\"", TokenKind::String));
        assert!(has(&t, "-1.5e2", TokenKind::Number));
        assert!(has(&t, "true", TokenKind::Keyword));
        assert!(has(&t, "null", TokenKind::Keyword));
        assert!(has(&t, "// c", TokenKind::Comment));
    }

    #[test]
    fn markdown() {
        let t = one("markdown", "## Heading");
        assert_eq!(t, vec![("## Heading".to_string(), TokenKind::Keyword)]);
        let t = one(
            "markdown",
            "- use `cargo` with **care** and *style*, see [docs](http://x)",
        );
        assert!(has(&t, "-", TokenKind::Punct));
        assert!(has(&t, "`cargo`", TokenKind::String));
        assert!(has(&t, "**care**", TokenKind::Type));
        assert!(has(&t, "*style*", TokenKind::Type));
        assert!(has(&t, "[docs]", TokenKind::Attribute));
        assert!(has(&t, "(http://x)", TokenKind::String));
        let t = one("markdown", "snake_case_word stays plain");
        assert!(t.iter().all(|(_, k)| *k == TokenKind::Plain));

        let mut st = LineState::default();
        let t = check("markdown", "```rust", &mut st);
        assert_eq!(t, vec![("```rust", TokenKind::Comment)]);
        let t = check("markdown", "fn main() {} # not a heading", &mut st);
        assert_eq!(kind_of(&t, "fn"), Some(TokenKind::Keyword));
        let t = check("markdown", "```", &mut st);
        assert_eq!(t, vec![("```", TokenKind::Comment)]);
        assert_eq!(st, LineState::default());
        let t = check("markdown", "# back to markdown", &mut st);
        assert_eq!(t[0].1, TokenKind::Keyword);
        check("markdown", "~~~", &mut st);
        let t = check("markdown", "plain code", &mut st);
        assert_eq!(t, vec![("plain code", TokenKind::String)]);
    }

    #[test]
    fn toml() {
        let mut st = LineState::default();
        let t = check("toml", "[workspace.dependencies]", &mut st);
        assert_eq!(t[0], ("[workspace.dependencies]", TokenKind::Tag));
        let t = check(
            "toml",
            "serde = { version = \"1.0\", features = [\"derive\"] } # c",
            &mut st,
        );
        assert_eq!(kind_of(&t, "serde"), Some(TokenKind::Attribute));
        assert_eq!(kind_of(&t, "version"), Some(TokenKind::Attribute));
        assert_eq!(kind_of(&t, "\"1.0\""), Some(TokenKind::String));
        assert_eq!(kind_of(&t, "# c"), Some(TokenKind::Comment));
        let t = check("toml", "opt-level = 3", &mut st);
        assert_eq!(kind_of(&t, "opt-level"), Some(TokenKind::Attribute));
        assert_eq!(kind_of(&t, "3"), Some(TokenKind::Number));
        let t = check("toml", "lto = true", &mut st);
        assert_eq!(kind_of(&t, "true"), Some(TokenKind::Keyword));
        check("toml", "desc = \"\"\"multi", &mut st);
        assert!(st.in_string.is_some());
        let t = check("toml", "line\"\"\"", &mut st);
        assert_eq!(t, vec![("line\"\"\"", TokenKind::String)]);
        assert!(st.in_string.is_none());
    }

    #[test]
    fn yaml() {
        let mut st = LineState::default();
        let t = check("yaml", "name: build # ci", &mut st);
        assert_eq!(kind_of(&t, "name"), Some(TokenKind::Attribute));
        assert_eq!(kind_of(&t, "build"), Some(TokenKind::Plain));
        assert_eq!(kind_of(&t, "# ci"), Some(TokenKind::Comment));
        let t = check("yaml", "  - run: cargo test", &mut st);
        assert_eq!(kind_of(&t, "-"), Some(TokenKind::Punct));
        assert_eq!(kind_of(&t, "run"), Some(TokenKind::Attribute));
        let t = check("yaml", "enabled: true", &mut st);
        assert_eq!(kind_of(&t, "true"), Some(TokenKind::Keyword));
        let t = check("yaml", "count: 42", &mut st);
        assert_eq!(kind_of(&t, "42"), Some(TokenKind::Number));
        let t = check("yaml", "base: &base \"q\"", &mut st);
        assert_eq!(kind_of(&t, "&base"), Some(TokenKind::Macro));
        assert_eq!(kind_of(&t, "\"q\""), Some(TokenKind::String));
        check("yaml", "script: |", &mut st);
        let t = check("yaml", "  echo key: not a key", &mut st);
        assert_eq!(t, vec![("  echo key: not a key", TokenKind::String)]);
        let t = check("yaml", "next: 1", &mut st);
        assert_eq!(kind_of(&t, "next"), Some(TokenKind::Attribute));
        let t = check("yaml", "---", &mut st);
        assert_eq!(t[0].1, TokenKind::Keyword);
    }

    #[test]
    fn shell() {
        let t = one(
            "shell",
            "if [ -f \"$HOME/x\" ]; then echo ${NAME} $1 --force; fi # done",
        );
        assert!(has(&t, "if", TokenKind::Keyword));
        assert!(has(&t, "-f", TokenKind::Attribute));
        assert!(has(&t, "\"$HOME/x\"", TokenKind::String));
        assert!(has(&t, "echo", TokenKind::Function));
        assert!(has(&t, "${NAME}", TokenKind::Macro));
        assert!(has(&t, "$1", TokenKind::Macro));
        assert!(has(&t, "--force", TokenKind::Attribute));
        assert!(has(&t, "# done", TokenKind::Comment));
        let t = one("shell", "echo a#b $#");
        assert!(!t.iter().any(|(_, k)| *k == TokenKind::Comment));
        assert!(has(&t, "$#", TokenKind::Macro));
    }

    #[test]
    fn c_family_and_others() {
        let t = one("c", "#include <stdio.h>");
        assert!(has(&t, "#include", TokenKind::Macro));
        assert!(has(&t, "<stdio.h>", TokenKind::String));
        let t = one("c", "static int count = 0; // n");
        assert!(has(&t, "static", TokenKind::Keyword));
        assert!(has(&t, "int", TokenKind::Type));
        let t = one("go", "func main() { s := `raw` }");
        assert!(has(&t, "func", TokenKind::Keyword));
        assert!(has(&t, "`raw`", TokenKind::String));
        let t = one("java", "@Override public void run() {}");
        assert!(has(&t, "@Override", TokenKind::Attribute));
        assert!(has(&t, "void", TokenKind::Type));
        let t = one("csharp", "var s = $\"x {y}\" + @\"c:\\p\";");
        assert!(has(&t, "$\"x {y}\"", TokenKind::String));
        assert!(has(&t, "@\"c:\\p\"", TokenKind::String));
        let t = one("swift", "guard let x = y else { return nil }");
        assert!(has(&t, "guard", TokenKind::Keyword));
        assert!(has(&t, "nil", TokenKind::Keyword));
        let t = one("ruby", "def hi; puts @name; end # c");
        assert!(has(&t, "def", TokenKind::Keyword));
        assert!(has(&t, "puts", TokenKind::Function));
        assert!(has(&t, "@name", TokenKind::Attribute));
        assert!(has(&t, "# c", TokenKind::Comment));
        let t = one(
            "sql",
            "SELECT name, COUNT(*) FROM users WHERE id = 'x' -- c",
        );
        assert!(has(&t, "SELECT", TokenKind::Keyword));
        assert!(has(&t, "COUNT", TokenKind::Keyword));
        assert!(has(&t, "FROM", TokenKind::Keyword));
        assert!(has(&t, "users", TokenKind::Plain));
        assert!(has(&t, "'x'", TokenKind::String));
        assert!(has(&t, "-- c", TokenKind::Comment));
        let t = one(
            "shader",
            "@vertex fn vs(@location(0) p: vec3f) -> vec4<f32> {}",
        );
        assert!(has(&t, "@vertex", TokenKind::Attribute));
        assert!(has(&t, "vec3f", TokenKind::Type));
        assert!(has(&t, "f32", TokenKind::Type));
        let t = one("text", "fn main() {}");
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn multibyte_identifiers_and_symbols() {
        let t = one("python", "café = '✓' # 🙂");
        assert!(has(&t, "café", TokenKind::Plain));
        assert!(has(&t, "'✓'", TokenKind::String));
        assert!(has(&t, "# 🙂", TokenKind::Comment));
        let t = one("rust", "let 🙂x = é;");
        assert!(has(&t, "let", TokenKind::Keyword));
    }
}
