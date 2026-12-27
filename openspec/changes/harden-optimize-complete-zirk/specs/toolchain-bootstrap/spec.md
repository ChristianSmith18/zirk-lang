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
