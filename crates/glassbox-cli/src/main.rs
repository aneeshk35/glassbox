//! `glassbox`: the GlassBox command line (install, uninstall, wrap, unwrap, list, doctor, demo,
//! replay, launch). See `glassbox --help`.

use clap::Parser;

fn main() {
    let cli = glassbox_cli::cli::Cli::parse();
    let code = match glassbox_cli::cli::run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            1
        }
    };
    std::process::exit(code);
}
