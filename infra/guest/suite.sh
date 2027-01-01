#!/usr/bin/env bash
# Runs inside a temporary machine, on Linux and in Git Bash on Windows, as an ordinary user.
#
#   suite.sh            builds and tests $ZIRK_WORK/src and publishes each step as it ends
#   suite.sh publish    uploads everything under $ZIRK_WORK/out
#   suite.sh put NAME   uploads standard input as NAME
#
# Needs ZIRK_WORK, ZIRK_BUCKET, ZIRK_PREFIX, ZIRK_SYSTEM and LLVM_SYS_201_PREFIX.
# shellcheck disable=SC2329  # steps are called by name
set -uo pipefail

RUSTUP=1.29.4
NEXTEST=0.9.154
UV=0.14.0
if [[ "$ZIRK_SYSTEM" == windows ]]; then
    TRIPLE=x86_64-pc-windows-msvc EXE=.exe RUNTIME_LIB=zirk_runtime.lib
    RUSTUP_SHA=0dc87b5146cae6cc2f7dd73ba0c44d5937cdbb50b3937d6a5bb3b9a8f303876b
    NEXTEST_SHA=f87b8ed439cdcee1a9d623a9535babf964ab02854904c8a25380d8bded267b40
    UV_FILE=uv-$TRIPLE.zip UV_SHA=4599e5fcab7f4eb1c1524c2ead0a95f825971b5d32015cdc22477193b4b7e27f
elif [[ "$(uname -m)" == aarch64 ]]; then
    TRIPLE=aarch64-unknown-linux-gnu EXE="" RUNTIME_LIB=libzirk_runtime.a
    RUSTUP_SHA=62688ed6e38d7331725d3d7d6029811188350be85d74f07f6edf22929a8a9125
    NEXTEST_SHA=991bd6d0abb41769429936b95e3ae3f925e61a6098cc205d73aca3b1bffabe80
    UV_FILE=uv-$TRIPLE.tar.gz UV_SHA=8c02faed8eca1fba99194a9ee56c4795ff78d894bb28559cc2898257d7a88fef
else
    TRIPLE=x86_64-unknown-linux-gnu EXE="" RUNTIME_LIB=libzirk_runtime.a
    RUSTUP_SHA=dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13
    NEXTEST_SHA=4168dffaa1d41dd9490c7027e4f59fe654d0a139cebcc96bf418d42c7c4b0e31
    UV_FILE=uv-$TRIPLE.tar.gz UV_SHA=5ef099434875a9c9178db4c6d058b829f9b0619aaf9258ee38dec848acc216b9
fi
if [[ "$ZIRK_SYSTEM" == windows ]]; then
    # A drive letter would break PATH and tar. Git Bash turns these paths back for native programs.
    PATH="/mingw64/bin:/usr/bin:$PATH"
    ZIRK_WORK="$(cygpath -u "$ZIRK_WORK")"
fi
OUT="$ZIRK_WORK/out"
TOOLS="$ZIRK_WORK/tools"

token() {
    curl -sf -H "Metadata-Flavor: Google" \
        "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token" |
        sed -E 's/.*"access_token" *: *"([^"]+)".*/\1/'
}

put() { # FILE NAME
    curl -sf --retry 4 --retry-all-errors -o /dev/null -H "Authorization: Bearer $(token)" \
        -T "$1" "https://storage.googleapis.com/$ZIRK_BUCKET/$ZIRK_PREFIX/$2"
}

publish() {
    (cd "$OUT" && find . -type f | sed 's|^\./||') | while IFS= read -r name; do
        put "$OUT/$name" "$name" </dev/null || echo "could not upload $name" >&2
    done
}

case "${1:-}" in
publish) publish; exit ;;
put) cat >"$ZIRK_WORK/put.tmp" && put "$ZIRK_WORK/put.tmp" "$2"; exit ;;
esac

mkdir -p "$OUT/logs" "$TOOLS"
if [[ "$ZIRK_SYSTEM" == windows ]]; then
    # MSVC goes first: Git Bash has its own, unrelated, `link`.
    PATH="$(cygpath -u "${VCToolsInstallDir:?}")/bin/Hostx64/x64:$PATH"
    CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$(cygpath -w "$(command -v link.exe)")"
    export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER
    PYTHON="$ZIRK_WORK/python/Scripts/python.exe"
else
    PYTHON="$ZIRK_WORK/python/bin/python"
fi
# Some tests clear the environment except PATH, so `clang` has to be found there.
if [[ "$ZIRK_SYSTEM" == windows ]]; then
    LLVM_BIN="$(cygpath -u "$LLVM_SYS_201_PREFIX")/bin"
else
    LLVM_BIN="$LLVM_SYS_201_PREFIX/bin"
fi
export PATH="$TOOLS:$HOME/.cargo/bin:$PATH:$LLVM_BIN"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_TERM_COLOR=never
# As in scripts/run-tests.py: most of the tests' time goes to compiling programs with this compiler.
export CARGO_PROFILE_DEV_OPT_LEVEL=1
# Not ZIRK_TRACE: it writes to standard error, and some tests compare that output exactly.
export RUST_BACKTRACE=1

download() { # URL SHA256 FILE
    curl -sSfL --retry 4 --retry-all-errors -o "$3" "$1" && echo "$2  $3" | sha256sum --check --strict
}

