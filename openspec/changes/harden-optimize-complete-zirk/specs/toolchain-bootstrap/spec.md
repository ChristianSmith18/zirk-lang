## ADDED Requirements

### Requirement: Continuous integration verifies its inputs

Workflows SHALL verify a pinned digest for each downloaded toolchain archive before using it, SHALL reference third-party actions by commit, and SHALL declare the minimum token permissions they need.

#### Scenario: Archive differs
- **WHEN** a downloaded archive does not match its pinned digest
- **THEN** the job fails before extracting or executing it

### Requirement: Known vulnerabilities fail verification

Local and continuous verification SHALL check locked dependencies against the RustSec advisory database. An ignored advisory SHALL record why it does not apply and when to review it.

#### Scenario: Vulnerable dependency
- **WHEN** the lockfile contains a version with an open advisory and no recorded exception
- **THEN** verification fails and names the advisory

### Requirement: Toolchain pins account for code-generation defects

A known miscompilation in the pinned LLVM or Rust version that can affect a supported target SHALL be resolved by an updated pin or recorded in a decision with its exposure and the condition to revisit it.

#### Scenario: Defect in a pinned version
- **WHEN** a miscompilation that affects a supported target is confirmed in the pinned LLVM version
- **THEN** the pin moves to a corrected version or a decision record states the exposure

### Requirement: An installed compiler needs no source checkout

An installed compiler SHALL check, build, and run programs that import the
standard library from any folder, without the sources it was built from. The
bundled library SHALL be identified by the compiler and never by a path or
package name that a project can declare. `--version` SHALL report the version,
the commit, and the commit date.

#### Scenario: Installation in another folder

- **WHEN** the installed files are copied to another path and the source checkout is not reachable
- **THEN** a program that imports `std.io` SHALL check, build, and run

#### Scenario: Project folder that imitates the library

- **WHEN** a project contains a folder or link with the layout of the bundled library
- **THEN** its files SHALL stay under the project's own import root and permissions

### Requirement: Compilation is reproducible

Compiling the same source with the same compiler and options SHALL produce the
same object code.

#### Scenario: Repeated compilation of generic code

- **WHEN** a program with several generic instantiations is compiled three times
- **THEN** the three objects SHALL be identical
