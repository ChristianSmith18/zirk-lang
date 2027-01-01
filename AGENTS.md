# Zirk — rules for agents

## Commits

- **Never** add `Co-Authored-By`, `Generated with`, or any other trailer or
  agent/tool co-author to commit messages. Commits carry only the repo
  author's message.
- Message style: English, prefixes like `docs(scope):`, or short descriptions
  of the change (see `git log` for examples).

## Verification

- Tests: `./scripts/artifacts.py run -- cargo test -p <crate>` (zirk-lexer, zirk-parser, zirk-sema,
  zirk-ir, zirk-cli).
- Test in two stages. For each change: `./scripts/artifacts.py run --
  ./scripts/check-quick.py [BASE]`, which stops at the first failure. For each
  group of changes, and always before calling it done: the full suite
  (`./scripts/check-local.sh`). The quick stage never replaces it.
- `./scripts/run-tests.py [PACKAGE...]` runs the tests as the full suite does:
  several processes at once, as many as the processors and the free memory
  allow. Do not fix a number. A test that fails only next to others is corrected;
  if it has to run alone, it goes into `ALONE` in that script, with the reason.
- VS Code extension: after editing `editors/vscode/*`, copy to
  `~/.devin/extensions/christiansmith.zirk-lang-0.4.2/` and validate the
  JSON/JS.
- Docs sync to the website: `./scripts/sync-website-content.sh` (requires
  committed docs and a clean `../zirk-lang-site` repo; use `--audit-date
  YYYY-MM-DD` if project-status changed).

## Build artifact cleanup

- Run every build and test through the runner, never plain `cargo`:
  `./scripts/artifacts.py run -- cargo test -p <crate>`. It cleans up when the
  command ends. Runs do not wait for each other, so parallel work is fine.
- **Success:** temporary files are removed. A secondary worktree also loses its
  `target/`; the main worktree keeps its own up to 20 GB. A kept `target/` loses
  the programs that a later build replaced and nobody used for an hour. If more
  runs will follow in the same task, add `--keep "<reason>"`.
- The external libraries of a successful build are kept once for every worktree,
  in the Git directory, up to 4 GB; a missing `target/` starts from them. The
  oldest go by themselves. `ZIRK_LIBRARIES_LIMIT_GB=0` turns this off.
- **Failure, and you will continue:** the cache is kept so you can resume, without
  the programs that the tests built (`target/tmp`). You
  now own that cleanup: do not report the task as finished until a final `run`
  without `--keep` succeeds or you run `./scripts/clean.sh --here`.
- **Failure, and the cache is useless or the work stops:** clean everything, with
  `run --discard` or `./scripts/clean.sh --here`.
- `./scripts/clean.sh` cleans every worktree of the repository. A person can run
  it at any time, for example when an agent runs out of quota. It skips anything
  a live process is using; `--dry-run` only lists. `./scripts/artifacts.py
  status` shows what is running, pending, or interrupted.
- Do not run the global clean while another agent has pending work it will
  resume. Never interrupt another task to clean.
- Never delete source files, uncommitted work, Git metadata, toolchains, release
  packages, or a whole worktree as build cleanup, and never use
  `git clean -fdx`. Retiring an integrated branch follows the next section.
- Report what was cleaned and any cache you left, with the reason.

## Branches and worktrees

- Whoever integrates a branch removes its worktree and the branch right then.
- First check that every commit is in the target branch
  (`git log <target>..<branch>` prints nothing), that the worktree has no
  uncommitted or untracked files, and that no process is using it.
- Use `git worktree remove` and `git branch -d`, never `--force` or `-D`. If
  either refuses, stop and report it. Report the last commit of each branch
  you remove.
- Keep a branch whose work is paused, and write down why it is paused and what
  it waits for, in its OpenSpec change or in the project notes.
