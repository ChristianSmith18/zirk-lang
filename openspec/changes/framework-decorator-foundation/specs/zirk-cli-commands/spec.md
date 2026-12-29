## ADDED Requirements

### Requirement: Generated code can be inspected
`zirk expand FILE` SHALL print, as Zirk source, the declarations that decorators generated or wrapped in that file, each with the decorator and the source line that produced it. `--decorator NAME` SHALL limit the output to one decorator. The command SHALL NOT run the program or write files, and its output SHALL be deterministic.

#### Scenario: A file has two decorators
- **WHEN** `zirk expand app.zrk` runs on a file where one decorator adds a method and another wraps a function
- **THEN** the output shows the added method and the wrapped function, each with its originating decorator and line

#### Scenario: Output is limited to one decorator
- **WHEN** `zirk expand app.zrk --decorator Trace` runs
- **THEN** only results produced by `Trace` are shown

#### Scenario: Expansion fails
- **WHEN** a decorator in the file reports an error
- **THEN** the command prints the same diagnostic as `zirk check` and exits with a failure code
