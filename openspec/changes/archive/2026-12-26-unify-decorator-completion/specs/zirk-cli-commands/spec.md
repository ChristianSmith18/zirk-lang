## ADDED Requirements

### Requirement: Package publication has an explicit verified CLI workflow
The CLI SHALL expose package publication with an explicit registry and signing-key identity and a supported credential input. It SHALL validate project kind, package metadata, public API, built artifact, signing identity, and registry trust before finalization. Output SHALL report package identity, version, digest, and registry result without revealing private material.

#### Scenario: Valid package is published
- **WHEN** a valid package is published with a trusted credential and configured registry
- **THEN** the CLI reports the immutable package identity/version and artifact digest only after registry acceptance

#### Scenario: Invalid package or credential is supplied
- **WHEN** package validation, trust, artifact verification, or signing fails
- **THEN** the CLI returns a non-zero result and no version becomes resolvable

#### Scenario: Unknown or secret-bearing option is supplied
- **WHEN** a caller passes an unsupported option or attempts to provide private key bytes directly on the command line
- **THEN** the CLI rejects the request without echoing secret input or publishing an artifact
