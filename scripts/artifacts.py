#!/usr/bin/env python3
"""Run builds and tests without leaving residue behind.

  scripts/artifacts.py run [--keep REASON | --discard] -- cargo test -p zirk-sema
  scripts/artifacts.py status
  scripts/clean.sh [--dry-run]      # cleans every worktree of the repository

Runs never wait for each other. Each one gets a private temporary directory.

After success: temporary files are removed. A secondary worktree also loses its
target directory; the main worktree keeps its own until it exceeds
ZIRK_TARGET_LIMIT_GB (default 20). Use --keep when more runs will follow.

After failure: the cache is kept so the work can resume, and is recorded as
pending until a later run succeeds or it is cleaned. Use --discard when the
work will not continue.

Nothing in use by a live process is ever removed.

A target directory that is missing starts with the external libraries another
worktree compiled. See scripts/shared_libraries.py.
"""

import argparse
import fcntl
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import uuid
from contextlib import contextmanager
from pathlib import Path

import old_programs
import shared_libraries


def git(*args):
    return subprocess.run(
        ["git", *args], check=True, capture_output=True, text=True
    ).stdout


def worktrees():
    """Every worktree of this repository; git lists the main one first."""
    lines = git("worktree", "list", "--porcelain").splitlines()
    return [
        Path(line[len("worktree "):]).resolve()
        for line in lines
        if line.startswith("worktree ")
    ]


def state_dir():
    path = Path(git("rev-parse", "--git-common-dir").strip()).resolve()
    path = path / "zirk-artifacts"
    path.mkdir(exist_ok=True)
    return path


@contextmanager
def state_lock(state):
    """Held only while records change or a directory is set aside."""
    with open(state / "lock", "w") as handle:
        fcntl.flock(handle, fcntl.LOCK_EX)
        yield


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def started(pid):
    """Start time of a process, so that a reused pid is not mistaken for it."""
    result = subprocess.run(
        ["ps", "-o", "lstart=", "-p", str(pid)], capture_output=True, text=True
    )
    return result.stdout.strip()


def records(state):
    found = []
    for path in sorted(state.glob("run-*.json")):
        try:
            record = json.loads(path.read_text())
        except (OSError, ValueError):
            continue
        record["path"] = path
        record["live"] = (
            record["state"] == "running"
            and alive(record["pid"])
            and started(record["pid"]) == record["started"]
        )
        found.append(record)
    return found


def save(path, record):
    data = {k: v for k, v in record.items() if k not in ("path", "live")}
    partial = path.with_suffix(".tmp")
    partial.write_text(json.dumps(data, indent=2))
    partial.replace(path)


