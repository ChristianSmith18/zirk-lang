# zirk-resources Specification

## Purpose
Defines deterministic resource acquisition, cleanup, failure composition,
responsibility transfer, and lifetime enforcement.

## Requirements

### Requirement: Match with closes successful acquisitions exactly once

The language SHALL define `Resource<E from Error>` with typed `close` and
closed-state behavior. `match with` SHALL own each successful acquisition and
close it exactly once on normal completion, return, exception, or control
transfer leaving the scope.

The final language contract includes single and grouped acquisition,
cancellation-aware cleanup, surfaced close failures, and explicit transfer.
Current compiler coverage is tracked in the handbook feature-status page and
phase closeouts rather than by narrowing this normative requirement.

#### Scenario: Body returns early

- **WHEN** a `match with` success branch returns before its final statement
- **THEN** the owned resource closes before the return value leaves the scope

#### Scenario: Exception propagates through the owning branch

- **WHEN** a `match with` success branch calls a function whose exception
  propagates past it uncaught
- **THEN** the owned resource closes before the exception continues
  propagating

### Requirement: Multiple resources acquire and unwind deterministically
Grouped resources SHALL acquire left-to-right and close right-to-left. Failure to acquire a later resource SHALL unwind every earlier successful acquisition before entering the error branch.

#### Scenario: Second acquisition fails
- **WHEN** the first resource opens and the second acquisition returns `Error`
- **THEN** the first resource closes before the acquisition error is delivered

### Requirement: Cleanup failures preserve every outcome
A close failure after body success SHALL become the block failure. A close failure during exception propagation SHALL be appended to the primary throwable's suppressed list. A close failure combined with `Result.Error` SHALL be represented by `ResourceFailure<BodyError,CloseError>` with distinct `Body`, `Close`, and `BodyAndClose` variants.

#### Scenario: Body and close both return errors
- **WHEN** a managed body returns `Error(body)` and closing returns `Error(close)`
- **THEN** the result is `ResourceFailure.BodyAndClose(body, close)` and neither failure is discarded

### Requirement: Transfer and duplication are explicit
Only a resource satisfying `TransferableResource` SHALL support `transfer()`. Transfer SHALL invalidate the source responsibility and require the receiver to close, re-manage, or transfer the resource. `Resource` SHALL NOT imply `Clone`; handle duplication or splitting SHALL use explicit fallible type-specific APIs.

#### Scenario: Original binding used after transfer
- **WHEN** code uses a resource binding after a statically visible `transfer()`
- **THEN** compilation fails with a transferred-resource diagnostic

### Requirement: Resource lifetime and dependency are enforced
Resources managed by a scope SHALL NOT escape through a return, collection, object, closure, or task unless explicitly transferred under a supported contract. Dependent resources SHALL not outlive parents. Dynamic closed/transferred misuse SHALL produce typed runtime failure rather than undefined behavior.

The escape rule SHALL follow a managed resource through other names, functions that return or keep what they receive, constructors, variants such as `Ok(resource)`, collections, and function values that capture it. What cannot be followed, such as a call through a function value, is not reported.

#### Scenario: Managed resource becomes the value of its match
- **WHEN** an arm of `match ... with file` gives `file` or `Ok(file)` as its value, returns it, or stores it where it lasts longer than the arm
- **THEN** compilation fails at that value and names the resource

#### Scenario: Something read from the resource leaves
- **WHEN** the arm gives `file.read_text()` as its value
- **THEN** the program compiles

#### Scenario: Resource projected from a container
- **WHEN** code attempts ordinary projection-copy extraction of a non-cloneable resource
- **THEN** compilation fails and suggests a responsibility-moving operation such as `take`

### Requirement: A block closes the resource that nothing else closes
When a block declares a new resource, or an arm of a `match` without `with` receives one, and the compiler can prove that the program neither closes it nor gives it to anyone, it SHALL report a warning at the name. The block or arm SHALL then close the resource once on every way out, after what it declared later, as `match ... with` does. When that close fails, the program SHALL write the name of the resource and the message of the failure to standard error, and continue. A resource that may have another owner, or whose class can hold another resource, SHALL NOT be reported nor closed.

#### Scenario: Resource abandoned in a function
- **WHEN** a function creates a resource, uses its methods, and returns without closing it
- **THEN** compilation reports a warning at its name
- **AND** the program closes it before the function returns, also when a method throws

