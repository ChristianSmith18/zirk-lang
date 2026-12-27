## Why

The native decorator implementation, wrapper and package edge cases, focused verification, and compiler documentation are already tracked as complete in the existing changes. The remaining explicit closeout item is to publish the current documentation and status to the companion website from a committed compiler revision and verify that the site no longer presents stale decorator information.

## What Changes

- Synchronize the committed decorator documentation and project status into `../zirk-lang-site` using the repository's documented workflow.
- Review and validate the resulting website changes, including generated content, pinned source revision, checksums, and the site-owned status catalog where applicable.
- Record the compiler and website revisions and the exact validation evidence for the decorator release closeout.
- Keep the already agreed `.zpkg` v1 scope (typed API, portable IR, documentation, and provenance). Remote registries, publication, and signing are not part of this closeout.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

None. This is a documentation publication and release-evidence change; it does not change decorator semantics or package behavior.

## Impact

- `../zirk-lang-site`: generated handbook/status content, source revision metadata, and any reviewed site-owned status copy.
- `./scripts/sync-website-content.sh` and the website repository's content validation/build workflow.
- No compiler source, public API, or normative language behavior is changed.
