//! Command-line parsing for `glassbox-proxy`.
//!
//! `glassbox-proxy --name <server-name> [--no-mirror] -- <command> [args...]`
//!
//! Hand-rolled (no clap) because the proxy starts once per MCP server launch and everything after
//! `--` must reach the child untouched, including arguments that look like our own flags.

use std::ffi::{OsStr, OsString};
use std::path::Path;

/// Longest server name kept; longer names are cut (on a character boundary).
pub const MAX_NAME_CHARS: usize = 128;

/// A parsed command line.
#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    /// Run and proxy a child process.
    Run(RunArgs),
    /// Print the version and exit.
    Version,
    /// Print usage and exit.
    Help,
}

/// Arguments of a proxy run.
#[derive(Debug, PartialEq, Eq)]
pub struct RunArgs {
    /// Server name as registered in the MCP client config (`Envelope::server`).
    pub name: String,
    /// `--no-mirror`: pure pass-through.
    pub no_mirror: bool,
    /// The program to run.
    pub command: OsString,
    /// Its arguments, verbatim.
    pub args: Vec<OsString>,
}

/// One-line usage text.
pub const USAGE: &str =
    "usage: glassbox-proxy --name <server-name> [--no-mirror] -- <command> [args...]";

/// Parses the arguments after the program name.
pub fn parse<I: IntoIterator<Item = OsString>>(args: I) -> Result<Parsed, String> {
    let mut it = args.into_iter();
    let mut name: Option<String> = None;
    let mut no_mirror = false;
    let mut command: Option<OsString> = None;
    while let Some(arg) = it.next() {
        let Some(s) = arg.to_str() else {
            // Not UTF-8, so not one of our flags: it starts the command.
            command = Some(arg);
            break;
        };
        match s {
            "--" => {
                command = it.next();
                break;
            }
            "--version" | "-V" => return Ok(Parsed::Version),
            "--help" | "-h" => return Ok(Parsed::Help),
            "--no-mirror" => no_mirror = true,
            "--name" | "-n" => {
                let value = it
                    .next()
                    .ok_or_else(|| "--name needs a value".to_string())?;
                name = Some(value.to_string_lossy().into_owned());
            }
            _ if s.starts_with("--name=") => {
                name = s.strip_prefix("--name=").map(str::to_string);
            }
            _ if s.starts_with('-') && s.len() > 1 => {
                return Err(format!("unknown option {s}"));
            }
            _ => {
                command = Some(arg);
                break;
            }
        }
    }
    let command = command.ok_or_else(|| "missing the server command after --".to_string())?;
    if command.is_empty() {
        return Err("the server command is empty".into());
    }
    let name = name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| default_name(&command));
    Ok(Parsed::Run(RunArgs {
        name: name.chars().take(MAX_NAME_CHARS).collect(),
        no_mirror,
        command,
        args: it.collect(),
    }))
}

/// Server name used when `--name` is absent: the command's file stem (`npx`, `uvx`, ...).
fn default_name(command: &OsStr) -> String {
    // Split on both separators: a Windows path in a config shared across machines must give the
    // same name on macOS and Linux, where `\` is not a separator.
    let command = command.to_string_lossy();
    let trimmed = command.trim_end_matches(['/', '\\']);
    let file = trimmed.rsplit(['/', '\\']).next().unwrap_or_default();
    Path::new(file)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "mcp-server".into())
}

/// Human-readable command line for the synthetic start event: arguments containing whitespace or
/// quotes are double-quoted (with `"` and `\` escaped), everything else is shown as is.
pub fn display_command(command: &OsStr, args: &[OsString]) -> String {
    let mut out = String::new();
    for (i, part) in std::iter::once(command)
        .chain(args.iter().map(OsString::as_os_str))
        .enumerate()
    {
        if i > 0 {
            out.push(' ');
        }
        let s = part.to_string_lossy();
        if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c == '"') {
            out.push('"');
            for c in s.chars() {
                if c == '"' || c == '\\' {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('"');
        } else {
            out.push_str(&s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    fn run(v: &[&str]) -> RunArgs {
        match parse(os(v)) {
            Ok(Parsed::Run(r)) => r,
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn full_form() {
        let r = run(&[
            "--name",
            "blender",
            "--no-mirror",
            "--",
            "uvx",
            "blender-mcp",
            "--name",
            "x",
        ]);
        assert_eq!(r.name, "blender");
        assert!(r.no_mirror);
        assert_eq!(r.command, OsString::from("uvx"));
        assert_eq!(r.args, os(&["blender-mcp", "--name", "x"]));
    }

    #[test]
    fn equals_form_and_default_name() {
        assert_eq!(run(&["--name=fs", "--", "npx"]).name, "fs");
        let r = run(&["--", r"C:\tools\server.exe", "-v"]);
        assert_eq!(r.name, "server");
        assert!(!r.no_mirror);
        assert_eq!(r.args, os(&["-v"]));
        assert_eq!(run(&["--name", "  ", "--", "uvx"]).name, "uvx");
        assert_eq!(run(&["--", "/usr/local/bin/node"]).name, "node");
        assert_eq!(run(&["--", "tools/"]).name, "tools");
    }

    #[test]
    fn command_without_separator() {
        let r = run(&["--name", "a", "node", "--inspect"]);
        assert_eq!(r.command, OsString::from("node"));
        assert_eq!(r.args, os(&["--inspect"]));
    }

    #[test]
    fn errors_and_meta() {
        assert!(parse(os(&["--name"])).is_err());
        assert!(parse(os(&["--name", "x"])).is_err());
        assert!(parse(os(&["--name", "x", "--"])).is_err());
        assert!(parse(os(&["--bogus", "--", "x"])).is_err());
        assert!(parse(os(&["--", ""])).is_err());
        assert_eq!(parse(os(&["--version"])), Ok(Parsed::Version));
        assert_eq!(parse(os(&["-h"])), Ok(Parsed::Help));
    }

    #[test]
    fn long_names_are_capped() {
        let long = "n".repeat(500);
        assert_eq!(
            run(&["--name", &long, "--", "x"]).name.len(),
            MAX_NAME_CHARS
        );
    }

    #[test]
    fn display() {
        let d = display_command(
            OsStr::new("npx"),
            &os(&["-y", "@scope/server", r"C:\My Files", "say \"hi\"", ""]),
        );
        assert_eq!(d, r#"npx -y @scope/server "C:\\My Files" "say \"hi\"" """#);
    }
}
