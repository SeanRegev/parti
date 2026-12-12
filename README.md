# Parti

Parti: the AI studio app for architects. Repository: https://github.com/SeanRegev/parti

It runs the user's own Claude Code and connects it to
the architecture apps (AutoCAD, Rhino, Revit, Illustrator, InDesign, Photoshop) through
the `arch-apps` connection.

- Built with Tauri 2: Rust core in `src-tauri/`, plain HTML and JavaScript screens in `ui/`.
- Runs on macOS and Windows. GitHub Actions is manual-only for now (account billing blocks
  runs); the local Windows tests are the gate.
- The app never asks for the Claude login and never calls Anthropic's API directly.

## Develop

```
cd src-tauri
cargo test --features fakes
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo llvm-cov --all-targets --features fakes --ignore-filename-regex "main\.rs" --fail-under-lines 90
```

Test stand-in for Claude: `src-tauri/src/bin/fake_claude.rs` (set `ARCHAPP_CLAUDE` to its
path in tests).
