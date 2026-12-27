## ADDED Requirements

### Requirement: Publish validated packages through the CLI
The CLI SHALL expose `zirk publish` for package projects. The command SHALL validate the package identity, version, manifest, and public API; build and verify the source-free package artifact; obtain signing through an explicit credential provider; and publish through staged registry finalization. It SHALL reject application projects, invalid package metadata, untrusted registry configuration, and immutable-version conflicts with actionable diagnostics. It SHALL NOT print private signing material.

#### Scenario: Package is published successfully
- **WHEN** `zirk publish` runs in a valid package project with trusted registry configuration and usable signing credentials
- **THEN** it publishes a verified artifact and detached signature and reports the logical identity, version, digest, and registry

#### Scenario: Invalid project is not published
- **WHEN** package validation or artifact verification fails
- **THEN** the command exits unsuccessfully and no version becomes resolvable

#### Scenario: Application project attempts publication
- **WHEN** `zirk publish` runs in an application project
- **THEN** the command reports that publication requires a package project and performs no upload

#### Scenario: Credential failure is redacted
- **WHEN** signing credentials are missing, invalid, or inaccessible
- **THEN** the command exits unsuccessfully with an actionable diagnostic that contains no private key bytes
