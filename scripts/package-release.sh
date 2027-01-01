#!/usr/bin/env bash
# Puts together the installable Zirk folder for this Mac, and its archive.
#
#   ./scripts/artifacts.py run -- ./scripts/package-release.sh [--out DIR] [--linux]
#
# With --linux, the package also builds programs for Linux, without anything
# else installed: it has the pieces of `build-linux-pieces.sh`, which needs
# Docker, and a linker.
#
# With --bin-dir, the binaries already built there are packaged as they are and
# nothing is compiled, except with --linux. Nothing is installed, downloaded or published.
#
# The layout is what `zirk uninstall` recognizes: bin/ (the tools and, beside
# them, the runtime library), lib/ (libraries macOS does not provide),
# licenses/, manifest.json and SHA256SUMS.
set -euo pipefail

fail() {
    printf 'package-release: %s\n' "$1" >&2
    exit 1
}

root="$(cd "$(dirname "$0")/.." && pwd -P)"
out="$root/dist"
bin_dir=""
linux=""
while [ $# -gt 0 ]; do
    case "$1" in
    --out) out="${2:?--out needs a directory}" && shift 2 ;;
    --bin-dir) bin_dir="${2:?--bin-dir needs a directory}" && shift 2 ;;
    --linux) linux=1 && shift ;;
    *) fail "unknown argument \`$1\`" ;;
    esac
done

[ "$(uname -s)" = Darwin ] || fail "only macOS is packaged for now"
arch="$(uname -m)"

own_build=0
if [ -z "$bin_dir" ]; then
    own_build=1
    # The folder is named by the commit, so what is built must be that commit.
    if [ -e "$root/.git" ]; then
        git -C "$root" diff --quiet HEAD -- ||
            fail "tracked files have uncommitted changes; commit them first"
    fi
    # A failure of the runtime names a source file, so every program would carry
    # the folders of whoever packages it. `RUSTFLAGS` cannot hold a space.
    separator=$'\x1f'
    export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$root=/zirk${separator}--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
    (cd "$root" && cargo build --release -p zirk-cli -p zirk-lsp -p zirk-dap)
    # Joining the variables of the runtime in one block, which LLVM does here to
    # save an instruction, ties them: using one brings into a program all the
    # code that the others name.
    (cd "$root" && cargo rustc --release -p zirk-runtime --lib -- -C llvm-args=-enable-global-merge=false)
    bin_dir="${CARGO_TARGET_DIR:-$root/target}/release"
    tools="zirk zirk-check zirk-lsp zirk-dap"
else
    tools="zirk zirk-check"
    for tool in zirk-lsp zirk-dap; do
        [ ! -x "$bin_dir/$tool" ] || tools="$tools $tool"
    done
fi

# The compiler looks for its runtime in these two places, in this order.
runtime="$bin_dir/libzirk_runtime.a"
[ -f "$runtime" ] || runtime="$bin_dir/deps/libzirk_runtime.a"
[ -f "$runtime" ] || fail "no libzirk_runtime.a in $bin_dir"

# `zirk 1.2.3 (commit abc, 2026-01-31)` names the folder `zirk-1.2.3-abc-...`.
described="$("$bin_dir/zirk" --version)"
read -r _ version _ commit _ <<<"$described"
commit="${commit%,}"
name="zirk-$version-$commit-macos-$arch"

mkdir -p "$out"
folder="$(cd "$out" && pwd -P)/$name"
rm -rf "$folder" "$folder.tar.gz" "$folder.tar.gz.sha256"
mkdir -p "$folder/bin" "$folder/licenses"

# The runtime's debug sections are most of its size and nothing a user debugs:
# the program's own debug information comes from its object file. Removing them
# keeps every symbol the linker needs.
cp "$runtime" "$folder/bin/"
strip -S "$folder/bin/libzirk_runtime.a"
"$root/scripts/split-runtime.sh" "$folder/bin/libzirk_runtime.a"

cp "$root/LICENSE" "$folder/licenses/zirk.txt"
llvm="${LLVM_SYS_201_PREFIX:-$(brew --prefix llvm@20)}"
cp "$llvm/LICENSE.TXT" "$folder/licenses/llvm.txt"
cp "$(cd "$root" && rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" \
    "$folder/licenses/rust-standard-library.html"
python3 "$root/scripts/third-party-notices.py" "$folder/licenses/THIRD-PARTY.txt"

