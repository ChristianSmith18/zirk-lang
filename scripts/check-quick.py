#!/usr/bin/env python3
"""Quick check of a change: stops at the first failure, before the full suite.

It checks the formatting, builds the compiler, tests the crates that changed
since BASE, and runs a sample of the valid corpus in debug and release. A change
to the runtime, the IR or the code generator also runs the sample with a
collection at every allocation. It never replaces the full suite, which runs
once for each group of changes: ./scripts/check-local.sh

Usage: ./scripts/check-quick.py [--part tests|programs] [BASE]   (default: develop)

--part runs only the tests of the crates, or only the sample programs, so that
both can run side by side.
"""

import argparse
import os
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORPUS = "crates/zirk-cli/tests/corpus/valid/"
STRESSED = {"zirk-runtime", "zirk-runtime-core", "zirk-ir", "zirk-codegen-llvm"}
# Too slow to run whole: only the modules that changed.
BY_MODULE = {"zirk-runtime"}
# A change to any of these also builds and runs the decorator demo programs.
EXPANDS = {"zirk-decorators", "zirk-interpreter", "zirk-ir", "zirk-sema"}
# Whose tests read what another crate produces.
READS = {"zirk-ir": "zirk-codegen-llvm", "zirk-sema": "zirk-lsp"}


def changed(base):
    fork = output("git", "merge-base", base, "HEAD")
    names = output("git", "diff", "--name-only", fork).splitlines()
    return names + output("git", "ls-files", "--others", "--exclude-standard").splitlines()


def output(*command):
    return subprocess.run(
        command, cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout.strip()


def step(name, *command, **env):
    start = time.monotonic()
    code = subprocess.run(command, cwd=ROOT, env={**os.environ, **env}).returncode
    print(f"[quick] {name}: {time.monotonic() - start:.0f} s", flush=True)
    if code:
        sys.exit(f"[quick] FAILED: {name}")


def test_crate(crate, files):
    command = ["cargo", "test", "-p", crate]
    if crate == "zirk-cli":
        # Its other tests are the sample below and the full suite.
        command += ["--lib", "--bins", "--test", "check"]
    elif crate in BY_MODULE:
        modules = {Path(name).stem for name in files if "/src/" in name}
        filters = sorted(f"{module}::" for module in modules - {"lib", "mod"})
        if filters:
            command += ["--lib", "--", *filters]
    step(f"tests of {crate}", *command)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__.split("\n\nUsage")[0],
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("--part", choices=["tests", "programs"], help="run only this part")
    parser.add_argument("base", nargs="?", default="develop", help="default: develop")
    options = parser.parse_args()
    files = changed(options.base)
    crates = {}
    for name in files:
        parts = name.split("/")
        if parts[0] == "crates" and (ROOT / "crates" / parts[1]).is_dir():
            crates.setdefault(parts[1], []).append(name)
    for producer, reader in READS.items():
        if producer in crates:
            crates.setdefault(reader, [])
    programs = [Path(name).stem for name in files if name.startswith(CORPUS)]
    print(f"[quick] crates to test: {', '.join(sorted(crates)) or 'none'}", flush=True)

    start = time.monotonic()
    step("format", "cargo", "fmt", "--all", "--check")
    step("build", "cargo", "build", "-p", "zirk-runtime", "-p", "zirk-cli")
    if options.part != "programs":
        for crate, names in sorted(crates.items()):
            test_crate(crate, names)
        if programs:
            # Each program runs in the browser too, or says why it cannot.
            step("corpus in the browser",
                 "cargo", "test", "-p", "zirk-browser", "--test", "corpus_parity")
        if EXPANDS & crates.keys():
            step("decorator programs, native and browser",
                 "cargo", "test", "-p", "zirk-browser", "--test", "decorator_parity")
    if options.part != "tests":
        sample = {"ZIRK_CORPUS_SAMPLE": ",".join(programs)}
        run = ["cargo", "test", "-p", "zirk-cli", "--test", "end_to_end", "--"]
        step("sample programs, debug and release", *run, "the_valid_corpus", **sample)
        if STRESSED & crates.keys():
            stress = {**sample, "ZIRK_GC_THRESHOLD": "1"}
            step("sample programs, collecting at every allocation",
                 *run, "the_valid_corpus_matches_in_release_builds", **stress)
    print(f"[quick] all passed in {time.monotonic() - start:.0f} s")


main()