#### Scenario: The close of an abandoned resource fails
- **WHEN** the `close()` that the block runs gives `Error`
- **THEN** standard error receives a line with the name of the resource and the message of the error

#### Scenario: Resource given to another owner
- **WHEN** the resource is returned, stored, captured by a function value, or passed to a function
- **THEN** no warning is reported and the block does not close it

#### Scenario: Resource that wraps another
- **WHEN** a function wraps a resource that it received in a new resource, and does not close the new one
- **THEN** the received resource is still open when the function returns

### Requirement: Grouped match-with acquires left-to-right and unwinds right-to-left
The language SHALL support `match r1 with ..., r2 with ...` and SHALL acquire the resources from left to right. If a later acquisition fails, the language SHALL close every earlier successful acquisition in reverse order before entering the error branch.

#### Scenario: Second acquisition fails
- **WHEN** the first resource opens successfully and the second acquisition returns `Error`
- **THEN** the first resource is closed and the error branch receives the second error

#### Scenario: Third acquisition fails
- **WHEN** the first two resources open and the third acquisition returns `Error`
- **THEN** the second and first resources are closed in that order before the error branch runs

### Requirement: Close failures are surfaced and merged
The language SHALL combine a managed body failure and a cleanup close failure into a `ResourceFailure<BodyError, CloseError>` value with `Body`, `Close`, and `BodyAndClose` variants, preserving both failures.

#### Scenario: Body and close both fail
- **WHEN** a managed body returns `Error(body)` and closing returns `Error(close)`
- **THEN** the block result is `ResourceFailure.BodyAndClose(body, close)`

#### Scenario: Only close fails
- **WHEN** the body succeeds but closing returns `Error(close)`
- **THEN** the block result is `ResourceFailure.Close(close)`

#### Scenario: No arm can receive the close failure
- **WHEN** closing returns `Error(close)` and the `match ... with` has no `error` arm, or its body is left by `return`, `break`, or `continue`
- **THEN** the failure is raised as a failed `Result` in statement position, after every other resource closes, with their failures suppressed on it

#### Scenario: Close fails while an exception leaves
- **WHEN** the body throws and closing returns `Error(close)`
- **THEN** the exception keeps propagating and its `suppressed()` chain contains the close failure

### Requirement: TransferableResource supports transfer
The language SHALL allow `transfer(r)` only for a resource that implements `TransferableResource`; the operation SHALL invalidate the source binding and the receiver SHALL assume ownership.

#### Scenario: Transfer moves ownership
- **WHEN** `mut moved = transfer(r)` is used with a `TransferableResource`
- **THEN** `moved` owns the resource and any later use of `r` is rejected at compile time

#### Scenario: Non-transferable resource is transferred
- **WHEN** `transfer(r)` is used on a resource that does not implement `TransferableResource`
- **THEN** compilation fails

### Requirement: Dependent resources cannot outlive parents
The language SHALL reject any dependent resource use that may outlive its parent through return, field store, closure capture, or task spawn.

#### Scenario: Dependent resource escapes
- **WHEN** a dependent resource is returned from a function
- **THEN** compilation fails with a dependent-lifetime diagnostic

#### Scenario: Dependent resource outlives parent in a container
- **WHEN** a dependent resource is stored in a field of an object that may live longer than the parent
- **THEN** compilation fails

### Requirement: Cancellation-aware cleanup
Resource cleanup SHALL observe an active cancellation token and avoid starting new blocking work when cancelled.

#### Scenario: Cleanup is cancelled
- **WHEN** a `match with` scope is cancelled before cleanup begins
- **THEN** the close is either skipped or returns a cancellation-specific error

### Requirement: Cancellation closes active resources through structured cleanup

Cancellation of a structured branch SHALL execute active `finally` blocks, close acquired resources in reverse acquisition order, and roll back any uncommitted unsafe journal before the branch is reported terminal. Cancellation SHALL NOT bypass language cleanup through a foreign panic unwind.

#### Scenario: Branch is cancelled while holding a resource
- **WHEN** cancellation reaches a branch with an acquired resource and a `finally` block
- **THEN** `finally` runs and the resource is closed before the branch becomes terminal

#### Scenario: Cancellation exits an uncommitted unsafe block
- **WHEN** a branch is cancelled inside an unsafe block with journaled writes
- **THEN** the journal is rolled back after inner cleanup and before cancellation is reported
