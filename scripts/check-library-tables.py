#!/usr/bin/env python3
"""Fails on a reference table row of a standard library that is still pending.

The nine libraries are std.collections, std.environment, std.fs, std.http,
std.io (with std.terminal), std.json, std.net, std.path, and std.time. A row of
their reference tables marked `specified`, `target API`, or `not implemented`
is reported with its file and line.

    scripts/check-library-tables.py [handbook-directory]
"""
import re
import sys
from pathlib import Path

LIBRARIES = "collections|environment|fs|http|io|json|net|path|terminal|time"

# Every table of these files belongs to the nine libraries.
CHAPTERS = [
    "02-handbook/03-everyday-types/11-duration.md",
    "02-handbook/03a-temporal/*.md",
    "02-handbook/12-collections/*.md",
    "04-standard-library/01-common-api-contracts.md",
    "04-standard-library/02-std-io.md",
    "04-standard-library/02a-std-terminal.md",
    "04-standard-library/03-std-fs.md",
    "04-standard-library/04-std-path.md",
    "04-standard-library/06-std-collections.md",
    "04-standard-library/07-std-time.md",
    "04-standard-library/11-std-net.md",
    "04-standard-library/12-std-http.md",
    "04-standard-library/13-std-json.md",
    "04-standard-library/18-std-environment.md",
    "11-reference/14-temporal-reference.md",
]

# These index every module, so only a row that names one of the nine counts.
INDEXES = [
    "04-standard-library/19-standard-library-indexes.md",
    "11-reference/11-standard-library-index.md",
    "11-reference/13-type-member-index.md",
]

PENDING = re.compile(r"\b(specified|target API|not implemented)\b", re.IGNORECASE)
NAMED = re.compile(
    rf"\bstd\.({LIBRARIES})\b|`(Array|List|Map|Set|Range|Date|Time|DateTime|Instant"
    r"|TimeZone|ZonedDateTime|Duration|Period|Path|File|Directory|JSON|Env)\b"
)


def pending_rows(handbook):
    for patterns, only_named in ((CHAPTERS, False), (INDEXES, True)):
        for pattern in patterns:
            files = sorted(handbook.glob(pattern))
            if not files:
                raise SystemExit(f"no file matches {pattern}")
            for file in files:
                for number, line in enumerate(file.read_text().splitlines(), 1):
                    row = line.strip()
                    if not row.startswith("|") or not PENDING.search(row):
                        continue
                    if only_named and not NAMED.search(row.split("|")[1]):
                        continue
                    yield f"{file}:{number}: {row}"


def main():
    root = Path(__file__).resolve().parent.parent
    handbook = Path(sys.argv[1]) if len(sys.argv) > 1 else root / "docs/handbook"
    rows = list(pending_rows(handbook))
    for row in rows:
        print(row)
    if rows:
        print(f"{len(rows)} reference table row(s) still pending", file=sys.stderr)
        sys.exit(1)


main()
