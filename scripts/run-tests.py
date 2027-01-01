#!/usr/bin/env python3
"""Run every test of the workspace, several at once.

Usage: ./scripts/run-tests.py [--jobs N] [PACKAGE...]   (default: all of them)

LLVM does not tolerate concurrent use inside one process, so the tests of a
process still run one after the other. What runs at once are processes: each
test binary is divided into jobs, and each job is a process with some of its
tests. A test that fails next to others goes into ALONE, with the reason.

Nothing is retried and nothing is left out: the run fails unless every test
that the binaries list was run or is marked `#[ignore]`.

How many jobs run at once follows the machine: one for each processor, as long
as each one has JOB_MEMORY_GB of free memory. While the system is short of
memory, fewer start. --jobs, or RUST_TEST_THREADS, sets another number.

How long each job took is kept in the Git directory, which every worktree
shares, to start with the longest ones the next time.
"""

import argparse
import json
import os
import re
import signal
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
CORPUS_PARTS = 36
# Tests marked `#[ignore]` that the full run includes, and the processes that
# each one starts at once.
INCLUDED = {"end_to_end::only_the_known_demos_are_rooted_per_slot": 4}
# Tests in one process: those of these packages build and run whole programs.
HEAVY = {"zirk-cli", "zirk-browser", "zirk-fuzz"}
LIGHT_TESTS_PER_JOB = 3
RESULT = re.compile(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored", re.M)
TIME_LIMIT_S = 40 * 60
# With this many failures something common to all is broken: waiting for the
# rest only delays the news.
MOST_FAILURES = 10
TELL_EVERY_S = 30
JOB_MEMORY_GB = 1


def output(*command):
    return subprocess.run(command, capture_output=True, text=True).stdout


def free_memory_gb():
    """Memory that programs can take now. None where it cannot be told."""
    try:
        if sys.platform == "darwin":
            text = output("vm_stat")
            page = int(re.search(r"page size of (\d+)", text)[1])
            free = re.findall(r"Pages (?:free|inactive|speculative|purgeable):\s+(\d+)", text)
            return sum(map(int, free)) * page / 1e9
        return int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]) / 1e6
    except (OSError, TypeError):
        return None


def short_of_memory():
    if sys.platform == "darwin":
        return output("sysctl", "-n", "kern.memorystatus_vm_pressure_level").strip() not in ("1", "")
    free = free_memory_gb()
    return free is not None and free < 2 * JOB_MEMORY_GB


def jobs_for_this_machine():
    if hasattr(os, "sched_getaffinity"):
        processors = len(os.sched_getaffinity(0))
    else:
        processors = os.cpu_count() or 1
    free = free_memory_gb()
    room = processors if free is None else int(free / JOB_MEMORY_GB)
    return max(1, min(processors, room))


def end(process):
    """Ends a job and the programs it started."""
    if os.name == "nt":
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)], capture_output=True)
        return
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        process.kill()


def interrupted(*_):
    raise KeyboardInterrupt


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

    def follow_memory(self, most):
        """Halves the jobs while memory is short, and gives them back after."""
        while not self.stopped:
            time.sleep(2)
            short = short_of_memory()
            with self.free:
                before = self.limit
                self.limit = max(1, self.limit // 2) if short else min(most, self.limit + 1)
                self.free.notify_all()
            if short and self.limit != before:
                print(f"[tests] memory is short: {self.limit} jobs at once", flush=True)

    def run(self, jobs):
        threads = []
        for job in jobs:
            weight = job.weight
            with self.free:
                # One that weighs more than the limit runs with nothing else.
                self.free.wait_for(
                    lambda: self.stopped or not self.used or self.used + weight <= self.limit
                )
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
                start_new_session=True,  # So that what it starts can be ended with it.
            )
            with self.free:
                self.running.add(process)
                if self.stopped:
                    end(process)
            try:
                code = process.wait(TIME_LIMIT_S)
            except subprocess.TimeoutExpired:
                end(process)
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
                end(process)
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
    limit = limit if limit > 0 else jobs_for_this_machine()

    for name in ("SIGTERM", "SIGHUP"):
        if hasattr(signal, name):
            signal.signal(getattr(signal, name), interrupted)
    # The tests spend their time in the compiler, compiling programs: optimized,
    # it saves far more than the minute it takes to build. Its checks stay on.
    os.environ.setdefault("CARGO_PROFILE_DEV_OPT_LEVEL", "1")
    begin = time.monotonic()
    found = binaries(options.packages)
    jobs, alone = plan(found)
    print(f"[tests] built in {time.monotonic() - begin:.0f} s: {len(found)} binaries, "
          f"{len(jobs) + len(alone)} jobs, {limit} at once", flush=True)

    record = ROOT / output("git", "rev-parse", "--git-common-dir").strip() / "test-times.json"
    try:
        times = json.loads(record.read_text())
    except (OSError, ValueError):
        times = {}
    # The unknown ones go first: any of them can be the longest.
    jobs.sort(key=lambda job: (-job.weight, -times.get(job.name, 1e9)))

    runner = Runner(limit)
    threading.Thread(target=runner.follow_memory, args=(limit,), daemon=True).start()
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
    fresh = record.with_name(f"{record.name}.{os.getpid()}")
    fresh.write_text(json.dumps(times, indent=0))
    fresh.replace(record)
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
    try:
        main()
    except KeyboardInterrupt:
        sys.exit("[tests] interrupted")
