//! `glassbox wrap`, `glassbox unwrap` and `glassbox list`.

use std::path::PathBuf;

use anyhow::{Result, bail};

use crate::bins::{self, BinDir, path_string};
use crate::desktop::{self, ServerKind, UnwrapStatus, WrapStatus};
use crate::install::report_edit;
use crate::jsonfile::{edit_json_file, read_doc};

/// Which servers a wrap/unwrap applies to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// Every server in the config.
    All,
    /// These names.
    Names(Vec<String>),
}

/// Config files a wrap/unwrap/list works on: `--config` or every existing Claude Desktop config.
pub fn config_files(explicit: Option<PathBuf>) -> Result<Vec<PathBuf>> {
    if let Some(p) = explicit {
        if !p.is_file() {
            bail!("{} does not exist", p.display());
        }
        return Ok(vec![p]);
    }
    let files = desktop::select_targets(&desktop::config_candidates(), false, false);
    if files.is_empty() {
        bail!(
            "no Claude Desktop config found (looked in: {}). Use --config <path> to point at one.",
            desktop::config_candidates()
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(files)
}

fn names_for(sel: &Selection, cfg: &serde_json::Value) -> Vec<String> {
    match sel {
        Selection::All => desktop::server_names(cfg),
        Selection::Names(n) => n.clone(),
    }
}

/// Runs `glassbox wrap`.
pub fn wrap(
    sel: &Selection,
    config: Option<PathBuf>,
    bin_dir: Option<PathBuf>,
    dry_run: bool,
) -> Result<()> {
    let bin_dir = BinDir::resolve(bin_dir.as_deref())?;
    let proxy = match bin_dir.require(bins::PROXY) {
        Ok(p) => path_string(&p),
        Err(e) if dry_run => {
            println!("! warning: {e}");
            path_string(&bin_dir.path(bins::PROXY))
        }
        Err(e) => return Err(e),
    };
    let files = config_files(config)?;
    let mut failures = 0usize;
    let mut changed = false;
    for f in &files {
        println!("{}", f.display());
        let r = edit_json_file(f, dry_run, |v| {
            let names = names_for(sel, v);
            Ok(names
                .into_iter()
                .map(|n| {
                    let st = desktop::wrap_server(v, &n, &proxy);
                    (n, st)
                })
                .collect::<Vec<_>>())
        });
        match r {
            Ok((outcome, results)) => {
                for (name, st) in &results {
                    if *st == WrapStatus::IsGlassbox && *sel == Selection::All {
                        continue;
                    }
                    println!("  {name}: {}", st.describe());
                }
                if results.is_empty() {
                    println!("  (no MCP servers configured)");
                }
                changed |= report_edit("config", f, &outcome);
            }
            Err(e) => {
                println!("  x {e:#}");
                failures += 1;
            }
        }
    }
    finish(failures, changed, dry_run)
}

/// Runs `glassbox unwrap`.
pub fn unwrap(sel: &Selection, config: Option<PathBuf>, dry_run: bool) -> Result<()> {
    let files = config_files(config)?;
    let mut failures = 0usize;
    let mut changed = false;
    for f in &files {
        println!("{}", f.display());
        let r = edit_json_file(f, dry_run, |v| {
            let names = names_for(sel, v);
            Ok(names
                .into_iter()
                .map(|n| {
                    let st = desktop::unwrap_server(v, &n);
                    (n, st)
                })
                .collect::<Vec<_>>())
        });
        match r {
            Ok((outcome, results)) => {
                for (name, st) in &results {
                    if *st == UnwrapStatus::NotWrapped && *sel == Selection::All {
                        continue;
                    }
                    println!("  {name}: {}", st.describe());
                }
                changed |= report_edit("config", f, &outcome);
            }
            Err(e) => {
                println!("  x {e:#}");
                failures += 1;
            }
        }
    }
    finish(failures, changed, dry_run)
}

fn finish(failures: usize, changed: bool, dry_run: bool) -> Result<()> {
    if dry_run {
        println!("Dry run: nothing was changed.");
    } else if changed {
        println!("Restart Claude Desktop to apply.");
    }
    if failures > 0 {
        bail!("{failures} config file(s) could not be updated");
    }
    Ok(())
}

/// Runs `glassbox list`.
pub fn list(config: Option<PathBuf>) -> Result<()> {
    let files: Vec<PathBuf> = match config {
        Some(p) => vec![p],
        None => desktop::config_candidates(),
    };
    let mut any = false;
    for f in &files {
        if !f.is_file() {
            println!("{} (not present)", f.display());
            continue;
        }
        any = true;
        println!("{}", f.display());
        match read_doc(f) {
            Err(e) => println!("  x {e:#}"),
            Ok(doc) => {
                let servers = desktop::list_servers(&doc.value);
                if servers.is_empty() {
                    println!("  (no MCP servers configured)");
                }
                let width = servers.iter().map(|s| s.name.len()).max().unwrap_or(0);
                for s in servers {
                    let (status, detail) = match &s.kind {
                        ServerKind::GlassBox { command } => ("glassbox", command.clone()),
                        ServerKind::Wrapped { command } => ("wrapped ", command.clone()),
                        ServerKind::Stdio { command } => ("stdio   ", command.clone()),
                        ServerKind::Remote { url } => ("remote  ", url.clone()),
                        ServerKind::Unknown => ("unknown ", String::new()),
                    };
                    println!("  {:<width$}  {status}  {detail}", s.name);
                }
            }
        }
    }
    if !any {
        println!("\nNo Claude Desktop config found.");
    }
    Ok(())
}