def used_by_process(directory):
    """True when a process runs from, writes to, or locks the directory."""
    listing = subprocess.run(
        ["ps", "-axww", "-o", "pid=,ppid=,command="],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    processes = {}
    for line in listing.splitlines():
        pid, parent, command = (line.split(None, 2) + [""])[:3]
        processes[int(pid)] = (int(parent), command)
    # This script and the shells that called it may name the directory too.
    pid = os.getpid()
    while pid in processes:
        pid = processes.pop(pid)[0]
    if any(f"{directory}/" in command for _, command in processes.values()):
        return True
    return being_built(directory)


def being_built(directory):
    """True when Cargo holds a lock of the directory."""
    locks = [str(p) for p in directory.glob("*/.cargo-lock")]
    locks += [str(p) for p in directory.glob("*/*/.cargo-lock")]
    if not locks:
        return False
    if not shutil.which("lsof"):
        return True
    return bool(
        subprocess.run(["lsof", "-t", *locks], capture_output=True, text=True).stdout
    )


def is_target(directory):
    return (
        directory.is_dir()
        and not directory.is_symlink()
        and (directory / "CACHEDIR.TAG").is_file()
    )


def mark_target(directory):
    """Cargo only tags directories it creates; tag an empty one made beforehand."""
    if directory.is_dir() and not any(directory.iterdir()):
        (directory / "CACHEDIR.TAG").write_text(
            "Signature: 8a477f597d28d172789f06886806bc55\n"
        )


def size(directory):
    result = subprocess.run(
        ["du", "-sk", str(directory)], capture_output=True, text=True
    )
    return int(result.stdout.split()[0]) * 1024 if result.stdout else 0


def human(count):
    return f"{count / 1e9:.1f} GB" if count >= 1e9 else f"{count / 1e6:.0f} MB"


def set_aside(state, directory):
    """Move out of the way at once, so that a new build never sees half of it."""
    try:
        directory.rename(state / f"trash-{uuid.uuid4().hex}")
    except FileNotFoundError:
        pass
    except OSError:  # another volume
        shutil.rmtree(directory, ignore_errors=True)


def empty_trash(state):
    for path in state.glob("trash-*"):
        shutil.rmtree(path, ignore_errors=True)


def say(message):
    print(f"[artifacts] {message}", file=sys.stderr, flush=True)


def libraries(action, *arguments):
    """The shared libraries only save time, so a problem with them stops nothing."""
    try:
        return action(*arguments)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        say(f"shared libraries: {error}")
        return 0


def current_target(worktree):
    value = os.environ.get("CARGO_TARGET_DIR")
    return (Path.cwd() / value).resolve() if value else worktree / "target"


def finish(state, record, path, code, args):
    """Apply the cleanup rules once the command has ended."""
    worktree, target = record["worktree"], Path(record["target"])
    failed = code != 0
    resume = failed and not args.discard
    keep_cache = resume or bool(args.keep)

    remove_target = False
    if not keep_cache and is_target(target):
        limit = float(os.environ.get("ZIRK_TARGET_LIMIT_GB", "20")) * 1e9
        in_main = target == worktrees()[0] / "target"
        remove_target = failed or not in_main or size(target) > limit

    with state_lock(state):
        others = [r for r in records(state) if r["path"] != path]
        busy = used_by_process(target) or any(
            r["live"] and r["target"] == str(target) for r in others
        )
        # A program that a test left running does not touch the libraries.
        if not failed and is_target(target) and not being_built(target):
            added = libraries(shared_libraries.collect, state, Path(worktree), target)
            if added:
                say(f"{added} external libraries kept for the other worktrees")
                libraries(shared_libraries.trim, state, size,
                          lambda store: set_aside(state, store))
        if keep_cache:
            record["state"] = "pending"
            record["reason"] = args.keep or f"failed with exit code {code}"
            save(path, record)
        else:
            path.unlink(missing_ok=True)
        if not resume:
            shutil.rmtree(record["tmp"], ignore_errors=True)
        if not busy and is_target(target):
            # The programs that tests build do not help to resume: each run
            # writes them again, and a suite leaves about 7 GB of them.
            set_aside(state, target if remove_target else target / "tmp")
            if not failed and not remove_target:
                try:
                    count, freed = old_programs.remove(target)
                except (OSError, ValueError) as error:
                    # Not worth failing a run that succeeded.
                    say(f"replaced programs kept: {error}")
                else:
                    if count:
                        say(f"removed {count} replaced programs, {freed / 1e9:.1f} GB")
        # This run replaces whatever the same worktree still had pending.
        for other in others:
            same = other["worktree"] == worktree and other["target"] == str(target)
            if same and not other["live"]:
                shutil.rmtree(other["tmp"], ignore_errors=True)
                other["path"].unlink(missing_ok=True)
    empty_trash(state)

    if keep_cache:
        say(f"CACHE KEPT: {record['reason']}")
        say(f"  {target}")
        say("  You must clean it when this work ends. If the work will not")
        say("  continue, clean it now:")
        say(f"  cd '{worktree}' && ./scripts/clean.sh --here")
    elif busy:
        say(f"{target} is still in use; the last run to finish cleans it")
    elif remove_target:
        say(f"removed {target}")
    else:
        say("removed temporary files")

    left = [r for r in records(state) if not r["live"] and r["worktree"] != worktree]
    if left:
        say(f"{len(left)} run(s) in other worktrees left a cache: scripts/artifacts.py status")


def run(args):
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        sys.exit("artifacts.py run: missing command after --")
    worktree = Path(git("rev-parse", "--show-toplevel").strip()).resolve()
    state = state_dir()
    mark_target(current_target(worktree))
    # Tests create Unix sockets, whose paths are limited to 104 bytes, and the
    # default macOS temporary directory already takes half of that.
    tmp = tempfile.mkdtemp(prefix="zirk-run-", dir=os.path.realpath("/tmp"))
    path = state / f"run-{uuid.uuid4().hex}.json"
    record = {
        "state": "running",
        "pid": os.getpid(),
        "started": started(os.getpid()),
        "worktree": str(worktree),
        "target": str(current_target(worktree)),
        "tmp": tmp,
        "command": command,
        "reason": "",
        "at": time.strftime("%Y-%m-%d %H:%M"),
    }
    with state_lock(state):
        save(path, record)
        given = libraries(shared_libraries.provide, state, worktree, Path(record["target"]))
    if given:
        say(f"{given} external libraries taken from another worktree")

    child = None

    def forward(signum, _frame):
        if child and child.poll() is None:
            child.send_signal(signum)

    signal.signal(signal.SIGTERM, forward)
    signal.signal(signal.SIGHUP, forward)
    signal.signal(signal.SIGINT, lambda *_: None)  # the terminal signals the child
    try:
        # On macOS /tmp is a link. Programs get the directory through it, as a
        # person does, so a path that is compared before it is resolved fails
        # here and not at theirs.
        linked = f"/tmp/{os.path.basename(tmp)}"
        environment = {**os.environ, "TMPDIR": linked, "ZIRK_ARTIFACTS_RUN": "1"}
        child = subprocess.Popen(command, env=environment)
        code = child.wait()
    except OSError as error:
        say(str(error))
        code = 127
    code = 128 - code if code < 0 else code
    finish(state, record, path, code, args)
    return code


def abandoned_temporaries():
    """Leftovers of a plain `cargo test`: zirk-<name>-<pid>, with a dead pid."""
    for path in Path(tempfile.gettempdir()).glob("zirk-*"):
        pids = [int(n) for n in re.findall(r"(?<=-)\d{3,7}(?=-|$|\.)", path.name)]
        if pids and not any(map(alive, pids)) and path.lstat().st_uid == os.getuid():
            yield path


def clean(args):
    state = state_dir()
    here = Path(git("rev-parse", "--show-toplevel").strip()).resolve()
    verb = "would remove" if args.dry_run else "removed"
    freed = 0
    with state_lock(state):
        known = records(state)
        mine = [r for r in known if not args.here or r["worktree"] == str(here)]
        targets = {tree / "target" for tree in ([here] if args.here else worktrees())}
        targets |= {Path(r["target"]) for r in mine}
        busy = set()
        for target in sorted(targets):
            if not is_target(target):
                if target.exists():
                    say(f"not created by Cargo, left alone: {target}")
                continue
            live = any(r["live"] and r["target"] == str(target) for r in known)
            if live or used_by_process(target):
                busy.add(str(target))
                say(f"in use, skipped: {target}")
                continue
            count = size(target)
            freed += count
            say(f"{verb} {human(count)}  {target}")
            if not args.dry_run:
                set_aside(state, target)

        idle = [r for r in mine if not r["live"] and r["target"] not in busy]
        temporaries = [Path(r["tmp"]) for r in idle if Path(r["tmp"]).is_dir()]
        if not args.here:
            temporaries += abandoned_temporaries()
        for path in temporaries:
            freed += size(path)
            if args.dry_run:
                continue
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path, ignore_errors=True)
            else:
                path.unlink(missing_ok=True)
        if temporaries:
            say(f"{verb} {len(temporaries)} temporary item(s)")
        if not args.dry_run:
            for record in idle:
                record["path"].unlink(missing_ok=True)
    if not args.dry_run:
        empty_trash(state)
    say(f"{'would free' if args.dry_run else 'freed'} {human(freed)}")
    if busy:
        say("run it again when the work in progress ends")
    return 0


