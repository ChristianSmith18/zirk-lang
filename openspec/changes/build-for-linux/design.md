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

The first one was approved on 2027-01-01, with a request to try Alpine too. The trial changed the choice to the second one:

- One file of 1.4 MB ran on Alpine, Debian 12, Ubuntu 22.04 and, on ARM, an empty image. The one for x86_64 ran on the first three. One target is enough.
- A server on Linux ARM, with 4 processors and 32 connections, answered 174,000 lists of 50 users per second with glibc 2.31, 83,000 with musl, and 207,000 with musl and mimalloc as the allocator. Its memory went from 13 MB with glibc to 21 MB.
- The files that a link needs are smaller, and the license of musl (MIT) asks for less.

## Decisions

- Everything inside, with musl and mimalloc. The allocator of musl has one lock for every thread.
- The linker is LLD, because Apple's does not write ELF: `ld.lld` beside the pieces, or the one in the path. Linking it into the compiler would be smaller (its ELF part has 2.5 MB, because LLVM is already inside) and can come later.
- The pieces of a target live beside the compiler of the same commit, and say which commit that is. A runtime of another commit is refused, because both share an internal interface.
- `zirk build --target` never downloads by itself. Without the pieces, the error says what is missing.
- `zirk run` stays on the host.

## Risks

- Programs with `extern` can call the C library and nothing else of the system. The linker names what it does not find.
- mimalloc is code in C, and a new dependency. It is only in programs for musl.
