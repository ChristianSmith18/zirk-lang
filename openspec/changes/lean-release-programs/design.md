## Context

Measured on 2027-01-01 on a Mac with an ARM processor, with ade41245 and `--release`:

| Program | Size | Without names |
| --- | --- | --- |
| Prints a text | 1,645,448 | 1,214,584 |
| Writes a small JSON | 1,650,456 | 1,214,640 |
| HTTP server with JSON | 9,890,264 | 7,984,040 |

What the first one carries and does not need: network, HTTP/2 and encryption, Unicode tables (about 120 KB) and the reader of debug information that Rust uses to print a backtrace.

## Decisions

- **One mechanism.** What is used is decided by the linker, from `main`, over the references between functions. A second analysis in the compiler would repeat it and could disagree. Each part that is kept without need is a reference to cut.
- **Hooks, as the processes already do.** A module sets its hook before its first resource exists, and the executor calls the hooks that are set. With none set it costs one load at the end of each task, less than looking at every table.
- **Names.** `--debug-info` keeps them, and so does a build without `--release`. In a release program, a backtrace of a defect of the runtime itself shows addresses.
- **Property names are normalized by the compiler**, which knows them, and not when they are read.
- **No loss of speed.** The runtime is not compiled for size: on 2026-12-29 that made texts 16 % slower.

## Risks

- A module that opens a resource without setting its hook would leave it open when its task ends. The tables are created by one function in each module, which sets it.
- A later change can name the network again. A test fixes the largest size of the smallest program.
