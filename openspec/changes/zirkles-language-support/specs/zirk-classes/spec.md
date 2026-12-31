## MODIFIED Requirements

### Requirement: Promoted constructor parameters declare fields

A `construct` parameter carrying member modifiers SHALL declare the
equivalent attribute — same name, declared type, and written modifiers —
and SHALL assign `this.name = name` at the start of the constructor body,
after any `super(...)` call and after field initializers. The parameter
SHALL remain usable as an ordinary parameter inside the body, and the
resulting field SHALL be an ordinary field for member access, visibility,
dispatch, named construction arguments, and tool-provided symbol
information. A promoted `inmut` field SHALL be finalized by its generated
assignment under the same rules a hand-written constructor follows.

#### Scenario: Short and long forms are equivalent

- **WHEN** `construct(public name: String, public age: Int)` is used and
  the same class is written with explicit fields plus manual assignments
- **THEN** both forms produce instances indistinguishable in field layout,
  visibility, and behavior

#### Scenario: Modifier combinations

- **WHEN** `construct(private inmut id: UInt64)` is declared
- **THEN** the field is `private inmut` and readable only inside the class

#### Scenario: Promoted field access from another method

- **WHEN** a promoted field is read or written through `this.` inside a
  method other than its declaring constructor
- **THEN** it behaves like a field declared in the class body, without a
  warning

#### Scenario: Parameter still usable in the body

- **WHEN** a promoted parameter is referenced inside its own constructor
  body
- **THEN** it reads the argument value like any other parameter

#### Scenario: Promoted field receives no separate type default

- **WHEN** a class promotes `name: String` and `User("Ana")` runs
- **THEN** `name` holds `"Ana"` — the parameter argument is the field's
  initializer, not a type default overwritten later
