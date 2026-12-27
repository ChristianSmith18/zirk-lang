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

An attempt is one version of the program the agent ran or handed over. Record
the guide revision as the commit hash, or `-` without the guide. No runs have
been recorded yet.
