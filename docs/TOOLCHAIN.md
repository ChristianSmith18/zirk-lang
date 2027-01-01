# Zirk — Development Toolchain

Requirements to **build the Zirk compiler** from source, on the three supported platforms.

> This is different from the targets that Zirk **produces**. See [ADR-004](./decisions/ADR-004-portabilidad.md).

## Components

| Component | Version | Reason |
|---|---|---|
| Rust | 1.97.1 (pinned by `rust-toolchain.toml`) | compiler language |
| LLVM | **20.1.x** (exact major-version pin) | codegen backend |
| lld | 20.1.x | cross-platform linker (ELF / Mach-O / COFF) |
| inkwell | 0.10 with feature `llvm20-1` | safe bindings to LLVM |

The LLVM pin **is not negotiable for local convenience**: `llvm-sys` links against the C++ ABI of a specific major version. A different version will not compile. See [ADR-001](./decisions/ADR-001-pin-llvm.md).

### Frontend-only validation without LLVM

`zirk check` validates the frontend (lexing, parsing, name resolution, type and flow checking) and does not generate native code. It can be built without an LLVM installation:

```sh
cargo build -p zirk-cli --bin zirk-check --no-default-features
```

The `zirk check` subcommand of the full `zirk` binary is also available when `LLVM_SYS_201_PREFIX` is unset, because the frontend code does not depend on the LLVM backend. Only `zirk build`, `zirk run`, and `--list-targets` require the pinned LLVM toolchain.

## Required environment variable

`llvm-sys` locates LLVM via `llvm-config` on the `PATH` or, preferably, via:

```
LLVM_SYS_201_PREFIX=<prefix of the LLVM 20.1 installation>
```

The variable is used instead of the `PATH` because, in most installations, LLVM 20 coexists with other versions and is not linked globally.

---

## macOS

```sh
brew install llvm@20 lld@20
```

`llvm@20` is *keg-only* (not linked into `/opt/homebrew/bin`), so the variable is required:

```sh
# Apple Silicon
export LLVM_SYS_201_PREFIX=/opt/homebrew/opt/llvm@20

# Intel
export LLVM_SYS_201_PREFIX=/usr/local/opt/llvm@20
```

Requires Xcode Command Line Tools for the system SDKs.

## Linux (Debian / Ubuntu)

The official `apt.llvm.org` repository publishes the static libraries in `llvm-20-dev`:

```sh
wget https://apt.llvm.org/llvm.sh
chmod +x llvm.sh
sudo ./llvm.sh 20
sudo apt-get install -y llvm-20-dev libpolly-20-dev lld-20

export LLVM_SYS_201_PREFIX=/usr/lib/llvm-20
```

That is to build the compiler. To build Zirk programs, an installed `zirk` only needs `clang` or `gcc`, and uses the first of them that it finds.

On other distros, the package you need is the one that contains `llvm-config` **and** the `.a` files (usually `llvm-devel` or `llvm-static`), not just the clang binaries.

## Programs for Linux from another system

`zirk build --target x86_64-linux` and `--target aarch64-linux` make one file with everything inside, the C library (musl) included. It runs on Alpine, Debian, Ubuntu and in an image with nothing else. The build needs `ld.lld` in the path, or in the `targets` directory beside the compiler, and the pieces of the target in `targets/<target>`:

```sh
./scripts/artifacts.py run -- ./scripts/build-linux-pieces.sh x86_64-linux <directory of zirk>/targets
```

A package made with `--linux` already has all of it. The script needs Docker. The pieces are for the compiler of the same commit, and another one refuses them. Native functions from a library of the system cannot be linked this way; the ones of the C library can.

## Windows

