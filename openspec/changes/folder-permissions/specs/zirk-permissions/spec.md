## ADDED Requirements

### Requirement: A manifest can name a folder with everything in it
A filesystem resource of `requires` that ends with `/**` SHALL be for that folder and everything in it. The question SHALL show its real path and say that it includes everything in it. The approval MUST cover only the named capability, MUST be checked against the real path of each operation, and MUST NOT cover links, locks, watchers, or removing or moving the folder itself. The root of a disk MUST be refused.

#### Scenario: A file with a new name
- **WHEN** `filesystem.write: "covers/**"` is approved and the program writes `covers/7.png`
- **THEN** the file is written and nothing is asked

#### Scenario: The same folder in another run
- **WHEN** the program starts again with the same folder in its manifest
- **THEN** nothing is asked

#### Scenario: Another folder
- **WHEN** the manifest names another folder
- **THEN** it is asked for, and it is not covered before the answer

#### Scenario: A path that leaves the folder
- **WHEN** the program writes `covers/../other.png`, or a path through a link that leads outside
- **THEN** the folder does not cover it

#### Scenario: A folder without the suffix
- **WHEN** the manifest names `"covers"`
- **THEN** the approval is for that exact path and not for what is in it

## MODIFIED Requirements

### Requirement: Directory authority is explicit, bounded, and operation-specific

The filesystem permission model SHALL support an explicitly approved directory
scope for APIs whose requested resource is a directory, including enumeration
and recursive traversal. The approval prompt and inspection output SHALL state
whether the scope covers only the directory object or its descendants; a
recursive descendant scope SHALL be granted only when the attempted operation
requests it and the user approves that extent, or when a manifest names
a folder with everything in it and the user approves that. The effective path SHALL remain
within the authorized subtree after resolving links. Read, write, metadata,
link, lock, and watch effects SHALL retain their distinct operation checks;
consent for a directory listing SHALL NOT imply write, link creation, content
access, or watcher authority unless that specific operation and extent are
requested and approved.

#### Scenario: Approve one directory listing

- **WHEN** a program requests a listing of a concrete directory without saved
  read consent
- **THEN** the prompt identifies the canonical directory and listing operation
- **AND** approval permits the requested listing without granting descendant
  content reads or writes

#### Scenario: Approve a recursive subtree operation

- **WHEN** a program requests recursive traversal and the user explicitly
  approves descendant scope
- **THEN** descendants may be traversed only while their effective paths remain
  within the approved subtree and operation

#### Scenario: Directory read does not imply recursive write

- **WHEN** an application has directory read/traversal consent and attempts
  recursive deletion
- **THEN** deletion is denied unless matching write authority for the requested
  destructive subtree operation exists

#### Scenario: Link target leaves approved subtree

- **WHEN** a recursive operation encounters a link target outside the approved
  directory subtree
- **THEN** the target is not accessed and a typed permission denial is returned
