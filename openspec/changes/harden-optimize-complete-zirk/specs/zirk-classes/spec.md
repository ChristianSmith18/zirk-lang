## MODIFIED Requirements

### Requirement: Attributes, defaults, and projection behavior

Classes SHALL expose attributes and ordinary methods, SHALL NOT expose a property declaration, and SHALL use conventional `get_`/`set_` methods when accessors are desired. An attribute MAY declare an explicit default initializer `field: Type = expr;`; the expression SHALL NOT reference `this` and SHALL be evaluated in declaration order during construction, before the constructor body, only for fields the constructor does not assign. Attributes without an initializer SHALL receive their type default. Reading a reference-valued attribute SHALL deep-clone an independent value, while a whole class variable SHALL share identity and an attribute place SHALL mutate original storage.

#### Scenario: Attribute getter is ordinary method

- **WHEN** a class declares `get_name(): String` and a caller reads the name
- **THEN** the caller invokes `user.get_name()` and no `user.name` property dispatch is synthesized

#### Scenario: Nested reference projection

- **WHEN** `mut name = user.name` is evaluated and `name` is mutated
- **THEN** `user.name` observes the change because the read shares the String

#### Scenario: Field with explicit default

- **WHEN** `count: Int32 = 0;` is declared and a constructor does not assign `count`
- **THEN** the constructed instance has `count == 0`

#### Scenario: Constructor assignment wins over the default

- **WHEN** `count: Int32 = 0;` is declared and the constructor assigns `this.count = 5`
- **THEN** the constructed instance has `count == 5`

#### Scenario: Default cannot see the instance

- **WHEN** a field initializer references `this`
- **THEN** a diagnostic is emitted