> **The official LLVM distribution does not work.** Neither the `.exe` installer — which does not ship static libraries — nor the `clang+llvm-*-pc-windows-msvc.tar.xz` development tarball, which does ship them but is built against the **static** CRT while Rust uses the dynamic one. Mixing them puts two heaps in the same process, and the compiler aborts with `STATUS_ACCESS_VIOLATION` on the first LLVM call that returns a string.
>
> All four possible combinations were tested and none of them work. Details are in issue [#2](https://github.com/ChristianSmith18/zirk-lang/issues/2).

A build maintained specifically so that `inkwell` works on Windows is used, compiled with the matching CRT:

```
https://github.com/TyrsDev/llvm-package-windows/releases/tag/v20.1.8

  LLVM-20.1.8-win64.7z
  SHA-256 3c662dd6ce77310b2f7b8c44cb0eb996fe75afd91ac45a86f75f81000821e7d8
```

Check the digest with `Get-FileHash` before extracting. CI checks every toolchain download the same way, against the digests declared at the top of `.github/workflows/`.

Extract to `C:\LLVM` and set the variable with **forward slashes**:

```powershell
setx LLVM_SYS_201_PREFIX C:/LLVM
```

Requires **Visual Studio 2022** with the C++ tools (or equivalent Build Tools), because `llvm-sys` links against the MSVC runtime.

> This dependency comes from a single maintainer and constitutes a consciously accepted supply-chain risk. The alternative is compiling LLVM from source with `LLVM_USE_CRT_RELEASE=MD` and `LLVM_ENABLE_LIBXML2=OFF`, which takes hours per build.

---

## Verification

```sh
rustc --version                 # 1.97.1
$LLVM_SYS_201_PREFIX/bin/llvm-config --version   # 20.1.x
```

The real check is the workspace test suite, which includes the LLVM sanity check (generates IR, emits an object, links, and runs a native binary):

```sh
cargo test --workspace
```

## Canonical formatting

`zirk format <target>...` formats files or recursively discovered `.zrk` files
under directory targets. Use `--check` in automation to report drift without
writing, or `--diff` to print a preview. `fmt off` / `fmt on` directive comments
protect exceptional regions verbatim:

```sh
zirk format src/ examples/main
zirk format --check src/
zirk format --diff examples/main.zrk
```

```zirk
// zirk-compiler: fmt off
// formatter leaves this region byte-for-byte unchanged
// zirk-compiler: fmt on
```

If the LLVM pin is wrong, the build fails before compiling, with a diagnostic naming the version found and the version expected. There is no need to interpret linker errors.

## Packaging an installable folder

```sh
./scripts/artifacts.py run -- ./scripts/package-release.sh
```

On macOS this builds the release binaries and leaves in `dist/` the installable folder, its `.tar.gz`, and the archive's SHA-256. It neither installs nor publishes anything. The standard library is embedded in the compiler by a build step that lists `stdlib/std`, so a new file there needs no registration.

With `--linux`, the package also has what `zirk build --target` needs to build programs for Linux: the pieces of `x86_64-linux` and `aarch64-linux`, and a linker. Whoever installs it needs neither Docker nor LLD; making the package needs Docker. It adds about 450 MB to the installed folder.

## Platform notes

- **Windows:** the prefix is declared with forward slashes (`C:/LLVM`, not `C:\LLVM`). This avoids escaping issues when passing through bash-like shells, and Windows APIs accept both separators.
- **macOS:** `llvm@20` and `lld@20` have been separate formulae since LLVM 20; installing only `llvm@20` leaves the system without `lld`.
- **Linux:** the required package is `llvm-20-dev`, not `llvm-20`. The former includes the static libraries; the latter only the binaries.

Per-platform installation is automated in `.github/workflows/ci.yml`, which is the executable reference for this document.

## Browser interpreter package (tooling only)

The optional browser package is a Rust/WASM distribution of the frontend and
verified-IR interpreter; it is not a Zirk compilation target. It does not need
LLVM. Install the pinned binding tool and build only from a clean revision:

```sh
./scripts/ensure-wasm-bindgen.sh
./scripts/ensure-wasm-opt.sh   # binaryen version_133 (brew install binaryen)
./scripts/audit-browser-dependencies.sh
./scripts/build-browser-package.sh /absolute/empty/output/zirk-browser
./scripts/check-browser-package-size.sh /absolute/empty/output/zirk-browser
node ./scripts/smoke-browser-package.mjs /absolute/empty/output/zirk-browser
```

The build runs `wasm-opt -Oz` (binaryen `version_133`) and refuses to continue
unless the optimized binary is observably identical to the unoptimized one over
every conformance fixture and valid corpus program
(`scripts/verify-browser-package-behavior.mjs`). The handoff procedure and
provenance requirements are in
[`browser-package-handoff.md`](./browser-package-handoff.md). The generated
artifact is for a module worker and has no filesystem, network, storage, DOM,
clock, random, shell, or process authority.
</content>
