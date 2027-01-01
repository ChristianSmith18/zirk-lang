"""The external libraries of a build, kept once for every worktree.

A worktree that starts without a target directory would compile the same few
hundred libraries again, and they change only with Cargo.lock, the toolchain or
the profiles. So what a successful build made of them is kept in one store for
each combination of those, and a target directory that lacks it starts from it.

On a file system that clones files (APFS, Btrfs, XFS) the copies take no space
and no time. Cargo still checks every one of them and compiles again any that
does not fit, so a stale store costs time and never a wrong result.

Two builds of a library do not fit each other's dependents, even under the same
name, and Cargo does not notice. So a store holds libraries of one origin: only
a target directory whose libraries are those of the store adds to it.

The crates of this repository, vendored ones included, are never kept. The stores together stay under
ZIRK_LIBRARIES_LIMIT_GB (default 4; 0 turns this off): the ones unused for
longest go first.
"""

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import uuid
from pathlib import Path

PROFILE = "debug"  # Release builds are rare, and theirs are several times larger.
PARTS = ("deps", "build", ".fingerprint")
COMPILED = {".rlib", ".rmeta", ".dylib", ".so", ".dll"}
UNIT = re.compile(r"^(?P<name>.+)-(?P<hash>[0-9a-f]{16})(\..*)?$")


def limit():
    return float(os.environ.get("ZIRK_LIBRARIES_LIMIT_GB", "4")) * 1e9


def stores(state):
    return [path for path in state.glob("libraries-*") if path.is_dir()]


def store_of(state, worktree):
    """The store for the lock file, the toolchain and the profiles in use."""
    manifest = (worktree / "Cargo.toml").read_text()
    profiles = re.findall(r"^\[profile\..*?(?=^\[(?!profile\.)|\Z)", manifest, re.M | re.S)
    rustc = subprocess.run(
        ["rustc", "-vV"], cwd=worktree, check=True, capture_output=True, text=True
    ).stdout
    key = hashlib.sha256((worktree / "Cargo.lock").read_bytes())
    # The first word changes when the older stores must not be used any more.
    key.update("\0".join(["one origin", rustc, *profiles]).encode())
    return state / f"libraries-{key.hexdigest()[:16]}"


def own_names(worktree):
    """Crates of this repository, as they appear in the names of files."""
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=worktree, check=True, capture_output=True, text=True,
    ).stdout
    # Cargo takes their sources as changed in every worktree.
    names = {path.parent.name for path in worktree.glob("vendor/*/Cargo.toml")}
    for package in json.loads(metadata)["packages"]:
        names |= {package["name"], *(target["name"] for target in package["targets"])}
    return names | {name.replace("-", "_") for name in names}


def clone(paths, directory):
    """Copies with their times, which Cargo compares; no data where it can."""
    flags = ["-cRp"] if sys.platform == "darwin" else ["-Rp", "--reflink=auto"]
    for start in range(0, len(paths), 500):
        subprocess.run(["cp", *flags, *map(str, paths[start:start + 500]), f"{directory}/"],
                       check=True)


def provide(state, worktree, target):
    """Gives a target directory without a build the libraries. Returns how many."""
    if limit() <= 0 or (target / PROFILE).exists():
        return 0
    store = store_of(state, worktree)
    if not (store / ".fingerprint").is_dir():
        return 0
    # Put in place at once, so that no build sees half of it.
    partial = target / f"libraries-{uuid.uuid4().hex}"
    partial.mkdir(parents=True)
    # Cargo only tags the directories it creates, and no tag means no cleanup.
    (target / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n")
    try:
        clone([store / part for part in PARTS], partial)
        os.utime(store)  # When it was last used.
        partial.rename(target / PROFILE)
    except OSError:  # Another run was faster.
        return 0
    finally:
        shutil.rmtree(partial, ignore_errors=True)
    return sum(1 for _ in (store / ".fingerprint").iterdir())


def same_origin(store, built):
    """Whether the compiled libraries that both have are the same files."""
    for kept in (store / "deps").iterdir():
        other = built / "deps" / kept.name
        if kept.suffix in COMPILED and other.exists():
            ours, theirs = kept.stat(), other.stat()
            if (ours.st_mtime_ns, ours.st_size) != (theirs.st_mtime_ns, theirs.st_size):
                return False
    return True


def collect(state, worktree, target):
    """Adds the libraries the store lacks, after a successful build."""
    built = target / PROFILE
    if limit() <= 0 or not (built / ".fingerprint").is_dir():
        return 0
    store = store_of(state, worktree)
    known = store / ".fingerprint"
    have = {path.name for path in known.iterdir()} if known.is_dir() else set()
    own = own_names(worktree)
    new = set()
    for path in (built / ".fingerprint").iterdir():
        match = UNIT.match(path.name)
        if match and match["name"] not in own and path.name not in have:
            new.add(match["hash"])
    if not new or (have and not same_origin(store, built)):
        return 0
    # The fingerprints go last: without one, Cargo takes no notice of a file.
    for part in PARTS:
        (store / part).mkdir(parents=True, exist_ok=True)
        clone([path for path in (built / part).iterdir()
               if (match := UNIT.match(path.name)) and match["hash"] in new
               and not (store / part / path.name).exists()], store / part)
    os.utime(store)
    return len(new)


def trim(state, size, remove):
    """Removes the stores unused for longest until the rest fit."""
    total = 0
    for store in sorted(stores(state), key=lambda path: -path.stat().st_mtime):
        total += size(store)
        if total > limit():
            remove(store)
