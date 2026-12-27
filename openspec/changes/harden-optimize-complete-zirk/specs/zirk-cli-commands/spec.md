## ADDED Requirements

### Requirement: Release build option

`zirk build` and `zirk run` SHALL accept `--release` to produce optimized code. Without it, code SHALL be generated without optimization passes.

#### Scenario: Release build
- **WHEN** `zirk build --release app.zrk` runs
- **THEN** an optimized executable is produced and reports the same results as the default build

### Requirement: Create a project

`zirk new <name>` SHALL create a directory with a valid `.zkinit`, an entry or package root that runs, one unit test, and a `.gitignore`. It SHALL refuse a directory that exists and is not empty, and SHALL leave nothing behind on failure.

#### Scenario: New application
- **WHEN** `zirk new hello` runs and then `zirk run` and `zirk test` run inside it
- **THEN** the program prints its greeting and the test passes

### Requirement: Edit dependencies from the CLI

`zirk add` and `zirk remove` SHALL edit the manifest's normal or development dependencies, preserve unrelated content, and update the lock in the same operation. If resolution fails, neither file SHALL change. They SHALL report capabilities the change introduces and SHALL NOT grant consent.

#### Scenario: Failed resolution
- **WHEN** `zirk add` names a package that cannot be resolved
- **THEN** the command fails and the manifest and lock are unchanged

### Requirement: Lint sources

`zirk lint` SHALL report findings from the compiler's own syntax and type information with a stable rule identifier, location, and severity, in human or JSON form. It SHALL support per-line suppression that names the rule, and SHALL return a nonzero status when findings reach the selected severity.

#### Scenario: Unused binding
- **WHEN** a file contains a local binding that is never read
- **THEN** `zirk lint` reports the rule identifier and location

### Requirement: Generate API documentation

`zirk doc` SHALL generate documentation for a project's public declarations from their signatures and documentation comments, without executing project code. Text from sources SHALL be escaped in HTML output.

#### Scenario: Documented package
- **WHEN** `zirk doc` runs in a package
- **THEN** each shared declaration appears with its signature and comment, and private declarations do not

### Requirement: Run benchmarks

`zirk bench` SHALL run `@bench` functions in optimized builds with warmup and several samples, prevent results from being optimized away, and report statistics in human or JSON form.

#### Scenario: Benchmark report
- **WHEN** `zirk bench --report json` runs
- **THEN** each benchmark reports its sample count, median, and dispersion
