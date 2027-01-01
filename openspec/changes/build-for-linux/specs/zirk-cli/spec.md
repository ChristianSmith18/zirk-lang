## ADDED Requirements

### Requirement: Build for Linux from another system
`zirk build --target` SHALL make a native program for `x86_64-linux` and `aarch64-linux` on a Mac that has the pieces of that target, without Docker.

#### Scenario: The pieces are installed
- **WHEN** a person builds a program for `x86_64-linux` on a Mac
- **THEN** the result is an ELF program that runs on Debian 12

#### Scenario: The pieces are missing
- **WHEN** the pieces of the target are not installed
- **THEN** the build fails and names the command that installs them, without downloading anything

### Requirement: Link with the compiler that Linux has
On Linux, a build SHALL use `clang` or `gcc`, the first one that is installed.

#### Scenario: Only gcc is installed
- **WHEN** a person builds a program on a Linux system with `gcc` and without `clang`
- **THEN** the program is linked with `gcc`
