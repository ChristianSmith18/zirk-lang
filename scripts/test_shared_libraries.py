#!/usr/bin/env python3
"""Checks scripts/shared_libraries.py with a made-up workspace; builds nothing big."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import shared_libraries as libraries  # noqa: E402

LIBRARY, OTHER, OWN = "serde-0123456789abcdef", "log-00000000000000aa", "mine-fedcba9876543210"


def unit(target, name):
    built = target / "debug"
    hash_of = name.rpartition("-")[2]
    crate = name.rpartition("-")[0]
    for part in libraries.PARTS:
        (built / part).mkdir(parents=True, exist_ok=True)
    (built / ".fingerprint" / name).mkdir()
    (built / ".fingerprint" / name / "invoked.timestamp").write_text("x")
    (built / "deps" / f"lib{crate}-{hash_of}.rlib").write_text(name)
    (built / "deps" / f"{crate}-{hash_of}.d").write_text(name)


class SharedLibraries(unittest.TestCase):
    def setUp(self):
        on = mock.patch.dict(os.environ, ZIRK_LIBRARIES_LIMIT_GB="4")
        on.start()
        self.addCleanup(on.stop)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.state = self.root / "state"
        self.state.mkdir()
        self.tree = self.root / "a tree"  # The path of this repository has a space.
        (self.tree / "src").mkdir(parents=True)
        (self.tree / "src" / "lib.rs").write_text("")
        self.manifest('opt-level = 1')
        (self.tree / "Cargo.lock").write_text("version = 4\n")
        self.target = self.tree / "target"

    def manifest(self, profile):
        (self.tree / "Cargo.toml").write_text(
            f'[package]\nname = "mine"\nversion = "0.0.0"\nedition = "2024"\n'
            f"[profile.dev]\n{profile}\n[features]\n")

    def collect(self, target=None):
        return libraries.collect(self.state, self.tree, target or self.target)

    def provide(self, target):
        return libraries.provide(self.state, self.tree, target)

    def test_only_the_external_libraries_reach_another_target(self):
        unit(self.target, LIBRARY)
        unit(self.target, OWN)
        self.assertEqual(self.collect(), 1)
        self.assertEqual(self.collect(), 0)
        other = self.root / "other target"
        self.assertEqual(self.provide(other), 1)
        files = {path.name for path in (other / "debug").rglob("*")}
        self.assertIn("libserde-0123456789abcdef.rlib", files)
        self.assertFalse([name for name in files if "mine" in name])
        # Without the tag nothing would ever remove this directory.
        self.assertTrue((other / "CACHEDIR.TAG").is_file())
        self.assertEqual(sorted(path.name for path in other.iterdir()), ["CACHEDIR.TAG", "debug"])

    def test_times_are_kept(self):
        unit(self.target, LIBRARY)
        stamp = self.target / "debug" / ".fingerprint" / LIBRARY / "invoked.timestamp"
        os.utime(stamp, (1000, 1000))
        self.collect()
        other = self.root / "other"
        self.provide(other)
        self.assertEqual((other / stamp.relative_to(self.target)).stat().st_mtime, 1000)

    def test_a_later_build_adds_what_is_missing(self):
        unit(self.target, LIBRARY)
        self.collect()
        unit(self.target, OTHER)
        self.assertEqual(self.collect(), 1)
        self.assertEqual(self.provide(self.root / "other"), 2)

    def test_libraries_of_two_builds_are_not_mixed(self):
        unit(self.target, LIBRARY)
        self.collect()
        # Another target compiled the same library by itself, and one on top of it.
        other = self.root / "other"
        unit(other, LIBRARY)
        os.utime(other / "debug" / "deps" / "libserde-0123456789abcdef.rlib", (1000, 1000))
        unit(other, OTHER)
        self.assertEqual(self.collect(other), 0)
        self.assertEqual(self.provide(self.root / "third"), 1)
        # One that started from the store does add to it.
        unit(self.root / "third", OTHER)
        self.assertEqual(self.collect(self.root / "third"), 1)

    def test_vendored_crates_are_not_kept(self):
        vendored = self.tree / "vendor" / "serde"
        vendored.mkdir(parents=True)
        (vendored / "Cargo.toml").write_text("")
        unit(self.target, LIBRARY)
        self.assertEqual(self.collect(), 0)

    def test_an_existing_build_is_left_alone(self):
        unit(self.target, LIBRARY)
        self.collect()
        self.assertEqual(self.provide(self.target), 0)

    def test_each_lock_file_and_profile_has_its_own_store(self):
        first = libraries.store_of(self.state, self.tree)
        self.manifest('opt-level = 2')
        second = libraries.store_of(self.state, self.tree)
        (self.tree / "Cargo.lock").write_text("version = 4\n\n")
        third = libraries.store_of(self.state, self.tree)
        self.assertEqual(len({first, second, third}), 3)

    def test_the_stores_unused_for_longest_go_first(self):
        for age, name in enumerate(["new", "middle", "old"]):
            store = self.state / f"libraries-{name}"
            store.mkdir()
            os.utime(store, (1000 - age, 1000 - age))
        removed = []
        with mock.patch.dict(os.environ, ZIRK_LIBRARIES_LIMIT_GB="2"):
            libraries.trim(self.state, lambda _: 1e9, lambda store: removed.append(store.name))
        self.assertEqual(removed, ["libraries-old"])

    def test_it_can_be_turned_off(self):
        unit(self.target, LIBRARY)
        with mock.patch.dict(os.environ, ZIRK_LIBRARIES_LIMIT_GB="0"):
            self.assertEqual(self.collect(), 0)
        self.assertEqual(libraries.stores(self.state), [])

    def test_it_is_on_unless_told_otherwise(self):
        del os.environ["ZIRK_LIBRARIES_LIMIT_GB"]
        self.assertEqual(libraries.limit(), 4e9)


if __name__ == "__main__":
    unittest.main()
