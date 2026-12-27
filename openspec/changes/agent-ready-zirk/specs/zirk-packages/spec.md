## ADDED Requirements

### Requirement: Compare two versions of a package

`zirk package compare OLD NEW` SHALL compare two project directories or package artifacts and report added, removed, and changed public declarations, required capabilities, native declarations, and `unsafe` operations, in readable and versioned JSON form. It SHALL NOT run code from either version. It SHALL state what it could not compare instead of reporting no change.

#### Scenario: Update that adds authority
- **WHEN** the new version requires `network.connect` and the old one did not
- **THEN** the report lists the added capability before any API change

#### Scenario: Internal change only
- **WHEN** only private function bodies differ and use the same authority
- **THEN** the report shows no public, capability, native, or `unsafe` change and says that implementation code changed
