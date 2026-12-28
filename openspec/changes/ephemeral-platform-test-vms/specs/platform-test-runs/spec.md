## Purpose

Let the owner test a local Zirk revision on temporary Linux and Windows machines, privately, at a bounded cost, and without publishing the code.

## ADDED Requirements

### Requirement: One command tests a local commit on both systems
The tool SHALL test one named local commit on Linux x86_64 and Windows x86_64 in parallel, and SHALL allow choosing only one of them. Uncommitted changes SHALL NOT be included.

#### Scenario: Both systems
- **WHEN** the owner starts a run for a commit without choosing a system
- **THEN** both systems build and test exactly that commit
- **AND** the results name the commit

#### Scenario: A step fails
- **WHEN** one step fails on a system
- **THEN** later steps and the other system still run
- **AND** the run ends with a failure status

### Requirement: Machines cannot outlive their work
Each machine SHALL be deleted when its work ends, whatever the result. The cloud provider SHALL enforce a maximum lifetime that depends on neither the machine nor the computer that started it. Boot disks SHALL be deleted with their machine.

#### Scenario: Work finishes
- **WHEN** a system has uploaded its results
- **THEN** its machine and disk are deleted without any local action

#### Scenario: The local computer sleeps or disconnects
- **WHEN** the computer that started the run becomes unreachable
- **THEN** the run finishes, its results are stored, and the machines are deleted

#### Scenario: A run hangs
- **WHEN** a machine reaches its maximum lifetime
- **THEN** the cloud provider deletes it

### Requirement: Leftovers can be checked
The tool SHALL report every machine and disk it created that still exists, as seen by the cloud provider and not by local records.

#### Scenario: Nothing is left
- **WHEN** the owner asks for the status after a run
- **THEN** the tool states that no machine or disk exists and exits with success

#### Scenario: Local records are missing
- **WHEN** the infrastructure state is lost while a machine is running
- **THEN** the status still lists that machine

### Requirement: The code stays private
The tool SHALL transfer code and results only through storage without public access in the owner's project, and SHALL NOT push to a Git remote. Machines SHALL accept no inbound connections. Stored code and results SHALL expire automatically.

#### Scenario: Public access is attempted
- **WHEN** an unauthenticated request asks for the stored code or logs
- **THEN** it is denied

#### Scenario: Repository contents
- **WHEN** the owner has completed a run
- **THEN** Git reports no state, credential, project identifier, or settings file as untracked or modified

### Requirement: Spending needs explicit intent
The tool SHALL require a configured project and account, and SHALL NOT fall back to the active cloud configuration. It SHALL show the maximum cost and ask for confirmation before creating machines.

#### Scenario: Missing settings
- **WHEN** the project or the account is not configured
- **THEN** the tool stops before contacting the cloud provider and names the missing setting

#### Scenario: A run is already active
- **WHEN** a machine from an earlier run still exists
- **THEN** the tool refuses to start another run and shows that machine

#### Scenario: Not confirmed
- **WHEN** the owner does not confirm the cost
- **THEN** no machine is created

### Requirement: Results are complete and honest
Each system SHALL deliver a log and a result per step, a machine-readable test report, and the optimized compiler with its matching runtime library when that build succeeds. Tests that pass only after a retry SHALL be reported as flaky.

#### Scenario: Partial run
- **WHEN** a system stops before finishing every step
- **THEN** the finished steps are delivered
- **AND** the missing steps are reported as not run, and the run counts as failed

#### Scenario: Flaky test
- **WHEN** a test fails and then passes on its retry
- **THEN** the summary lists it as flaky
