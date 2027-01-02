## MODIFIED Requirements

### Requirement: Executor task and timer admission is bounded

Each executor SHALL admit at most 16,384 nonterminal tasks, including its root
task, and at most 16,384 occupied timer permits. Admission beyond either limit
SHALL report a typed capacity error to the caller and SHALL NOT create a task,
timer, scope registration, or retained capture root. A task releases its
active-task permit when it reaches any
terminal state (success, failure, or cancellation), even when its joinable
outcome remains retained for a later join. Thus this task limit bounds active
work, not retained terminal task records or total result memory.

A terminal task record SHALL be freed once nothing can ask for its outcome: the
outcome was consumed by a join, the task was detached, or the program dropped
the handle in the expression that created it (a statement `spawn`, `Timer.after`
or `Timer.every`, or an assignment to `_`). For a dropped handle in a fail-fast
scope, a successful or cancelled task SHALL leave no record when it ends, and of
the failed ones the scope SHALL keep only what it needs to report its failure.
A record whose handle the program kept and never joined MAY be retained until
the executor stops, including after its scope closed, because the handle can
leave the scope. Freeing a record SHALL NOT change what a kept handle reports:
`done` stays true and a second join stays a fatal error.

A timer releases
its active-timer permit when it expires or is cancelled/disarmed. A timer-backed
callback reserves both a task permit and one timer permit before publication;
its timer permit remains occupied between periodic arms and is released at
terminal cleanup. Ordinary waits occupy timer permits only while armed. The
limits are per executor, not process-wide, and do not limit OS threads managed
outside that executor.

#### Scenario: a long-lived scope starts a task per request

- **WHEN** a `concurrent` block that does not close starts tasks with statement
  `spawn` one after another
- **THEN** the memory held for tasks stays bounded by the tasks still running

#### Scenario: task admission reaches the executor ceiling

- **WHEN** an executor, including its root task, has 16,384 nonterminal tasks
  and another task is requested
- **THEN** the request returns a typed task-capacity error and does not
  register or schedule another task

#### Scenario: task capacity is returned at termination

- **WHEN** an accepted task succeeds, fails, or is cancelled
- **THEN** one active-task permit becomes available even if its joinable
  outcome remains unconsumed

#### Scenario: timer admission reaches the executor ceiling

- **WHEN** an executor has 16,384 armed timers and another timer is requested
- **THEN** the request returns a typed timer-capacity error without parking a
  caller or retaining a callback capture

#### Scenario: timer capacity is returned on expiry or cancellation

- **WHEN** an armed timer expires or is cancelled/disarmed
- **THEN** one active-timer permit becomes available exactly once
