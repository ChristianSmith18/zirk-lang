# Contributing to Zirk

**Bug reports, questions and code are welcome. This page tells you how to get a change in, with no fine print.**

Zirk is in active development and has no stable version yet. Things move, and a change can break yours. Opening an issue or a pull request doesn't guarantee an answer or a merge.

Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).

## Pick your way in

| You want to | Do this |
|---|---|
| Report a bug | Open an [issue](https://github.com/ChristianSmith18/zirk-lang/issues) with the smallest program that shows it, what you expected, what happened, and your system |
| Fix a typo, an example or the handbook | Open a pull request |
| Fix a bug | Open a pull request with a test that fails without your fix |
| Add or change something in the language, the standard library or the `zirk` command | Open an issue first, so the idea is settled before you write the code |

Check the [feature status](https://github.com/ChristianSmith18/zirk-lang/blob/develop/docs/init/ZIRK_FEATURE_STATUS.md) before you report something as missing. It lists what works, what works in part and what doesn't exist yet.

## Build it

You need Rust, which installs the right version by itself from `rust-toolchain.toml`, and LLVM 20.1. On a Mac with Apple silicon and Homebrew:

```sh
brew install llvm@20 lld@20
export LLVM_SYS_201_PREFIX=/opt/homebrew/opt/llvm@20

git clone https://github.com/ChristianSmith18/zirk-lang
cd zirk-lang
git switch develop
cargo build -p zirk-cli -p zirk-runtime
./target/debug/zirk run demo/01-tipos-y-conversiones.zrk
```

For Linux and Windows, follow the [toolchain guide](docs/TOOLCHAIN.md). On Windows, the official LLVM installer does not work, and the guide says which one does.

## Find your way around

Your program goes through these stages, in this order. Each one is a crate in [`crates/`](crates/):

| Stage | Crate | What it does |
|---|---|---|
| 1 | `zirk-lexer` | Splits the text into tokens |
| 2 | `zirk-parser` | Turns tokens into a syntax tree, defined in `zirk-ast` |
| 3 | `zirk-sema` | Checks names, types and flow |
| 4 | `zirk-ir` | Translates the program to Zirk's own intermediate form |
| 5 | `zirk-codegen-llvm` | Produces native code with LLVM |
| 6 | `zirk-runtime` | Is linked into every program: memory, tasks, files and network |

Around them:

- `zirk-cli` is the `zirk` command, and `zirk-diagnostics` writes its errors.
- `zirk-format`, `zirk-lsp` and `zirk-dap` are the formatter, the language server and the debugger.
- `zirk-interpreter` and `zirk-browser` run Zirk in the playground.
- [`stdlib/std/`](https://github.com/ChristianSmith18/zirk-lang/tree/develop/stdlib/std) holds the standard library sources.

## Make the change

1. Branch from `develop`. That is also where your pull request goes.
2. Read what the [specification](docs/ZIRK_LANGUAGE_SPEC.md) says about the part you touch. If the code and the specification disagree, the specification wins.
3. If the specification doesn't say, ask in the issue. Don't fill the gap with a guess.
4. Keep the pull request to one thing.

A change to the language comes with:

- **A valid program and an invalid one.** They live in [`crates/zirk-cli/tests/corpus/`](crates/zirk-cli/tests/corpus/). A valid program sits next to a `.out` file with the output it must print. The error an invalid one must give is tested in [`check.rs`](https://github.com/ChristianSmith18/zirk-lang/blob/develop/crates/zirk-cli/tests/check.rs).
- **An error people can act on.** It says what is wrong, where, and why. It suggests a fix only when there is a clear one.
- **The documents that describe it.** Update the specification, the handbook and the feature status in the same pull request.

This is what an error looks like:

```text
error[E0401]: `nme` is not declared
  main.zrk:4:18
  |
4 | println("Hello, {nme}!");
  |                  ^^^
  |
  = cause: no variable, parameter or function with that name is in scope
```

Each code keeps its meaning. A published code is never reused for a different error.

If your change prints, logs or displays values, go through the [secret redaction checklist](https://github.com/ChristianSmith18/zirk-lang/blob/develop/docs/development/SECRET_REDACTION_CHECKLIST.md) so secrets stay out of the output.

## Test it

While you work, test the crate you are changing:

```sh
./scripts/artifacts.py run --keep "still working" -- cargo test -p zirk-sema
```

`artifacts.py` cleans up temporary files when the command ends. On Windows, run `cargo test` directly.

Before you open the pull request, run what CI runs:

```sh
cargo install --locked --version 0.20.2 cargo-deny   # only once
./scripts/check-local.sh
```

It also needs Node.js, and it takes a while. It checks dependencies, formatting, lints and the whole test suite. CI then repeats the work on Linux, Windows and macOS, because passing on your machine says nothing about the other systems.

To free the disk space that builds use, run `./scripts/clean.sh`. Add `--dry-run` to see the list first.

## Write the commit

Write commits in English and start with the kind of change and the part it touches:

```text
feat(lexer): recognize duration literals
fix(codegen): align values on 32-bit targets
docs(handbook): explain how clone works
```

Code, comments, errors and documents are in English too. Some older ones are still in Spanish.

## Bigger decisions

Some choices affect the whole project, such as how memory works or which LLVM version we use. Each one has a short [decision record](docs/decisions/README.md) with its reasons. Read the related one before you propose a change, and add one if your change makes a decision like that.

Large changes are planned with [OpenSpec](https://github.com/Fission-AI/OpenSpec) in [`openspec/changes/`](openspec/changes/).

## Your contribution and the license

Zirk uses the [Apache License 2.0 with the LLVM exception](LICENSE). Unless you say otherwise, what you contribute is under the same terms.
