#!/usr/bin/env python3
"""Collects the licences of the crates in Cargo.lock into one THIRD-PARTY file.

    scripts/third-party-notices.py OUTPUT

It only reads what is on this machine: the sources Cargo already fetched and
the vendored crates. The lock also names crates of other platforms and of the
tests, so the file may list more than a build links. Crates without a licence
file, without any licence information, or without sources here are listed at
the top, for a person to resolve.
"""

import os
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NOTICES = ("license", "licence", "copying", "notice", "copyright", "unlicense")


def source_of(name, version, registries):
    for directory in [ROOT / "vendor" / name, *(r / f"{name}-{version}" for r in registries)]:
        manifest = directory / "Cargo.toml"
        if manifest.is_file():
            return directory, tomllib.loads(manifest.read_text())["package"]
    return None, None


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    cargo_home = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
    registries = sorted((cargo_home / "registry" / "src").glob("*"))
    locked = tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]

    rows, texts = [], {}
    without_file, without_licence, absent = [], [], []
    for package in sorted(locked, key=lambda p: (p["name"], p["version"])):
        name, version = package["name"], package["version"]
        if "source" not in package and (ROOT / "crates" / name).is_dir():
            continue
        label = f"{name} {version}"
        directory, manifest = source_of(name, version, registries)
        if directory is None:
            absent.append(label)
            continue
        licence = manifest.get("license")
        files = sorted(
            path
            for path in directory.iterdir()
            if path.is_file() and path.name.lower().startswith(NOTICES)
        )
        named = manifest.get("license-file")
        if named and (directory / named).is_file() and directory / named not in files:
            files.append(directory / named)
        rows.append(f"{label}: {licence or 'no licence field'}")
        if not files:
            without_file.append(f"{label} ({licence or 'no licence field'})")
            if not licence:
                without_licence.append(label)
        for path in files:
            text = path.read_text(errors="replace").strip()
            texts.setdefault(text, []).append(f"{label}: {path.name}")

    def listed(title, items):
        return [f"{title} ({len(items)}):", *(f"  {item}" for item in items or ["none"]), ""]

    lines = ["Third-party Rust crates named by Zirk's Cargo.lock.", ""]
    lines += listed("Without any licence information", without_licence)
    lines += listed("Without a licence file, only the licence field", without_file)
    lines += listed("Sources not on this machine, nothing collected", absent)
    lines += listed("Crates and their licence field", rows)
    for text, owners in texts.items():
        lines += ["=" * 72, *owners, "=" * 72, "", text, ""]
    Path(sys.argv[1]).write_text("\n".join(lines) + "\n")
    print(
        f"third-party notices: {len(rows)} crates, {len(without_file)} without a licence file, "
        f"{len(without_licence)} without any, {len(absent)} not on this machine",
        file=sys.stderr,
    )


main()
