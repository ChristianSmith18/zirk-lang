#!/usr/bin/env bash
# Builds what `zirk build --target x86_64-linux` and `aarch64-linux` link with.
#
#   ./scripts/artifacts.py run -- ./scripts/build-linux-pieces.sh TARGET OUT
#
# OUT is the `targets` directory beside the compiler. It needs Docker, and
# downloads the official image of Rust for Alpine and the packages that the
# build asks for. Both processors are built by the one of this computer.
set -euo pipefail

fail() {
    printf 'build-linux-pieces: %s\n' "$1" >&2
    exit 1
}

target="${1:?the target is missing}"
out="${2:?the output directory is missing}"
case "$target" in
x86_64-linux | aarch64-linux) arch="${target%-linux}" ;;
*) fail "unknown target \`$target\`" ;;
esac

root="$(cd "$(dirname "$0")/.." && pwd -P)"
rust="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$root/rust-toolchain.toml")"
# The pieces are named by the commit, so what is built must be that commit.
git -C "$root" diff --quiet HEAD -- || fail "tracked files have uncommitted changes; commit them first"
commit="$(git -C "$root" rev-parse --short=12 HEAD)"
pieces="$out/$target"
rm -rf "$pieces"
mkdir -p "$pieces"
pieces="$(cd "$pieces" && pwd -P)"
# The downloads of Cargo stay between runs. What it builds does not: in a folder
# shared with the container, a compiler may not see yet what another one wrote.
cache="$root/target/linux-pieces"
mkdir -p "$cache"

docker run --rm -i \
    -v "$root:/source:ro" -v "$cache:/cache" -v "$pieces:/pieces" \
    -e ARCH="$arch" -e RUST="$rust" -w /source \
    "rust:$rust-alpine" sh -eu <<'INSIDE'
export RUSTUP_TOOLCHAIN="$RUST"
export CARGO_HOME=/cache/cargo CARGO_TARGET_DIR=/tmp/target CARGO_PROFILE_RELEASE_DEBUG=0
triple="$ARCH-unknown-linux-musl"
apk add -q --no-cache musl-dev gcc clang llvm perl make
# The C library of the other processor, for the parts of the runtime in C. The
# image has the keys that sign the packages of every processor.
apk add -q --no-cache --root /sysroot --initdb --arch "$ARCH" --keys-dir "/usr/share/apk/keys/$ARCH" \
    --repositories-file /etc/apk/repositories --no-scripts musl-dev gcc
rustup -q target add "$triple"
name="$(printf %s "$triple" | tr - _)"
export "CC_$name=clang" "AR_$name=llvm-ar"
export "CFLAGS_$name=--target=$ARCH-alpine-linux-musl --sysroot=/sysroot"
cargo build --release --locked -p zirk-runtime --target "$triple"
cp "$CARGO_TARGET_DIR/$triple/release/libzirk_runtime.a" /pieces/
# Its debug sections are most of its size, and no program for Linux has them.
llvm-strip -S /pieces/libzirk_runtime.a
library="$(rustc --print sysroot)/lib/rustlib/$triple/lib/self-contained"
for file in crt1.o crti.o crtn.o libc.a libunwind.a; do
    cp "$library/$file" /pieces/
done
# A function that no piece has would only be noticed by the program that needs it.
# The weak ones are asked for and may be missing.
llvm-nm /pieces/*.a /pieces/*.o 2>/dev/null >/tmp/symbols
awk 'NF == 2 && $1 == "U" { print $2 }' /tmp/symbols | sort -u >/tmp/needed
awk 'NF == 3 { print $3 }' /tmp/symbols | sort -u >/tmp/there
# The linker writes these, except the last one: a product of complex
# numbers that only `cpowl` of the C library uses, and Zirk does not call it.
missing="$(comm -23 /tmp/needed /tmp/there | grep -v -E '^(_GLOBAL_OFFSET_TABLE_|_DYNAMIC|__(init|fini|preinit)_array_(start|end)|__eh_frame_start|main|__mulxc3)$' || true)"
if [ -n "$missing" ]; then
    printf 'no piece has: %s\n' $missing >&2
    exit 1
fi
INSIDE

printf '%s\n' "$commit" >"$pieces/commit"
du -sh "$pieces" >&2
