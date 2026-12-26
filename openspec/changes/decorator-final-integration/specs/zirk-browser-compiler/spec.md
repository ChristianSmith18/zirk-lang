## ADDED Requirements

### Requirement: Browser decorator support is explicit and non-silent

The browser compiler SHALL execute decorator expansion for every decorator matrix row marked browser-supported. A decorator form not supported by the browser compiler SHALL produce a stable capability diagnostic before the application is skipped, erased, or reported as successful. The browser compiler SHALL not grant decorators external or ambient effects.

#### Scenario: Browser-supported decorator executes
- **WHEN** browser compilation receives a decorator application in a supported matrix row
- **THEN** it applies the documented expansion and produces the same generated public API and observable behavior as the corresponding supported engine

#### Scenario: Browser-excluded decorator is applied
- **WHEN** browser compilation receives a decorator application in an excluded row
- **THEN** it returns the row's stable capability diagnostic and does not silently omit the application
