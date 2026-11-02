#!/usr/bin/env python3
"""Generate the concise decorator delivery summary from its evidence matrix."""

from pathlib import Path
import sys


ROOT = Path(__file__).resolve().parents[1]
MATRIX = ROOT / "docs/DECORATOR_SUPPORT_MATRIX.md"
OUTPUT = ROOT / "docs/DECORATOR_IMPLEMENTATION_STATUS.md"
VALID_STATUSES = {"Supported", "Partial", "Not implemented"}


def generate() -> str:
    rows = []
    for line in MATRIX.read_text(encoding="utf-8").splitlines():
        if not line.startswith("| DEC-"):
            continue
        cells = [cell.strip() for cell in line.strip("|").split("|")]
        if len(cells) != 10:
            raise SystemExit(f"expected 10 columns in matrix row: {line}")
        row_id, target, status = cells[:3]
        base_status = next(
            (candidate for candidate in VALID_STATUSES if status.startswith(candidate)), None
        )
        if base_status is None:
            raise SystemExit(f"invalid delivery status `{status}` in {row_id}")
        rows.append((row_id, target, status))

    expected_ids = [f"DEC-{number:02}" for number in range(1, 11)]
    actual_ids = [row[0] for row in rows]
    if actual_ids != expected_ids:
        raise SystemExit(f"matrix IDs must be unique and ordered: {actual_ids}")

    partial = sum(status.startswith("Partial") for _, _, status in rows)
    unsupported = sum(status.startswith("Not implemented") for _, _, status in rows)
    overall = "partial" if partial or unsupported else "complete"
    lines = [
        "# Decorator Implementation Status",
        "",
        "Generated from [`DECORATOR_SUPPORT_MATRIX.md`](DECORATOR_SUPPORT_MATRIX.md).",
        "Run `python3 scripts/generate-decorator-status.py` after reviewing matrix evidence.",
        "",
        f"**Overall status: {overall}.** The matrix contains {partial} partial row(s) and "
        f"{unsupported} not-implemented row(s). No blanket claim of full backend parity is made.",
        "",
        "| ID | Target/context | Delivery status |",
        "| --- | --- | --- |",
    ]
    lines.extend(f"| {row_id} | {target} | {status} |" for row_id, target, status in rows)
    lines.extend(
        [
            "",
            "A row status summarizes the documented delivery boundary; it does not replace its phase-level evidence. "
            "Only matrix cells with linked passing fixtures or explicit exclusions may support a claim. "
            "HTTPS and yank/unyank behavior has deterministic loopback fixture coverage; interoperability with an independently hosted registry remains unverified. Browser package import supports the linked generic-template subset; see the matrix for excluded forms.",
            "",
        ]
    )
    return "\n".join(lines)


def main() -> int:
    expected = generate()
    if "--check" in sys.argv[1:]:
        if not OUTPUT.exists() or OUTPUT.read_text(encoding="utf-8") != expected:
            print(f"{OUTPUT.relative_to(ROOT)} is stale; regenerate it", file=sys.stderr)
            return 1
        return 0
    OUTPUT.write_text(expected, encoding="utf-8")
    print(f"wrote {OUTPUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
