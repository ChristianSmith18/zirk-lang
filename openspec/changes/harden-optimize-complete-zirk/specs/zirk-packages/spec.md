## ADDED Requirements

### Requirement: A source dependency is compiled from its sources

The compiler SHALL compile a Git, path, vendored-directory, or workspace dependency from its sources, including a generator it provides, and SHALL ignore precompiled files in its tree. Precompiled files SHALL be read only from a package the package manager materialized from a `.zpkg` named by the resolved lock entry. Every build SHALL check those files against that artifact, for direct and transitive dependencies.

#### Scenario: Source dependency with precompiled files in its tree
- **WHEN** a path or Git dependency also carries precompiled files
- **THEN** the program is built from the dependency's sources

#### Scenario: Materialized file differs from the locked artifact
- **WHEN** a materialized file of a direct or transitive artifact dependency differs from the artifact
- **THEN** the build stops and names the difference

#### Scenario: Transitive dependency installed from a registry or artifact
- **WHEN** a source dependency depends on a registry, Git, or `.zpkg` package
- **THEN** the build takes it from the cache of the project being built

### Requirement: A package is linked with the content it was compiled against

A `.zpkg` SHALL record the version and content fingerprint of every dependency, direct and indirect, whatever its source. Resolution and linking SHALL refuse a different version or content and name both. A package without the record that has a dependency not covered by its linked modules SHALL be refused with a request to rebuild it.

#### Scenario: Another content is resolved
- **WHEN** a project resolves other content of a dependency than a package was built against
- **THEN** installing and building stop, naming the package, the dependency and both contents

### Requirement: A path dependency is announced when an artifact is created
Creating or publishing an artifact of a package that names a dependency by a path SHALL warn, naming the dependency, its locator, and what a consumer has to do.

#### Scenario: A directory dependency
- **WHEN** a package that names a dependency by a directory path is packaged
- **THEN** the artifact is created and a warning says a consumer cannot resolve that directory

#### Scenario: Installing such an artifact
- **WHEN** a project installs an artifact that names a directory it cannot resolve
- **THEN** installing stops, naming the package, the dependency and what to do

### Requirement: Requests for one package agree

Resolution SHALL refuse two requests for one package that name different Git commits, paths, registries, or integrity values, naming both importers.

#### Scenario: Two revisions
- **WHEN** two importers ask for revisions of one repository that name different commits
- **THEN** resolution stops and names both importers and both revisions

#### Scenario: One commit written two ways
- **WHEN** two importers name one commit by tag, branch, or commit identifier
- **THEN** resolution succeeds
