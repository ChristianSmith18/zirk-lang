## ADDED Requirements

### Requirement: A name may lead to a private network only when its approval says so
A `network.connect` resource of `requires` with `private` before an origin that has a name SHALL allow that name to lead to a private network or to the same computer. The question SHALL say so. Without it, a name that leads there MUST be refused, and the warning SHALL say what to write. The addresses where a cloud gives its credentials MUST stay refused in every case, and so MUST every other address that is not public.

#### Scenario: The database of a private network
- **WHEN** `network.connect: "private tcp://db:5432"` is approved and `db` is `10.0.0.5`
- **THEN** the program connects

#### Scenario: The same name without the word
- **WHEN** `tcp://db:5432` is approved and `db` is `10.0.0.5`
- **THEN** the connection is refused before opening the socket, and the warning names the form with `private`

#### Scenario: The credentials of a cloud
- **WHEN** an approved private name leads to `169.254.169.254`
- **THEN** the connection is refused

#### Scenario: Another name or port
- **WHEN** the program connects to another name or port of the same network
- **THEN** it needs its own approval
