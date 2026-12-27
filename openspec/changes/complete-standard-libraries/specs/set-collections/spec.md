## ADDED Requirements

### Requirement: Set elements admit every composition of admitted components

`Set` elements SHALL accept nullable, tuple, enum, union, intersection, and structural compositions, nested to any depth within the declared layout limit, when every component has canonical equality, hashing, storage, and tracing. Equal elements SHALL hash equally in the native and interpreted engines. A composition with a resource, callable, `Dynamic`, or other component without canonical equality SHALL be rejected in semantic analysis with a diagnostic that names that component.

#### Scenario: Intersection of admitted members
- **WHEN** a `Set` uses an intersection whose members are all admitted
- **THEN** insertion, lookup, removal, and iteration work equally in both engines

#### Scenario: Nested composition
- **WHEN** a `Set` uses a tuple that contains a nullable union with a text alternative
- **THEN** equal contents held by distinct text values address the same entry

#### Scenario: Component without equality
- **WHEN** a composition contains a callable
- **THEN** the program is rejected with a diagnostic that names the callable component

### Requirement: Sets provide the remaining documented members

`Set` SHALL provide construction from values, `filter`, `map`, `to_list`, `to_array`, `clone`, and equality by membership. `filter` SHALL return a `Set`, and `map` SHALL return a `List` because its result may not be hashable. Results SHALL keep insertion order and be independent of the source.

#### Scenario: Construction with duplicates
- **WHEN** `Set(3, 1, 3)` is created
- **THEN** it iterates `3, 1`

#### Scenario: Mapping
- **WHEN** a set of two values is mapped to one equal result
- **THEN** the returned list holds that result twice