tools() {
    set -e
    cd "$TOOLS"
    download "https://static.rust-lang.org/rustup/archive/$RUSTUP/$TRIPLE/rustup-init$EXE" "$RUSTUP_SHA" "rustup-init$EXE"
    download "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-$NEXTEST/cargo-nextest-$NEXTEST-$TRIPLE.tar.gz" "$NEXTEST_SHA" nextest.tar.gz
    download "https://github.com/astral-sh/uv/releases/download/$UV/$UV_FILE" "$UV_SHA" "$UV_FILE"
    chmod +x "rustup-init$EXE"
    "./rustup-init$EXE" -y --no-modify-path --profile minimal --default-toolchain none
    tar xzf nextest.tar.gz
    case "$UV_FILE" in
    # Git Bash has no unzip, and its tar cannot read this format. The one in Windows can.
    *.zip) /c/Windows/System32/tar.exe -xf "$UV_FILE" ;;
    *) tar xzf "$UV_FILE" --strip-components=1 ;;
    esac
    cd "$ZIRK_WORK/src"
    # The version and the components come from rust-toolchain.toml.
    rustup toolchain install
    rustc --version
    cargo nextest --version
    uv venv --python 3.14 "$ZIRK_WORK/python"
    uv pip install --python "$PYTHON" -r scripts/requirements-http3-interop.txt
    "$LLVM_SYS_201_PREFIX/bin/llvm-config" --version
}

nextest() { cargo nextest run --config-file "$ZIRK_WORK/nextest.toml" --profile platform "$@"; }

tests() {
    local status=0
    if [[ -n "${ZIRK_FILTER:-}" ]]; then
        nextest --workspace -E "$ZIRK_FILTER" || status=$?
    else
        nextest --workspace || status=$?
    fi
    cp target/nextest/platform/junit.xml "$OUT/junit.xml"
    return "$status"
}

http3_runtime() {
    nextest -p zirk-runtime --features http3 --lib -E 'test(udp) | test(local_transport::tests)
        | test(network_interfaces::tests) | test(network_transport::tests::tls_) | test(http3_transport)'
}

# One program compiled, linked, and run. When this fails, most of the suite would fail as well.
# It does not use the test suite, whose tests can fail for reasons other than linking.
link_check() {
    set -e
    local dir="$ZIRK_WORK/link-check" zirk="$PWD/target/debug/zirk$EXE"
    mkdir -p "$dir"
    cp crates/zirk-cli/tests/corpus/valid/hello.zrk "$dir/"
    # `main` does not run on its own.
    printf '\nmain();\n' >>"$dir/hello.zrk"
    cd "$dir"
    "$zirk" build hello.zrk
    "./build/hello$EXE" | tee hello.out
    grep -q "Hola desde Zirk" hello.out
}

optimized_build() {
    set -e
    cargo build --release -p zirk-cli -p zirk-runtime
    local name="zirk-$TRIPLE" bin
    bin="$ZIRK_WORK/$name/bin"
    mkdir -p "$bin" "$OUT/build"
    cp "target/release/zirk$EXE" "target/release/$RUNTIME_LIB" "$bin/"
    "$bin/zirk$EXE" --version
    [[ "$ZIRK_SYSTEM" == windows ]] || ldd "$bin/zirk"
    tar czf "$OUT/build/$name.tar.gz" -C "$ZIRK_WORK" "$name"
    (cd "$OUT/build" && sha256sum "$name.tar.gz" >SHA256SUMS)
}

step() { # NAME COMMAND...
    local name="$1" started=$SECONDS result=pass
    shift
    echo "== $name"
    # A subshell, so `set -e` inside a step cannot end the suite. Testing it directly with `if`
    # would make bash ignore that `set -e`.
    ("$@") >"$OUT/logs/$name.log" 2>&1 </dev/null
    # shellcheck disable=SC2181
    [[ $? -eq 0 ]] || result=fail
    printf '%s\t%s\t%s\n' "$name" "$result" "$((SECONDS - started))" | tee -a "$OUT/summary.tsv"
    grep -hoE '^ +FLAKY .*' "$OUT/logs/$name.log" | sort -u >>"$OUT/flaky.txt"
    put "$OUT/logs/$name.log" "logs/$name.log"
    put "$OUT/summary.tsv" summary.tsv
    [[ "$result" == pass ]]
}

steps=(tools build link-check clippy tests)
[[ -n "${ZIRK_FILTER:-}" ]] || steps+=(doctests http3-runtime http3-peer)
steps+=(optimized-build)
printf '%s\n' "${steps[@]}" >"$OUT/planned.txt"
put "$OUT/planned.txt" planned.txt

# Not `step tools tools || exit 1`: bash ignores the `set -e` of a step whose status is tested.
step tools tools
# shellcheck disable=SC2181
[[ $? -eq 0 ]] || exit 1
cd "$ZIRK_WORK/src" || exit 1
# The parity tests start the interpreter harness as a separate program. It goes in the same
# command: a build of its package alone turns on other features and compiles everything again.
step build cargo build --workspace --lib --bins --example interp_repro
step link-check link_check
# shellcheck disable=SC2181
[[ $? -eq 0 ]] || exit 1
step clippy cargo clippy --workspace --all-targets -- -D warnings
step tests tests
if [[ -z "${ZIRK_FILTER:-}" ]]; then
    step doctests cargo test --workspace --doc
    # These replace the runtime in target/debug with one that has HTTP/3, so they come last.
    step http3-runtime http3_runtime
    step http3-peer "$PYTHON" scripts/test-http3-websocket-public-api.py
fi
step optimized-build optimized_build
exit 0
