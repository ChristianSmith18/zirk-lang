# Build Targets

`build_targets` can request several native targets. `zirk build --target <target>` overrides them for one invocation; otherwise the host is detected.

On a Mac, Zirk also builds for Linux, when the installation has the pieces of that target:

```text
zirk build --release --target aarch64-linux
```

The result, `build/aarch64-linux/<name>`, is one file that needs nothing else. It runs on Alpine, Debian and Ubuntu, and in an image with only that file. `x86_64-linux` is for the other processor. A missing piece, or a piece of another version of Zirk, is an error that names it, and nothing is downloaded. Such a program can call the native functions of the C library, but not those of a library of the system.

[A compiled program](14-permission-approval-and-audit.md#on-a-server) shows how to put it in a container with its permissions.

Support depends on LLVM, linker, SDK, and native dependencies. Zirk 1.x targets supported Windows, Linux, and macOS combinations—not WebAssembly/browser.

---

**Previous:** [← Library Requirements](09-library-requirements.md) · **Next:** [ Dependencies](11-dependencies.md)