# A library from outside macOS itself travels with the tools that load it.
# Changing that path invalidates the linker's ad-hoc signature, without which
# macOS on Apple silicon refuses to start the program, so it is renewed.
for tool in $tools; do
    [ -x "$bin_dir/$tool" ] || fail "no $tool in $bin_dir"
    cp "$bin_dir/$tool" "$folder/bin/$tool"
    changed=0
    while read -r library; do
        case "$library" in
        /usr/lib/* | /System/*) continue ;;
        /*) ;;
        *) fail "$tool loads \`$library\`, which this script cannot bundle" ;;
        esac
        base="$(basename "$library")"
        if [ ! -f "$folder/lib/$base" ]; then
            mkdir -p "$folder/lib"
            cp "$library" "$folder/lib/$base"
            chmod u+w "$folder/lib/$base"
            if otool -L "$folder/lib/$base" | tail -n +3 | grep -qvE '^[[:space:]]+(/usr/lib/|/System/)'; then
                fail "$library loads further libraries from outside macOS"
            fi
            install_name_tool -id "@rpath/$base" "$folder/lib/$base" 2>/dev/null
            codesign --force --sign - "$folder/lib/$base" 2>/dev/null
            # Homebrew keeps the license next to the library's folder.
            license="$(dirname "$library")/../LICENSE"
            [ -f "$license" ] || fail "no license found for $library"
            cp "$license" "$folder/licenses/${base%%.*}.txt"
        fi
        install_name_tool -change "$library" "@executable_path/../lib/$base" "$folder/bin/$tool" 2>/dev/null
        changed=1
    done < <(otool -L "$bin_dir/$tool" | tail -n +2 | awk '{print $1}')
    [ "$changed" = 0 ] || codesign --force --sign - "$folder/bin/$tool" 2>/dev/null
done

# What a program weighs at least. It grows when something that every program
# uses starts to name a part that only some need.
most=480000
# What `--bin-dir` gives may not be optimized, as in the tests.
[ "$own_build" = 1 ] || most=800000
smallest="$(mktemp -d)"
printf 'import { stdout } from std.io;\n\nstdout.println("ok");\n' >"$smallest/hello.zrk"
(cd "$smallest" && "$folder/bin/zirk" build --release hello.zrk >/dev/null)
[ "$("$smallest/build/hello")" = ok ] || fail "the smallest program does not work"
weight="$(stat -f %z "$smallest/build/hello")"
rm -rf "$smallest"
[ "$weight" -le "$most" ] || fail "the smallest program weighs $weight bytes, more than $most"
printf 'smallest program: %s bytes\n' "$weight" >&2

if [ -n "$linux" ]; then
    # The one of Rust: unlike the one of Homebrew, it loads only what macOS has.
    lld="$(cd "$root" && rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/rust-lld"
    [ -x "$lld" ] || fail "no rust-lld in the toolchain"
    outside="$(otool -L "$lld" | tail -n +2 | awk '$1 !~ "^(/usr/lib|/System)/" {print $1}')"
    [ -z "$outside" ] || fail "$lld loads $outside from outside macOS"
    for target in x86_64-linux aarch64-linux; do
        "$root/scripts/build-linux-pieces.sh" "$target" "$folder/bin/targets"
        built_for="$(cat "$folder/bin/targets/$target/commit")"
        [ "$built_for" = "$commit" ] ||
            fail "the pieces are for commit $built_for, and the compiler is $commit"
    done
    cp "$lld" "$folder/bin/targets/ld.lld"
    chmod u+w "$folder/bin/targets/ld.lld"
    strip "$folder/bin/targets/ld.lld" 2>/dev/null
    codesign --force --sign - "$folder/bin/targets/ld.lld" 2>/dev/null
    cp "$root/scripts/licenses/musl.txt" "$folder/licenses/musl.txt"
    # Cargo downloaded it to build the pieces.
    mimalloc="$(find "$root/target/linux-pieces/cargo/registry/src" -path '*/libmimalloc-sys-*/c_src/mimalloc/v3/LICENSE' | head -n 1)"
    [ -n "$mimalloc" ] || fail "no license found for mimalloc"
    cp "$mimalloc" "$folder/licenses/mimalloc.txt"
fi

cat >"$folder/manifest.json" <<EOF
{
  "name": "Zirk",
  "version": "$version",
  "commit": "$commit",
  "target": "macos-$arch",
  "compiler": "bin/zirk",
  "runtime": "bin/libzirk_runtime.a",
  "native_build_prerequisites": "Apple clang and the macOS SDK (Xcode or its Command Line Tools)"
}
EOF

(cd "$folder" && find . -type f ! -name SHA256SUMS | LC_ALL=C sort | xargs shasum -a 256 >SHA256SUMS)
(cd "$folder/.." && tar -czf "$name.tar.gz" "$name" && shasum -a 256 "$name.tar.gz" >"$name.tar.gz.sha256")

printf '%s\n%s\n' "$folder" "$folder.tar.gz"
du -sh "$folder" "$folder/bin/libzirk_runtime.a" "$folder.tar.gz" >&2
printf 'runtime before stripping: %s\n' "$(du -h "$runtime" | cut -f1)" >&2
