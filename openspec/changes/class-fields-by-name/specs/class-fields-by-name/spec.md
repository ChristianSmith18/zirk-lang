## ADDED Requirements

### Requirement: Fields by name
A top-level class without a constructor and without a base class SHALL receive its public fields by name, in any order.

#### Scenario: Some fields have a value
- **WHEN** a class has `name: String`, `price: Int32` and `tag: String = "none"`, and the program writes `Item(price: 5, name: "lamp")`
- **THEN** the object has both values and `tag` is `"none"`

#### Scenario: Without names
- **WHEN** the program writes `Item("lamp", 5)`
- **THEN** the compiler reports that the fields are given by name

### Requirement: Required fields
Leaving out a public field that has no value in the class and cannot be `null` MUST be a compile error that names the field.

#### Scenario: A field is missing
- **WHEN** the program writes `Item(name: "lamp")`
- **THEN** the compiler reports `price`

#### Scenario: A decorator fills the fields
- **WHEN** the fields of a class are filled by decorators such as `@Env`
- **THEN** `Settings()` compiles
