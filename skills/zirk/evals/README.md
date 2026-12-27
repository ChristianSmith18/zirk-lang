# Tasks for agents

Ten small tasks to measure whether an agent writes working Zirk. The test suite
checks that each reference solution passes and that an empty program fails; it
runs no agent.

## Layout

Each `NN-name/` holds:

- `task.md`: the statement to give the agent. Give nothing else from this
  directory: `check.json` and `solution/` reveal the answer.
- `check.json`: the acceptance check. `stdout` is the exact expected output,
  `stdin` the input if any, and `sourceContains` strings that must each appear
  in some source file.
- `solution/`: one program that passes, with `main.zrk` as entry.

A run passes when every `sourceContains` string is present and
`zirk run main.zrk`, with `stdin` as input and no terminal, exits 0 with exactly
`stdout` on standard output.

## Recording a manual run

Run each task in an empty directory outside this repository, once with the guide
installed and once without it. Add one row per task:

| Date | Model | Guide revision | Guide | Task | Attempts | Passed | Notes |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 2026-12-27 | Claude Sonnet 5.6 | 25b6eaf0 | yes | 01-averages | 1 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | 25b6eaf0 | yes | 02-word-count | 1 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | 25b6eaf0 | yes | 03-shapes | 1 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | 25b6eaf0 | yes | 04-lookup | 1 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | 25b6eaf0 | yes | 05-parse-input | 1 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | 25b6eaf0 | yes | 06-traffic-light | 1 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | 25b6eaf0 | yes | 07-withdrawals | 2 | yes | First version met a compiler defect: `throws` with an own exception in a method |
| 2026-12-27 | Claude Sonnet 5.6 | 25b6eaf0 | yes | 08-bounded-squares | 1 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | 25b6eaf0 | yes | 09-two-files | 1 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | 25b6eaf0 | yes | 10-configuration | 1 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | - | no | 01-averages | 9 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | - | no | 02-word-count | 4 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | - | no | 03-shapes | 9 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | - | no | 04-lookup | 5 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | - | no | 05-parse-input | 3 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | - | no | 06-traffic-light | 4 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | - | no | 07-withdrawals | 19 | yes | Same defect, and a compiler panic when the exception lacks a method |
| 2026-12-27 | Claude Sonnet 5.6 | - | no | 08-bounded-squares | 14 | no | Right output, two tasks at a time, but written without `Concurrent.each`, which the check requires and the statement does not mention |
| 2026-12-27 | Claude Sonnet 5.6 | - | no | 09-two-files | 6 | yes |  |
| 2026-12-27 | Claude Sonnet 5.6 | - | no | 10-configuration | 6 | yes |  |

An attempt is one version of the program the agent ran or handed over. Record
the guide revision as the commit hash, or `-` without the guide.

### Reading the 2026-12-27 runs

| | With the guide | Without it |
| --- | --- | --- |
| Passed the check | 10 of 10 | 9 of 10 |
| Right output | 10 of 10 | 10 of 10 |
| Versions run, all tasks | 11 | 79 |
| Solved with the first version | 9 of 10 | 0 of 10 |
| Agent time, all tasks | 93 s | 436 s |

- Without the guide, 8 of 10 agents wrote `fn main` without calling it at least
  once. The program then prints nothing and exits 0, with no message.
- One run per cell, one model, small tasks: the size of the difference is
  indicative. It says nothing about larger programs.
- The agents were told to read the guide, so the runs do not show whether an
  agent finds it by itself. They ran under an agent harness that also loaded
  this repository's `AGENTS.md`, in both conditions. Their commands were checked
  afterwards: none read files outside the task's directory.
- The agents without the guide still had `zirk --help`, `zirk api`, and the
  compiler's messages.
