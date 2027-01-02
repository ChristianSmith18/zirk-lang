#!/usr/bin/env python3
"""Runs the valid programs of the corpus from inside a package.

Each program becomes a library with one function, which an application installs
as a `.zpkg`, is built with `--release` and runs. It has to print what the
program prints on its own. Every step that only packages have is exercised this
way with everything the corpus uses.

  ./scripts/check-corpus-packages.py ZIRK [--against OTHER_ZIRK] [--shared] [--jobs N] [NAME...]

ZIRK is a compiler with its runtime next to it. With `--against`, only what the
other compiler does better counts as a failure. With `--shared`, the library
also shares every type it declares.
"""

import argparse
import concurrent.futures
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

CORPUS = Path(__file__).resolve().parent.parent / "crates/zirk-cli/tests/corpus/valid"
LIBRARY = 'project { name: "lib"; version: "1.0.0"; type: package; root: "src/package.zrk"; }\n'
APPLICATION = (
    'project { name: "app"; version: "1.0.0"; type: application; entry: "src/main.zrk"; }\n'
    'dependencies { lib: { from: "path:../lib.zpkg"; version: "=1.0.0"; } }\n'
)
STEPS = [
    ("lib", ["package", "create", ".", "--output", "../lib.zpkg"]),
    ("app", ["install"]),
    ("app", ["build", "--release"]),
]


def as_library(source, shared):
    """The source with `main` as a public function, or None without a `main`."""
    if shared:
        source = re.sub(r"^(?=((final|abstract) )*(class|enum|contract|trait|type) )", "share ", source, flags=re.M)
    library, found = re.subn(r"^fn main\(\)", "share fn run_it()", source, flags=re.M)
    return re.sub(r"^main\(\);\s*$", "", library, flags=re.M) if found else None


def outcome(compiler, program, shared):
    """`ok`, `skipped`, or what went wrong."""
    expected = program.with_suffix(".out")
    library = as_library(program.read_text(), shared)
    if library is None or not expected.exists():
        return "skipped"
    with tempfile.TemporaryDirectory(prefix="zirk-corpus-package-") as folder:
        root = Path(folder)
        for path, text in {
            "lib/.zkinit": LIBRARY,
            "lib/src/package.zrk": library,
            "app/.zkinit": APPLICATION,
            "app/src/main.zrk": "import { run_it } from lib;\nrun_it();\n",
        }.items():
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_text(text)
        (root / "home").mkdir()
        run = dict(
            env={**os.environ, "HOME": str(root / "home")},
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=120,
        )
        try:
            for directory, arguments in STEPS:
                step = subprocess.run([compiler, *arguments], cwd=root / directory, **run)
                if step.returncode:
                    message = " ".join((step.stderr + step.stdout).decode(errors="replace").split())
                    return f"`zirk {' '.join(arguments[:2])}`: {message[:300]}"
            result = subprocess.run([root / "app/build/app"], cwd=root / "app", **run)
        except subprocess.TimeoutExpired:
            return "takes too long"
        return "ok" if result.stdout == expected.read_bytes() else "prints something else"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("zirk", type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--against", type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--shared", action="store_true")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("names", nargs="*")
    options = parser.parse_args()

    programs = [p for p in sorted(CORPUS.glob("*.zrk")) if not options.names or p.stem in options.names]
    with concurrent.futures.ThreadPoolExecutor(options.jobs) as pool:
        outcomes = list(pool.map(lambda program: outcome(options.zirk, program, options.shared), programs))
        failed = [(p, text) for p, text in zip(programs, outcomes) if text not in ("ok", "skipped")]
        if options.against:
            before = pool.map(lambda item: outcome(options.against, item[0], options.shared), failed)
            failed = [item for item, other in zip(failed, before) if other == "ok"]
    for program, text in failed:
        print(f"{program.stem}: {text}")
    print(f"{outcomes.count('ok')} ok, {outcomes.count('skipped')} skipped, {len(failed)} failed")
    return bool(failed) or not outcomes.count("ok")


if __name__ == "__main__":
    sys.exit(main())
