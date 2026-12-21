//! Windows: links the app icon into glassbox-app.exe, so Explorer, the Start menu shortcut and a
//! pinned taskbar button show it (the running window sets its own, see attention.rs).
//!
//! `packaging/windows/glassbox.res` is a compiled resource file, written by a test from the same
//! drawing as the window icon (attention/app_icons.rs). MSVC's linker and lld-link take a `.res`
//! file as an input, so no resource compiler or build dependency is needed.

use std::env;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let res = manifest.join("../../packaging/windows/glassbox.res");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", res.display());
    let windows = env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    let msvc = env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc");
    if windows && msvc && res.is_file() {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
