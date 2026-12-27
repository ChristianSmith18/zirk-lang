## Purpose

Defines the standard testing library, test discovery and isolation, suites, fixtures, and benchmarks that Zirk projects use to verify themselves.

## ADDED Requirements

### Requirement: Assertions report useful failures

`std.testing` SHALL provide `assert` and `expect` as explicit imports covering equality, identity, truth, nullability, results, throwables, collections, ordered sequences, approximate floating comparison with explicit tolerance, and grouped failures. A failure SHALL report the source location, the expected and actual values, and the test identity.

#### Scenario: Equality fails
- **WHEN** `assert.equal(2, 3)` fails inside a test
- **THEN** the report shows both values, the file and line, and the test name

#### Scenario: Grouped failures
- **WHEN** two assertions inside `assert.all` fail
- **THEN** both failures are reported

### Requirement: Tests are discovered by file and decorator

Unit tests SHALL be functions decorated with `@test` in `.spec.zrk` files, and end-to-end tests functions decorated with `@e2e` in `test/*.e2e.zrk`. Using a testing decorator elsewhere SHALL be a compile error. Test code SHALL NOT enter `zirk build` output.

#### Scenario: Decorator in an ordinary file
- **WHEN** `@test` is used in a file that is not a spec file
- **THEN** compilation fails and explains where tests belong

#### Scenario: Display name, tags, timeout, and cases
- **WHEN** a test declares a tag, a timeout, and three parameter tuples
- **THEN** it runs three times, can be selected by its tag, and fails if a case exceeds the timeout

### Requirement: Suites and fixtures have deterministic lifecycles

`@suite` classes SHALL support `@before_all`, `@before_each`, `@after_each`, and `@after_all`. Cleanup hooks SHALL run after success, failure, throw, and cancellation. `@fixture` producers SHALL be resolved by type, and missing, ambiguous, or cyclic fixtures SHALL be compile errors.

#### Scenario: Test throws
- **WHEN** a test in a suite throws
- **THEN** `@after_each` and `@after_all` still run and the original failure is reported

### Requirement: Tests are isolated and carry no authority

Each test file SHALL run in its own process. A crash or timeout SHALL be reported as the failure of that test and SHALL NOT stop other files. Tests SHALL receive no implicit permissions, and denials SHALL be reported separately from assertion failures.

#### Scenario: One file crashes
- **WHEN** one of three test files terminates abnormally
- **THEN** the other two complete and the summary reports the crash with a nonzero exit status
