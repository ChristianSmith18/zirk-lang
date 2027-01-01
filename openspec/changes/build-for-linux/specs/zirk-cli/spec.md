## ADDED Requirements

### Requirement: Build for Linux from another system
`zirk build --target` SHALL make a native program for `x86_64-linux` and `aarch64-linux` on a Mac that has the pieces of that target, without Docker.

#### Scenario: The pieces are installed
- **WHEN** a person builds a program for `x86_64-linux` on a Mac
- **THEN** the result is one ELF file that runs on Alpine, Debian 12 and an empty image

#### Scenario: The pieces are missing
- **WHEN** the pieces of the target are not installed
- **THEN** the build fails and says which one is missing, without downloading anything

#### Scenario: The pieces are of another compiler
- **WHEN** the pieces of the target were built for another commit
- **THEN** the build fails and names both commits

### Requirement: Link with the compiler that Linux has
On Linux, a build SHALL use `clang` or `gcc`, the first one that is installed.

#### Scenario: Only gcc is installed
- **WHEN** a person builds a program on a Linux system with `gcc` and without `clang`
- **THEN** the program is linked with `gcc`
