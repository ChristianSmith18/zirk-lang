# Zirk — rules for agents

## Commits

- **Never** add `Co-Authored-By`, `Generated with`, or any other trailer or
  agent/tool co-author to commit messages. Commits carry only the repo
  author's message.
- Message style: English, prefixes like `docs(scope):`, or short descriptions
  of the change (see `git log` for examples).

## Verification

- Tests: `cargo test -p <crate>` (zirk-lexer, zirk-parser, zirk-sema,
  zirk-ir, zirk-cli).
- VS Code extension: after editing `editors/vscode/*`, copy to
  `~/.devin/extensions/christiansmith.zirk-lang-0.4.2/` and validate the
  JSON/JS.
- Docs sync to the website: `./scripts/sync-website-content.sh` (requires
  committed docs and a clean `../zirk-lang-site` repo; use `--audit-date
  YYYY-MM-DD` if project-status changed).

## Build artifact cleanup

- After builds and their relevant tests have finished, remove regenerable build
  artifacts created or reused by the task. This is required before reporting
  completion: parallel worktrees and cross-target builds can consume hundreds
  of gigabytes.
- Clean each task-owned Cargo target directory, including custom
  `CARGO_TARGET_DIR` paths, using `cargo clean --target-dir <verified-path>`.
  Remove task-generated temporary test/build output after preserving any
  requested deliverables and recording the validation results.
- Confirm that no build, test, server, or other agent is using a directory
  before cleaning it. Coordinate shared target directories; never interrupt
  another task or remove artifacts while it is still running.
- Preserve source files, uncommitted work, Git metadata, installed toolchains,
  and requested release packages. Do not delete an entire worktree or use
  `git clean -fdx` as a substitute for scoped artifact cleanup.
- Report what was cleaned and any artifacts temporarily retained because they
  are still in use; clean those once their dependent work has finished.
