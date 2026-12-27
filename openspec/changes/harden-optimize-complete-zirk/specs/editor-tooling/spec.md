## ADDED Requirements

### Requirement: Workspace compilers require confirmation

The extension SHALL use the installed compiler by default. It SHALL NOT execute a compiler, language server, or debugger located inside the open workspace until the user confirms that exact path for that workspace. Executable path settings SHALL have machine scope, so that a workspace cannot set them.

#### Scenario: Repository ships a compiler
- **WHEN** a workspace contains a compiler binary in its build directory and is opened
- **THEN** the extension uses the installed compiler and does not execute the workspace one

#### Scenario: Developer confirms a local build
- **WHEN** the user accepts the workspace compiler
- **THEN** the extension uses that path for that workspace and shows which compiler is active
