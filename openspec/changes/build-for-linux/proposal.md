## Why

Services run in Linux containers, most of them on x86_64, and many people write them on a Mac. Today `zirk build --target x86_64-linux` ends with `E0506` on a Mac. On Linux, the installed compiler needs `clang` even where there is `gcc`, and glibc 2.39, so it does not start on Debian 12.

## What Changes

- `zirk build --target x86_64-linux` and `aarch64-linux` make a program for Linux from a Mac, without Docker. It is one file that runs on any distribution, Alpine and an empty image included.
- What a target needs is a separate download, which a person asks for once.
- On Linux, a build uses `clang` or `gcc`, the first one that is installed.
- The Linux compiler is built against an older glibc, so it starts on Debian 12 and Ubuntu 22.04.

## Impact

- The build command, the packaging scripts and the handbook. Programs for the same system do not change.
