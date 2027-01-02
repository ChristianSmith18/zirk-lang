## 1. On Linux

- [x] 1.1 Link with `gcc` when there is no `clang`; verify the choice, and a program on Debian 12.
- [ ] 1.2 Build the Linux compiler against glibc 2.35; verify that it starts and builds on Debian 12 and Ubuntu 22.04.

## 2. From a Mac

- [x] 2.1 Choose between glibc and musl, with a measurement of both.
- [ ] 2.2 Emit and link for the target that was asked for; verify both processors by running the corpus.
- [x] 2.3 Build the pieces of each target with a script, and put them in the package; verify a missing piece and another commit.
- [x] 2.4 Refuse a program with `extern` libraries with a clear error.
- [x] 2.5 Document it, with a container of a Zirk server.
- [ ] 2.6 Run the full suite and `openspec validate --strict`.
