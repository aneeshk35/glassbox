//! `glassbox replay`'s transcript conversion lives in [`glassbox_core::transcript`] (the app uses
//! it too, to backfill a chat's history); this module re-exports it for the CLI.

pub use glassbox_core::transcript::*;
