## ADDED Requirements

### Requirement: Every waiting filesystem operation has an asynchronous counterpart

Directory creation, copy, move, removal, emptiness checks, metadata, existence, permission changes, link, temporary, atomic-replacement, path resolution, and single-file operations SHALL provide `_async` counterparts with the same parameters, authority, bounds, and typed results. A waiting operation SHALL NOT occupy the cooperative executor. Cancellation SHALL prevent work that has not started and SHALL report the true side effects of work that has.

#### Scenario: Sibling progress
- **WHEN** a recursive copy runs with `_async` next to another task
- **THEN** the other task progresses during the copy

#### Scenario: Cancelled before start
- **WHEN** an operation is cancelled while queued
- **THEN** it reports cancellation and has no effect on the filesystem

### Requirement: Windows provides the advanced filesystem operations

On Windows, advisory locks, directory watchers, temporary files and directories, and moves without replacement SHALL provide the documented behavior, including cleanup, bounds, and exact authorization. `FileError.Unsupported` SHALL remain only for guarantees that the filesystem in use cannot provide, and each case SHALL be documented.

#### Scenario: Lock contention on Windows
- **WHEN** two handles request an exclusive lock
- **THEN** the second waits or reports contention, and closing the first releases the lock

#### Scenario: Move without replacement on Windows
- **WHEN** the destination exists
- **THEN** the move fails and both paths are unchanged
