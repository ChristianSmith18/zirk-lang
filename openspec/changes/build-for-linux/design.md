## Context

Measured on 2027-01-01 on a Mac with an ARM processor, with the runtime of c9cfcb58 built on Ubuntu 24.04:

- The compiler already emits correct ELF objects for both Linux targets when it is told the triple. Nothing in the generated code depends on the host.
- An object from the Mac, linked on the Mac by `ld.lld` in 0.1 s with the files of Debian 12, runs on Debian 12 (ARM). The program has 3.0 MB and asks for glibc 2.34.
- The same object, linked by `gcc` inside Debian 12, runs too.
- For x86_64, the object and the runtime link without errors about relocations. Running it is not verified: there was no x86_64 system at hand.

| Piece of one target | On disk | Compressed |
| --- | --- | --- |
| Runtime, without debug sections | 181 MB | 58 MB |
| Files of glibc and GCC that a link needs | 2.8 MB | 1.2 MB |
| `rust-lld`, for every target | 131 MB | 39 MB |

The runtime for macOS has 52 MB, so the one for Linux can surely be smaller.

## Options

1. **Link with glibc.** The program runs on Debian, Ubuntu and the distroless images with glibc, and not on Alpine or an empty image. It is the system that the tests already use, and the prototype works.
2. **Link everything inside, with musl.** One file that runs on any Linux, also in an empty image. Its allocator is slow with several threads, a program cannot load a shared library with `extern`, and the runtime has to be built and tested for one more system.
3. **Build inside Docker.** Nothing to link on the Mac, but it needs Docker, an image of several hundred MB, and emulation for x86_64.

The recommendation is the first one, with the files of glibc 2.34 or older. The second can come later as another target, without changing this one.

## Decisions

- The linker is LLD. Apple's does not write ELF. Linking it into the compiler is smaller than another program (its ELF part has 2.5 MB, because LLVM is already inside) and is the first thing to try; the fallback is `rust-lld` in the download.
- The pieces of a target live beside the compiler of the same commit, with a checksum in its manifest. A runtime of another commit is refused, because both share an internal interface.
- `zirk build --target` never downloads by itself. Without the pieces, the error gives the command that installs them.
- `zirk run` stays on the host.

## Risks

- Programs with `extern` need the library of the other system. They are refused with a clear error until there is a way to name it.
- The license of the files of glibc allows linking with them; the package has to carry its text.
