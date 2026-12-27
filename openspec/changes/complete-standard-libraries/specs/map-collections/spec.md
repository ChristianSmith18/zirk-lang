## ADDED Requirements

### Requirement: Map keys admit every composition of admitted components

`Map` keys SHALL accept nullable, tuple, enum, union, intersection, and structural compositions, nested to any depth within the declared layout limit, when every component has canonical equality, hashing, storage, and tracing. Equal keys SHALL hash equally in the native and interpreted engines. A composition with a resource, callable, `Dynamic`, or other component without canonical equality SHALL be rejected in semantic analysis with a diagnostic that names that component.

#### Scenario: Intersection of admitted members
- **WHEN** a `Map` uses an intersection whose members are all admitted
- **THEN** insertion, lookup, removal, and iteration work equally in both engines

#### Scenario: Nested composition
- **WHEN** a `Map` uses a tuple that contains a nullable union with a text alternative
- **THEN** equal contents held by distinct text values address the same entry

#### Scenario: Component without equality
- **WHEN** a composition contains a callable
- **THEN** the program is rejected with a diagnostic that names the callable component

### Requirement: Maps provide the remaining documented members

`Map` SHALL provide construction from entries, checked `m[key]`, `get_or_insert_with`, `filter`, `map_values`, `to_list`, `to_array`, `clone`, and equality by mappings. `m[key]` SHALL raise a catchable lookup error for an absent key. `get_or_insert_with` SHALL run its factory only when the key is absent and SHALL leave the map unchanged when the factory throws. Results SHALL keep insertion order and be independent of the source.

#### Scenario: Absent key
- **WHEN** `m[key]` reads a key that is not present
- **THEN** it raises a catchable lookup error

#### Scenario: Factory runs once
- **WHEN** `get_or_insert_with` is called twice for one absent key
- **THEN** the factory runs once and both calls return the same value

#### Scenario: Repeated entry
- **WHEN** a map is constructed from entries with a repeated key
- **THEN** it holds the last value at the first position
