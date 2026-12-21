//! `glassbox update --check` and the offline version checks of `glassbox doctor`.
//!
//! GlassBox never checks for updates by itself. `glassbox update --check` is the one command
//! that asks the network: it fetches the latest release from the GitHub releases API of the
//! repository GlassBox was built from, with the system's `curl` (no HTTP client is built in),
//! only when the user runs it. Everything else here is offline: doctor compares the versions the
//! installed binaries report with this CLI's.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::claude_cli;

/// This CLI's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Overrides the `curl` that `glassbox update --check` runs (tests).
pub const ENV_CURL: &str = "GLASSBOX_CURL";

/// How long the release check may take.
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

/// The repository's GitHub `owner/name`, from the package's `repository` URL.
pub fn github_repo() -> Option<&'static str> {
    let repo = env!("CARGO_PKG_REPOSITORY")
        .strip_prefix("https://github.com/")?
        .trim_end_matches('/');
    repo.split('/').count().eq(&2).then_some(repo)
}

/// The GitHub API URL of the latest release.
pub fn latest_release_url(repo: &str) -> String {
    format!("https://api.github.com/repos/{repo}/releases/latest")
}

/// A version as numbers (`v0.3.1`, `0.3.1-rc.1` and `glassbox-hook 0.3.1` all give `[0, 3, 1]`):
/// the last word, without a leading `v`, up to any `-` or `+` suffix.
pub fn parse_version(s: &str) -> Option<Vec<u64>> {
    let word = s.split_whitespace().last()?;
    let word = word.strip_prefix('v').unwrap_or(word);
    let core = word.split(['-', '+']).next()?;
    let parts: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty())
}

/// What the latest release is, read from the GitHub API's JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Its tag (`v0.3.1`).
    pub tag: String,
    /// Its page.
    pub url: String,
}

/// Reads the GitHub "latest release" JSON.
pub fn parse_release(json: &str) -> Result<Release> {
    let v: serde_json::Value = serde_json::from_str(json).context("not JSON")?;
    let field = |k: &str| {
        v.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let Some(tag) = field("tag_name") else {
        bail!(
            "no release found{}",
            field("message")
                .map(|m| format!(" ({m})"))
                .unwrap_or_default()
        );
    };
    Ok(Release {
        url: field("html_url").unwrap_or_default(),
        tag,
    })
}

/// Whether `latest` is newer than `current`.
pub fn is_newer(latest: &[u64], current: &[u64]) -> bool {
    let n = latest.len().max(current.len());
    let at = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    (0..n)
        .map(|i| at(latest, i).cmp(&at(current, i)))
        .find(|o| o.is_ne())
        .is_some_and(|o| o.is_gt())
}

/// The `curl` to run: [`ENV_CURL`], else Windows' own (`System32\curl.exe`), else one on `PATH`
/// (absolute entries only).
fn find_curl() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(ENV_CURL).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(p));
    }
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let p = root.join("System32").join("curl.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    claude_cli::find_on_path("curl")
}

/// Runs `glassbox update`. Without `check`, says how updating works and asks nothing.
pub fn update(check: bool) -> Result<i32> {
    let releases = github_repo().map(|r| format!("https://github.com/{r}/releases"));
    if !check {
        println!("GlassBox {VERSION}. GlassBox never checks for updates by itself.");
        println!(
            "`glassbox update --check` asks GitHub for the latest release (that command is GlassBox's only update check, and runs only when you run it)."
        );
        if let Some(r) = &releases {
            println!("Releases: {r}");
        }
        println!("To update, download the new release and run its installer again.");
        return Ok(0);
    }
    let Some(repo) = github_repo() else {
        bail!("this build does not know its GitHub repository");
    };
    let Some(curl) = find_curl() else {
        bail!(
            "`curl` was not found; see {} for the latest release",
            releases.unwrap_or_default()
        );
    };
    let url = latest_release_url(repo);
    println!("Asking GitHub for the latest GlassBox release ({url}) ...");
    let out = run_curl(&curl, &url)?;
    let release = parse_release(&out)?;
    let (Some(latest), Some(current)) = (parse_version(&release.tag), parse_version(VERSION))
    else {
        bail!("cannot read the release version {:?}", release.tag);
    };
    if is_newer(&latest, &current) {
        println!(
            "GlassBox {} is available (you have {VERSION}): {}",
            release.tag.trim_start_matches('v'),
            release.url
        );
        println!(
            "Download it and run its installer again (install.ps1 / install.sh): your settings are kept."
        );
        Ok(0)
    } else {
        println!(
            "GlassBox {VERSION} is up to date (latest release: {}).",
            release.tag
        );
        Ok(0)
    }
}

