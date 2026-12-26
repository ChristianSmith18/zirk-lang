#!/usr/bin/env bash
#
# Removes build and test residue from every worktree of this repository.
# Skips whatever a live process is using. Safe to run at any time.
#
# Usage:  ./scripts/clean.sh [--dry-run] [--here]

set -euo pipefail

cd "$(dirname "$0")/.."
exec python3 scripts/artifacts.py clean "$@"
