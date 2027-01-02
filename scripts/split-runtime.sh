#!/usr/bin/env bash
# Takes out of a runtime archive, in place, what most programs do not use but
# the linker of macOS cannot leave out. `link` in crates/zirk-cli/src/driver.rs
# reads the two files that this leaves next to it:
#
#   libzirk_runtime_crypto.a      the assembly of the cryptography, linked only
#                                 to the programs that open secure connections
#   zirk_runtime_no_backtraces.o  an empty replacement for what prints the list
#                                 of Rust functions when the runtime itself
#                                 fails, for programs without names to print
#
#   ./scripts/split-runtime.sh ARCHIVE
set -euo pipefail

fail() {
    printf 'split-runtime: %s\n' "$1" >&2
    exit 1
}

[ "$#" = 1 ] && [ -f "$1" ] || fail "usage: split-runtime.sh ARCHIVE"
[ "$(uname -s)" = Darwin ] || fail "only the archives of macOS need this"
folder="$(cd "$(dirname "$1")" && pwd -P)"
archive="$folder/$(basename "$1")"
llvm="${LLVM_SYS_201_PREFIX:-$(brew --prefix llvm@20)}/bin"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"

# `ring` writes the names of its assembly files with the platform at the end.
members=()
while read -r member; do members+=("$member"); done < <(ar t "$archive" | grep -E -- '-ios64\.o$')
[ "${#members[@]}" -gt 0 ] || fail "no assembly of the cryptography in $archive"
ar x "$archive" "${members[@]}"
chmod u+rw "${members[@]}"
rm -f "$folder/libzirk_runtime_crypto.a"
ar crs "$folder/libzirk_runtime_crypto.a" "${members[@]}"
ar d "$archive" "${members[@]}"

std="$(ar t "$archive" | grep -E '^std-.*\.o$')"
[ "$(wc -l <<<"$std")" -eq 1 ] || fail "more than one object of the Rust library"
ar x "$archive" "$std"
chmod u+rw "$std"
# `<BacktraceLock::print::DisplayBacktrace as Display>::fmt`, which returns
# `fmt::Result`: zero in the first register is `Ok`.
symbol="$("$llvm/llvm-nm" --defined-only "$std" | awk '{print $3}' | grep -E '9backtrace.*16DisplayBacktrace.*7Display3fmt$' || true)"
[ "$(wc -l <<<"$symbol")" -eq 1 ] && [ -n "$symbol" ] || fail "the Rust library prints its functions in another way"
case "$(lipo -archs "$std")" in
arm64) ok='mov w0, #0' ;;
x86_64) ok='xorl %eax, %eax' ;;
*) fail "unknown architecture" ;;
esac
"$llvm/llvm-objcopy" --globalize-symbol="$symbol" --weaken-symbol="$symbol" "$std"
ar r "$archive" "$std" 2>/dev/null
ranlib "$archive" 2>/dev/null
printf '.globl "%s"\n.p2align 2\n"%s":\n    %s\n    ret\n.subsections_via_symbols\n' "$symbol" "$symbol" "$ok" |
    clang -x assembler -c - -o "$folder/zirk_runtime_no_backtraces.o"
