#!/usr/bin/env python3
"""Run every test of the workspace, several at once.

Usage: ./scripts/run-tests.py [--jobs N] [PACKAGE...]   (default: all of them)

LLVM does not tolerate concurrent use inside one process, so the tests of a
process still run one after the other. What runs at once are processes: each
test binary is divided into jobs, and each job is a process with some of its
tests. A test that fails next to others goes into ALONE, with the reason.

Nothing is retried and nothing is left out: the run fails unless every test
that the binaries list was run or is marked `#[ignore]`.

The number of jobs is --jobs, or RUST_TEST_THREADS, or a third of the
processors. How long each job took is kept in the target directory, to start
with the longest ones the next time.
"""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Tests that need the machine for themselves: "binary::test" and why.
ALONE = {}
# Each of these runs hundreds of programs, so it is divided too.
CORPUS = {
    "end_to_end::the_valid_corpus_compiles_and_produces_the_expected_output",
    "end_to_end::the_valid_corpus_matches_in_release_builds",
}
CORPUS_PARTS = 8
# Tests marked `#[ignore]` that the full run includes, and the processes that
# each one starts at once.
INCLUDED = {"end_to_end::only_the_known_demos_are_rooted_per_slot": 4}
# Tests in one process: those of these packages build and run whole programs.
HEAVY = {"zirk-cli", "zirk-browser"}
LIGHT_TESTS_PER_JOB = 25
RESULT = re.compile(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored", re.M)
TIME_LIMIT_S = 40 * 60
# With this many failures something common to all is broken: waiting for the
# rest only delays the news.
MOST_FAILURES = 10
TELL_EVERY_S = 30


class Job:
    def __init__(self, name, command, tests, cwd, env=None, weight=1):
        self.name, self.command, self.tests, self.cwd = name, command, tests, cwd
        self.env, self.weight = env or {}, weight
        self.seconds, self.problem, self.passed, self.ignored = 0, None, 0, 0


def binaries(packages):
    """Builds the tests. Returns (package, target, executable, package root)."""
    # `cargo test` builds neither the library that compiled programs link nor,
    # for other packages, the compiler that their tests run.
    needed = subprocess.run(["cargo", "build", "-p", "zirk-runtime", "-p", "zirk-cli"], cwd=ROOT)
    if needed.returncode:
        sys.exit(needed.returncode)
    choice = [word for name in packages for word in ("-p", name)] or ["--workspace"]
    build = subprocess.run(
        ["cargo", "test", *choice, "--no-run", "--message-format=json-render-diagnostics"],
        cwd=ROOT, stdout=subprocess.PIPE, text=True,
    )
    if build.returncode:
        sys.exit(build.returncode)
    found = []
    for line in build.stdout.splitlines():
        message = json.loads(line) if line.startswith("{") else {}
        if message.get("reason") != "compiler-artifact" or not message.get("executable"):
            continue
        if message["profile"]["test"]:
            root = Path(message["manifest_path"]).parent
            found.append((root.name, message["target"]["name"], message["executable"], root))
    return found


def listed(executable, root, *options):
    output = subprocess.run(
        [executable, "--list", "--format", "terse", *options],
        cwd=root, check=True, capture_output=True, text=True,
    ).stdout
    return [line[: -len(": test")] for line in output.splitlines() if line.endswith(": test")]


def plan(found):
    jobs, alone = [], []
    for package, target, executable, root in found:
        def job(tests, label, **options):
            command = [executable, "--exact", "--test-threads=1", *tests]
            return Job(f"{package} {target} {label}", command, tests, root, **options)

        tests = listed(executable, root)
        light = []
        for test in tests:
            name = f"{target}::{test}"
            if name in ALONE:
                alone.append(job([test], test))
            elif name in CORPUS:
                for part in range(CORPUS_PARTS):
                    env = {"ZIRK_CORPUS_PART": f"{part}/{CORPUS_PARTS}"}
                    jobs.append(job([test], f"{test} {part + 1}/{CORPUS_PARTS}", env=env))
            elif package in HEAVY and (root / "tests" / f"{target}.rs").is_file():
                jobs.append(job([test], test))
            else:
                light.append(test)
            if name in INCLUDED:
                extra = job([test], f"{test} (included)", weight=INCLUDED[name])
                extra.command.insert(1, "--ignored")
                jobs.append(extra)
        for start in range(0, len(light), LIGHT_TESTS_PER_JOB):
            some = light[start : start + LIGHT_TESTS_PER_JOB]
            jobs.append(job(some, some[0]))
    return jobs, alone


class Runner:
    def __init__(self, limit):
        self.limit, self.used, self.running = limit, 0, set()
        self.free = threading.Condition()
        self.stopped, self.failures = False, 0
        self.begin = self.told = time.monotonic()
        self.finished = 0

    def run(self, jobs):
        threads = []
        for job in jobs:
            weight = min(job.weight, self.limit)
            with self.free:
                self.free.wait_for(lambda: self.stopped or self.used + weight <= self.limit)
                if self.stopped:
                    break
                self.used += weight
            thread = threading.Thread(target=self.work, args=(job, weight))
            thread.start()
            threads.append(thread)
        for thread in threads:
            thread.join()

    def work(self, job, weight):
        try:
            self.start(job)
        except Exception as error:  # Never lose a job without saying so.
            job.problem = f"could not run it: {error}"
        finally:
            if job.problem:
                print(f"[tests] FAILED: {job.name}\n{job.problem}", flush=True)
            with self.free:
                self.used -= weight
                self.failures += bool(job.problem)
                self.finished += len(job.tests)
                now = time.monotonic()
                if now - self.told > TELL_EVERY_S:
                    self.told = now
                    print(f"[tests] {now - self.begin:.0f} s: {self.finished} tests done, "
                          f"{self.failures} failure(s)", flush=True)
                stop = self.failures == MOST_FAILURES
                self.free.notify_all()
            if stop:
                print(f"[tests] stopping after {MOST_FAILURES} failures", flush=True)
                self.stop()

    def start(self, job):
        begin = time.monotonic()
        env = {"ZIRK_TEST_STARTUP_SECONDS": "120", **os.environ,
               "CARGO_MANIFEST_DIR": str(job.cwd), **job.env}
        # A file and not a pipe: what a test leaves running could hold a pipe.
        with tempfile.TemporaryFile() as output:
            process = subprocess.Popen(
                job.command, cwd=job.cwd, env=env,
                stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT,
            )
            with self.free:
                self.running.add(process)
                if self.stopped:
                    process.terminate()
            try:
                code = process.wait(TIME_LIMIT_S)
            except subprocess.TimeoutExpired:
                process.kill()
                code = f"none: it took over {TIME_LIMIT_S // 60} minutes"
                process.wait()
            with self.free:
                self.running.discard(process)
            output.seek(0)
            text = output.read().decode(errors="replace")
        job.seconds = time.monotonic() - begin
        results = RESULT.findall(text)
        if results:
            job.passed, _, job.ignored = map(int, results[-1])
        if code != 0 or job.passed + job.ignored != len(job.tests):
            job.problem = f"{text}\nexit code {code}, {len(job.tests)} test(s) expected"

    def stop(self):
        with self.free:
            self.stopped = True
            for process in self.running:
                process.terminate()
            self.free.notify_all()


def documentation(packages):
    choice = [word for name in packages for word in ("-p", name)] or ["--workspace"]
    result = subprocess.run(
        ["cargo", "test", "--doc", *choice, "--", "--test-threads=1"],
        cwd=ROOT, stdout=subprocess.PIPE, text=True,
    )
    if result.returncode:
        print(result.stdout)
    passed = sum(int(found[0]) for found in RESULT.findall(result.stdout))
    return result.returncode, passed


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--jobs", type=int)
    parser.add_argument("packages", nargs="*")
    options = parser.parse_args()
    limit = options.jobs or int(os.environ.get("RUST_TEST_THREADS") or 0)
    limit = max(1, limit or (os.cpu_count() or 3) // 3)

    begin = time.monotonic()
    found = binaries(options.packages)
    jobs, alone = plan(found)
    print(f"[tests] built in {time.monotonic() - begin:.0f} s: {len(found)} binaries, "
          f"{len(jobs) + len(alone)} jobs, {limit} at once", flush=True)

    target = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target")
    record = target / "test-times.json"
    try:
        times = json.loads(record.read_text())
    except (OSError, ValueError):
        times = {}
    # The unknown ones go first: any of them can be the longest.
    jobs.sort(key=lambda job: (-job.weight, -times.get(job.name, 1e9)))

    runner = Runner(limit)
    start = time.monotonic()
    try:
        runner.run(jobs)
        together = time.monotonic() - start
        for job in alone:
            runner.run([job])
        alone_s = time.monotonic() - start - together
        if runner.stopped:
            sys.exit("[tests] FAILED: not every test ran")
        documentation_code, documented = documentation(options.packages)
    except KeyboardInterrupt:
        runner.stop()
        sys.exit("[tests] interrupted")

    every = jobs + alone
    times.update({job.name: round(job.seconds, 2) for job in every})
    record.write_text(json.dumps(times, indent=0))
    for job in sorted(every, key=lambda job: -job.seconds)[:15]:
        print(f"[tests] {job.seconds:6.1f} s  {job.name}")
    # A test divided into parts counts once.
    counted = {(tuple(job.command), job.name.rpartition(" ")[0] if "ZIRK_CORPUS_PART" in job.env
                else job.name): job for job in every}.values()
    passed = sum(job.passed for job in counted) + documented
    ignored = sum(job.ignored for job in counted)
    failed = [job for job in every if job.problem]
    print(f"[tests] {passed} passed, {ignored} ignored, {len(failed)} job(s) failed; "
          f"together {together:.0f} s, alone {alone_s:.0f} s, "
          f"in all {time.monotonic() - begin:.0f} s")
    for job in failed:
        print(f"[tests] FAILED: {job.name}")
    if documentation_code:
        print("[tests] FAILED: documentation tests")
    sys.exit(1 if failed or documentation_code else 0)


if __name__ == "__main__":
    main()
