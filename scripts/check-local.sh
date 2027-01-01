#!/usr/bin/env bash
#
# Local verification of the workspace.
#
# Runs exactly what CI runs. Use it before opening a pull request.
# See docs/decisions/ADR-004-portabilidad.md
#
# Usage:  ./scripts/check-local.sh

set -euo pipefail

cd "$(dirname "$0")/.."

# Clean up when done. See scripts/artifacts.py; fcntl is missing on Windows.
if [[ -z "${ZIRK_ARTIFACTS_RUN:-}" ]] && python3 -c 'import fcntl' 2>/dev/null; then
    exec python3 scripts/artifacts.py run -- ./scripts/check-local.sh
fi

blue()  { printf '\033[1;34m%s\033[0m\n' "$1"; }
green() { printf '\033[1;32m%s\033[0m\n' "$1"; }
red()   { printf '\033[1;31m%s\033[0m\n' "$1"; }

# --- Toolchain ---------------------------------------------------------------

if [[ -z "${LLVM_SYS_201_PREFIX:-}" ]]; then
    if command -v brew >/dev/null 2>&1 && brew --prefix llvm@20 >/dev/null 2>&1; then
        LLVM_SYS_201_PREFIX="$(brew --prefix llvm@20)"
        export LLVM_SYS_201_PREFIX
        blue "LLVM_SYS_201_PREFIX detected: $LLVM_SYS_201_PREFIX"
    else
        red "LLVM_SYS_201_PREFIX is unset and llvm@20 could not be detected"
        echo "  see docs/TOOLCHAIN.md"
        exit 1
    fi
fi

llvm_version="$("$LLVM_SYS_201_PREFIX/bin/llvm-config" --version)"
if [[ "$llvm_version" != 20.* ]]; then
    red "incompatible LLVM version: $llvm_version (20.1.x is required)"
    echo "  see docs/decisions/ADR-001-pin-llvm.md"
    exit 1
fi

blue "== environment =="
echo "  host:  $(uname -sm)"
echo "  rust:  $(rustc --version)"
echo "  llvm:  $llvm_version"
echo

# --- Verification ------------------------------------------------------------

blue "== dependency advisories and licenses =="
if ! command -v cargo-deny >/dev/null 2>&1; then
    red "cargo-deny is not installed"
    echo "  cargo install --locked --version 0.20.2 cargo-deny"
    exit 1
fi
cargo deny check advisories licenses
green "  ok"
echo

blue "== VS Code extension tests =="
(cd editors/vscode && node --test)
green "  ok"
echo

blue "== cleanup of the builds =="
python3 scripts/test_shared_libraries.py
python3 scripts/test_old_programs.py
green "  ok"
echo

blue "== formatting =="
cargo fmt --all --check
green "  ok"
echo

blue "== clippy =="
cargo clippy --workspace --all-targets -- -D warnings
green "  ok"
echo

blue "== frontend-only build =="
cargo build -p zirk-cli --bin zirk-check --no-default-features
green "  ok"
echo

blue "== build =="
cargo build --workspace
green "  ok"
echo

blue "== canonical formatting =="
./scripts/check-format.sh
green "  ok"
echo

blue "== tests =="
./scripts/run-tests.py
echo

green "== all green on $(uname -sm) =="