def status(_args):
    for record in records(state_dir()):
        label = record["state"]
        if label == "running" and not record["live"]:
            label = "interrupted"
        print(f"{label:<13}{record['at']}  {record['worktree']}")
        print(f"{'':<13}{' '.join(record['command'])}  {record['reason']}".rstrip())
    for tree in worktrees():
        if is_target(tree / "target"):
            print(f"{human(size(tree / 'target')):<13}{tree / 'target'}")
    for store in shared_libraries.stores(state_dir()):
        print(f"{human(size(store)):<13}{store}  (external libraries, shared)")
    return 0


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    commands = parser.add_subparsers(dest="action", required=True)
    run_parser = commands.add_parser("run", help="run a command, then clean up")
    choice = run_parser.add_mutually_exclusive_group()
    choice.add_argument("--keep", metavar="REASON", help="more runs will follow")
    choice.add_argument("--discard", action="store_true", help="clean even on failure")
    run_parser.add_argument("command", nargs=argparse.REMAINDER)
    clean_parser = commands.add_parser("clean", help="clean the whole repository")
    clean_parser.add_argument("--dry-run", action="store_true")
    clean_parser.add_argument("--here", action="store_true", help="only this worktree")
    commands.add_parser("status", help="show what is running or was left behind")
    args = parser.parse_args()
    return {"run": run, "clean": clean, "status": status}[args.action](args)


if __name__ == "__main__":
    sys.exit(main())