/// Fetches `url` with `curl` (HTTPS only, bounded time and size), returning the body.
fn run_curl(curl: &Path, url: &str) -> Result<String> {
    let args = [
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--max-time",
        "15",
        "--max-filesize",
        "1000000",
        "-H",
        "Accept: application/vnd.github+json",
        "-H",
        "User-Agent: glassbox-cli",
        url,
    ];
    let out = claude_cli::run_with_timeout(curl, &args, &[], CHECK_TIMEOUT)
        .with_context(|| format!("cannot run {}", curl.display()))?;
    if out.timed_out {
        bail!("the release check timed out");
    }
    if !out.success() {
        bail!(
            "could not get the latest release from GitHub: {}",
            out.stderr.trim()
        );
    }
    Ok(out.stdout)
}

/// The version a GlassBox binary at `path` reports for `--version` (`glassbox-hook 0.3.1`),
/// when it runs and says one. Only for binaries whose `--version` returns at once without side
/// effects (never the app, which opens a window, nor `glassbox-mcp`, which has no such flag).
pub fn binary_version(path: &Path) -> Option<String> {
    let out =
        claude_cli::run_with_timeout(path, &["--version"], &[], Duration::from_secs(3)).ok()?;
    if !out.success() {
        return None;
    }
    let line = out.stdout.lines().next()?.trim();
    parse_version(line)?;
    Some(line.split_whitespace().last()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_and_compared() {
        assert_eq!(parse_version("v0.3.1"), Some(vec![0, 3, 1]));
        assert_eq!(parse_version("glassbox-hook 0.3.1"), Some(vec![0, 3, 1]));
        assert_eq!(parse_version("0.4.0-rc.1"), Some(vec![0, 4, 0]));
        assert_eq!(parse_version("nightly"), None);
        assert_eq!(parse_version(""), None);
        assert!(is_newer(&[0, 4, 0], &[0, 3, 9]));
        assert!(is_newer(&[0, 3, 10], &[0, 3, 9]));
        assert!(is_newer(&[1], &[0, 9, 9]));
        assert!(!is_newer(&[0, 3, 1], &[0, 3, 1]));
        assert!(!is_newer(&[0, 3], &[0, 3, 0]));
        assert!(!is_newer(&[0, 2, 9], &[0, 3, 0]));
        assert!(parse_version(VERSION).is_some());
    }

    #[test]
    fn releases_are_read() {
        let r = parse_release(
            r#"{"tag_name": "v0.4.0", "html_url": "https://github.com/o/r/releases/tag/v0.4.0", "assets": []}"#,
        )
        .unwrap();
        assert_eq!(r.tag, "v0.4.0");
        assert!(r.url.ends_with("/v0.4.0"));
        let e = parse_release(r#"{"message": "Not Found"}"#).unwrap_err();
        assert!(e.to_string().contains("Not Found"), "{e}");
        assert!(parse_release("<html>").is_err());
    }

    #[test]
    fn the_repository_is_known() {
        let repo = github_repo().unwrap();
        assert_eq!(repo.split('/').count(), 2);
        assert!(latest_release_url(repo).starts_with("https://api.github.com/repos/"));
    }
}
