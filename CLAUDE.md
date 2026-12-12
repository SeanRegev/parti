# Parti: notes for Claude

Parti: the AI studio app for architects. It is a Tauri 2 desktop app (non-programmers; Hebrew and English). It runs the
user's own Claude Code in stream-json mode and connects it to the architecture apps through
the `arch-apps` MCP server. Rust core in `src-tauri/`, plain HTML/JS screens in `ui/`.

## Rules for working here
- **Branches:** `main` = release. `dev` = working branch. All work branches from `dev`, PRs
  target `dev`. Never push to `main` without being asked.
- **One focused PR per session.** Stack PRs when one builds on another, and say the merge
  order in the PR description.
- **Tests:** GitHub Actions CI is manual-only for now (`workflow_dispatch`; account billing blocks
  automatic runs), so local Windows tests are the gate. When it runs it covers macOS and Windows
  and fails below 90% line coverage of the Rust core
  (`src-tauri/src/main.rs` glue is excluded). New code comes with tests. Run locally from
  `src-tauri/`: `cargo test --features fakes`, `cargo fmt --all --check`, `cargo clippy --all-targets --features fakes -- -D warnings`.
- **Users never see programmer words.** No terminal, port, JSON, Python or path the user must
  type. Say version, option, approval, put aside, go back, undo. Errors are short and plain.
- **Hebrew works everywhere:** chat messages and labels use `dir="auto"`; Hebrew file names work.
- **The app only starts the user's own `claude`.** It never asks for the Claude login and never
  calls Anthropic's API. Its sessions get the `arch-apps` connection only (`--strict-mcp-config`),
  with no shell and no screen control. The user's own Claude settings files are never edited;
  app settings go through `--settings <file>`.
- **A status light is green only after a real round-trip to the app succeeds.**
- **Test stand-in:** `src-tauri/src/bin/fake_claude.rs` speaks stream-json; point `ARCHAPP_CLAUDE`
  at it in tests. Never test against the real `claude` in CI.
