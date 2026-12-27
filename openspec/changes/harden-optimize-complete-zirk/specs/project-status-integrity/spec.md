## ADDED Requirements

### Requirement: Demos and examples are executed

Every program in `demo/` and `examples/` SHALL be compiled and run by the test suite with its output compared to a recorded expectation, except programs listed with the reason they cannot run unattended, which SHALL at least be checked. A program that prints nothing SHALL NOT count as passing unless its expectation says so.

#### Scenario: Demo stops calling its entry function
- **WHEN** a demo defines functions but no longer executes them
- **THEN** the suite fails because the expected output is missing
