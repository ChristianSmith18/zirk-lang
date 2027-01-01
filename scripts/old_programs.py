"""Removes from a target directory the programs that a later build replaced.

Cargo never removes what it built with other settings, and each program of this
repository carries the whole compiler. For every program and profile the newest
one stays, and so does any used in the last ZIRK_OLD_PROGRAM_HOURS (default 1).
Libraries stay, because others may have been built from them. A program that is
needed again is only linked again.
"""

import json
import os
import re
import shutil
import time
from collections import defaultdict

UNIT = re.compile(r"(.+)-([0-9a-f]{16})")
BUILT = re.compile(r".+?-([0-9a-f]{16})(\..*)?")
PROGRAM = re.compile(r"((?:test-|bin-|example-|bench-).+)\.json")


def replaced(profile, now):
    """The hashes of the programs of `target/<profile>` that can go."""
    files = defaultdict(list)
    for file in os.scandir(profile / "deps"):
        if match := BUILT.fullmatch(file.name):
            files[match[1]].append(file)
    versions = defaultdict(list)
    for unit in os.scandir(profile / ".fingerprint"):
        name = UNIT.fullmatch(unit.name)
        if not name or not files[name[2]]:
            continue
        for record in os.scandir(unit.path):
            if kind := PROGRAM.fullmatch(record.name):
                with open(record.path) as text:
                    settings = json.load(text).get("profile")
                states = [file.stat() for file in files[name[2]]]
                built = max(state.st_mtime for state in states)
                used = max(built, max(state.st_atime for state in states))
                versions[name[1], kind[1], settings].append((built, used, name[2], unit.path))
    limit = now - float(os.environ.get("ZIRK_OLD_PROGRAM_HOURS", "1")) * 3600
    for found in versions.values():
        for _, used, hash_of, unit in sorted(found)[:-1]:
            if used < limit:
                yield unit, [file.path for file in files[hash_of]]


def remove(target, now=None):
    """Removes them and returns how many there were and the bytes they had."""
    count = size = 0
    for name in ("debug", "release"):
        profile = target / name
        if not (profile / "deps").is_dir() or not (profile / ".fingerprint").is_dir():
            continue
        for unit, files in list(replaced(profile, now or time.time())):
            # Without its record Cargo builds it again, so the record goes first.
            shutil.rmtree(unit, ignore_errors=True)
            count += 1
            for file in files:
                try:
                    state = os.lstat(file)
                    if os.path.isdir(file):
                        shutil.rmtree(file, ignore_errors=True)
                    else:
                        os.unlink(file)
                    if state.st_nlink == 1:
                        size += state.st_blocks * 512
                except FileNotFoundError:
                    pass
    return count, size
