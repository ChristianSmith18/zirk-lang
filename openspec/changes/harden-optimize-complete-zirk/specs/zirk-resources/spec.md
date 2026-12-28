## MODIFIED Requirements

### Requirement: Resource lifetime and dependency are enforced
Resources managed by a scope SHALL NOT escape through a return, collection, object, closure, or task unless explicitly transferred under a supported contract. Dependent resources SHALL not outlive parents. Provable abandonment SHALL be a compile-time error; dynamic closed/transferred misuse SHALL produce typed runtime failure rather than undefined behavior.

#### Scenario: Resource projected from a container
- **WHEN** code attempts ordinary extraction of a non-cloneable resource
- **THEN** compilation fails and suggests a responsibility-moving operation such as `take`
