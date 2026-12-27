Builds, tests, and compiled programs run through the shared turn script. Every implementation task includes a test that fails without the change.

## 1. Queries from the terminal (wave A)

- [x] 1.1 Convert between diagnostic positions and query positions in one place; verify accented letters, emoji, tabs, CRLF, end of line, and positions beyond the file.
- [x] 1.2 Deliver `zirk info` with readable and JSON output and `--references`; verify local, imported, member, and standard-library symbols, a file with errors, white space, and malformed positions.
- [x] 1.3 Verify that `zirk info` and the language server give the same type and definition for the same symbols.
- [x] 1.4 Deliver `zirk api` for files, projects, and standard-library packages with full signatures; verify order, private declarations, one named declaration, and an unknown target.
- [x] 1.5 Document both commands and their JSON fields in the CLI reference and help; verify that the documented examples match real output.
- [x] 1.6 Say so when a name at the position is one the compiler does not index, instead of reporting no symbol, and mark compiler-provided declarations in `zirk api` whose members are not listed; verify both in readable and JSON form.
- [x] 1.7 (wave B, needs the checker) Index constructor calls, static method calls, and enum variant constructions, so that `zirk info` and the language server resolve them; verify each form in both.
- [x] 1.8 (wave B, needs the checker) Find why the declaration of a file-level variable is only found through the reference to itself that the index records, then stop recording it; verify that `zirk info` and the language server still resolve declarations at file level and inside functions. Also list, in find-references on a class, the calls that reach a written constructor.

## 2. Guide for agents (wave A)

- [x] 2.1 Write the main page and references under `skills/zirk/`; verify every claim against the compiler and that the main page stays under 4,000 words.
- [x] 2.2 Test every marked program, rejected example, and output in the guide; verify that changing one expected output or code fails the test with its location.
- [x] 2.3 Add a set of about ten small tasks with acceptance checks; verify that a reference solution passes each check and an empty one fails.
- [x] 2.4 Measure agent runs with and without the guide, after the owner accepts the token cost; record model, attempts, and results. (20 runs on 2026-12-27, recorded in `skills/zirk/evals/README.md`.)

## 3. Differential testing (wave A)

- [x] 3.1 Generate typed, bounded programs from a seed; verify equal text for equal seeds and that a fixed set of seeds is accepted by the checker.
- [x] 3.2 Run a program in the interpreter, default build, and release build under time, memory, and output limits; verify with programs that loop, allocate without end, print without end, and crash.
- [x] 3.3 Compare outcomes and summarize a campaign; verify each kind of finding with a prepared case.
- [x] 3.4 Reduce findings; verify that a prepared large failure becomes smaller and keeps its kind.
- [x] 3.5 Plant faults in the intermediate form; verify that detected and undetected faults are listed and that arithmetic, comparison, and branch faults are detected.
- [x] 3.6 Run a first bounded campaign and hand reduced findings to the compiler work; verify that each report reproduces from its seed. (300 programs: 299 agree in the three engines; seed 5075 at size 60 is refused by the checker.)

## 4. Applicable diagnostics (wave B, after the diagnostics and checker work is integrated)

- [ ] 4.1 Add span ends and edits to structured diagnostics; verify that existing fields are unchanged and that each safe edit removes its diagnostic.
- [ ] 4.2 Move the language server's quick fixes to the shared source; verify that both report the same edits.
- [ ] 4.3 Deliver `zirk explain` and generate the code reference from it; verify that a code without an entry fails the suite and that every example gives its code.

## 5. Limited runs (wave B, after requester-bound consent is verified in full)

- [ ] 5.1 Deliver `zirk run --only`; verify approved but unlisted, listed but unapproved, dependency requesters, and that nothing is saved.
- [ ] 5.2 Write denials as structured records; verify separation from program output and absence of secret values.

## 6. Package comparison (wave B, after native-code inspection is integrated)

- [ ] 6.1 Deliver `zirk package compare`; verify API, capability, native, and `unsafe` changes, an internal change, and an input that cannot be compared.

## 7. Designs for the owner's decision (wave C)

- [ ] 7.1 Write the design of checked conditions with examples in both candidate forms; verify by the owner's recorded decision, then add requirements.
- [ ] 7.2 Write the design of effect limits; verify by the owner's recorded decision, then add requirements.
- [ ] 7.3 After waves A and B, write the design of functions as agent tools; verify by the owner's recorded decision.
- [ ] 7.4 After waves A and B, write the design of record and replay; verify by the owner's recorded decision.

## 8. Consolidation

- [ ] 8.1 Update the feature status, roadmap, and handbook for what was delivered; verify that each changed row names a passing test.
- [ ] 8.2 Run the full local suite once in its reserved turn; verify that it passes.
- [ ] 8.3 After the documentation is committed and publication is authorized, run `./scripts/sync-website-content.sh` with a reviewed `--audit-date`, review the `zirk-lang-site` status catalog and diff, and validate both repositories; verify that both revisions are recorded.
- [ ] 8.4 Remove the worktree, branch, and build artifacts of this change; verify with `git worktree list` and `./scripts/artifacts.py status`.
