## Why

A server asks for a permission each time it reaches a new operation, so the person answers several questions while it starts, or meets one hours later. Christian decided on 2026-12-31 that it asks for everything at once.

## What Changes

- `requires` may name the exact resource: `environment.read: "PORT";`.
- When the program starts, one question lists every named resource that is not approved yet. `y` approves exactly that list.
- A requirement without a resource keeps asking at the first use.

## Capabilities

### New Capabilities

- `runtime-permissions`: naming resources in `requires` and asking for them when the program starts.

## Impact

Manifest parser, package metadata, launcher and runtime. Manifests that exist keep their meaning.
