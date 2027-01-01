#!/usr/bin/env python3
"""Checks scripts/old_programs.py with a made-up target directory."""

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import old_programs  # noqa: E402

NOW = 1_000_000_000
HOUR = 3600


class OldPrograms(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.target = Path(folder.name) / "a target"
        self.count = 0

    def build(self, kind, hours, package="mine", settings=1, used=None):
        """A unit built `hours` ago; returns the files that must live or go together."""
        self.count += 1
        hash_of = f"{self.count:016x}"
        profile = self.target / "debug"
        unit = profile / ".fingerprint" / f"{package}-{hash_of}"
        unit.mkdir(parents=True)
        (profile / "deps").mkdir(exist_ok=True)
        (unit / f"{kind}.json").write_text(json.dumps({"profile": settings}))
        stem = f"{kind.rsplit('-', 1)[-1]}-{hash_of}"
        files = [profile / "deps" / name for name in (stem, f"{stem}.d", f"{stem}.x.rcgu.o")]
        for file in files:
            file.write_text("built")
            os.utime(file, (NOW - (hours if used is None else used) * HOUR, NOW - hours * HOUR))
        return [unit, *files]

    def check(self, kept, gone):
        count, _ = old_programs.remove(self.target, NOW)
        self.assertEqual(count, len(gone))
        self.assertTrue(all(path.exists() for unit in kept for path in unit))
        self.assertFalse(any(path.exists() for unit in gone for path in unit))

    def test_the_newest_of_each_program_stays(self):
        old = [self.build("test-integration-test-check", 9), self.build("bin-zirk", 8)]
        new = [self.build("test-integration-test-check", 3), self.build("bin-zirk", 2)]
        self.check(new, old)

    def test_programs_that_only_share_a_name_or_part_of_it_stay(self):
        self.check([
            self.build("test-integration-test-check", 9),
            self.build("test-integration-test-check", 8, package="mine-too"),
            self.build("test-integration-test-check", 7, settings=2),
            self.build("test-lib-check", 6),
        ], [])

    def test_what_was_built_or_used_lately_stays(self):
        self.check([
            self.build("bin-zirk", 0.5),
            self.build("bin-zirk", 9, used=0.5),
            self.build("bin-zirk", 0.1),
        ], [])

    def test_libraries_stay(self):
        self.check([self.build("lib-mine", 9), self.build("lib-mine", 2)], [])

    def test_a_directory_without_builds_is_left_alone(self):
        self.assertEqual(old_programs.remove(self.target, NOW), (0, 0))


if __name__ == "__main__":
    unittest.main()
