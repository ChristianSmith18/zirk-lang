#!/usr/bin/env bash
#
# Canonical-format gate: tracked .zrk sources and parseable ```zirk fences in
# docs/ must already be in canonical formatter output.
#
# Excluded on purpose:
#   - docs/concurrency-model-draft.zrk and the invalid browser fixture do not
#     parse by design and are outside the gate's target set.
#
# Usage: ./scripts/check-format.sh [zirk-binary]

set -euo pipefail

cd "$(dirname "$0")/.."

bin="${1:-target/debug/zirk}"

targets=()
while IFS= read -r file; do
    targets+=("$file")
done < <(
    find crates/zirk-cli/tests/corpus/valid examples -name '*.zrk' | sort
)

# In groups: Windows limits a command line to 32,767 characters.
for ((first = 0; first < ${#targets[@]}; first += 200)); do
    "$bin" format --check "${targets[@]:first:200}"
done

node scripts/format-doc-examples.mjs --check "$bin"
