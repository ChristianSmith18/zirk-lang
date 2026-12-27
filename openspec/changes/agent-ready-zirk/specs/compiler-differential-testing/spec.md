## Purpose

Defines how generated Zirk programs are used to find disagreements between the interpreter and the compiled forms, without exhausting the machine that runs them.

## ADDED Requirements

### Requirement: Programs are generated from a seed

The tool SHALL generate programs that are valid by construction, print their observable state, and end. The same tool revision, seed, and size SHALL give the same program text. Loops, recursion, allocation, and output SHALL be bounded by construction, and programs SHALL use no files, network, clock, environment, randomness, or native code.

#### Scenario: Reproduce a program
- **WHEN** a seed from a report is used again
- **THEN** the same program text is generated

#### Scenario: Compiler rejects a generated program
- **WHEN** the checker rejects a program that should be valid
- **THEN** it is reported as a finding with its diagnostic, not skipped silently

### Requirement: Engines are compared

Each program SHALL run in the interpreter, the default build, and the release build. Output, exit status, and the kind of failure SHALL match. A compiler crash, invalid generated code, a timeout, or an exceeded memory limit SHALL be a finding of its own kind. Programs an engine does not support SHALL be counted and shown.

#### Scenario: Release build differs
- **WHEN** the release build prints another value than the interpreter
- **THEN** the report gives the seed, the program, and the three outcomes

#### Scenario: Coverage of a campaign
- **WHEN** a campaign ends
- **THEN** its summary states how many programs were compared, unsupported, rejected, and different

### Requirement: Runs are bounded from outside

Every generated program and compiler process SHALL run under a time limit, a memory limit, and an output limit that do not depend on the program's behavior, one program at a time unless asked otherwise. Interrupting the tool SHALL leave no process or temporary file behind.

#### Scenario: Program grows without bound
- **WHEN** a defect makes a compiled program allocate without end
- **THEN** it is ended at the limit, reported, and the campaign continues

### Requirement: Findings are reduced

The tool SHALL reduce a finding to a smaller program that still shows the same kind of finding, within a bounded number of attempts.

#### Scenario: Large failing program
- **WHEN** a program of many statements shows a difference caused by one of them
- **THEN** the reduced program is smaller and shows the same kind of difference

### Requirement: The comparison is shown to detect faults

The test suite SHALL plant known faults in the intermediate form of generated programs and check that the comparison reports them. Faults that are not detected SHALL be listed.

#### Scenario: Planted arithmetic fault
- **WHEN** an addition is changed to a subtraction before one engine runs a program whose output depends on it
- **THEN** a difference is reported
