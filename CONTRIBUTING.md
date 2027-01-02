# Contributing to GlassBox

Thanks for helping. Bug reports, fixes and small focused improvements are all welcome.

## Reporting a bug

Open an issue with the bug report form. It asks for your OS, the GlassBox version
(`glassbox --version`) and the output of `glassbox doctor`, which answers most setup questions.
Please don't paste chat transcripts or logs that contain your own prompts, file contents or
secrets: describe what you did instead, or cut the log down to the lines that matter.

Security problems go through private vulnerability reporting, not issues: see
[docs/SECURITY.md](docs/SECURITY.md#reporting-a-vulnerability).

## Changing code

Build, test and packaging instructions are in [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md), and how the
parts fit together is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Before opening a pull request,
run:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

A few rules the project holds to:

- **Native only.** GlassBox is Rust with egui and wgpu. No webviews, Electron or bundled browser.
- **Small footprint.** Idle memory stays under 60 MB (100 MB on a Retina Mac) and an idle window
  draws no frames. See [docs/PERFORMANCE.md](docs/PERFORMANCE.md).
- **No extra AI calls and no network by default.** GlassBox only reads what agents already emit.
- **Private by default.** Everything stays on the user's machine. Tests use synthetic data only:
  never commit real transcripts, session ids, paths or keys, even in fixtures.
- **Tests open no windows.** UI tests render offscreen.
- Add a line to [CHANGELOG.md](CHANGELOG.md), under the top `## [x.y.z] - Unreleased` heading,
  for anything a user would notice.

## License

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).
Everyone taking part is expected to follow the [Code of Conduct](CODE_OF_CONDUCT.md).
