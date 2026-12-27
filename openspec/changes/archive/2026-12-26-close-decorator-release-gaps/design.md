## Context

See `proposal.md` for motivation and scope. The compiler worktree currently contains the decorator implementation and documentation changes as uncommitted changes. The website synchronization script requires a committed source revision and a clean companion website checkout; it pins that exact revision and its public-content digests.

## Goals / Non-Goals

**Goals:**

- Publish the reviewed decorator documentation and status from an exact compiler commit.
- Confirm the companion website imports that revision and passes its content validation.
- Preserve the `.zpkg` v1 scope and make the closeout evidence auditable.

**Non-Goals:**

- Changing compiler implementation, decorator semantics, package format, or existing normative documentation.
- Adding remote package registries, publishing, signing, or additional decorator targets.
- Claiming 100% readiness solely because documentation or status files exist.

## Decisions

1. **Use the repository sync script as the only content import path.** It updates generated handbook content and source descriptors consistently. Manual website edits to generated content are excluded; only site-owned status copy may be edited after review.
   - Alternative considered: copy documents manually. Rejected because it can desynchronize pinned revisions, counts, and digests.
2. **Require committed compiler inputs and a clean site checkout before sync.** The script's source pin must correspond to a reviewable immutable commit, and the generated diff must be isolated from unrelated website work.
   - Alternative considered: sync from a dirty worktree. Rejected because the resulting source revision would not identify the content that was imported.
3. **Review status claims independently from mechanical synchronization.** If the compiler status evidence changed, inspect the site-owned status catalog, use a reviewed audit date, and ensure the wording matches validated implementation evidence. Do not infer implementation completeness from task checkboxes alone.
   - Alternative considered: accept generated status automatically. Rejected because the sync script does not review claims.
4. **Validate and commit the site separately.** Run website content tests/build after reviewing generated and site-owned changes, then record compiler and site revisions independently.

## Risks / Trade-offs

- [The source checkout or site checkout contains unrelated dirty changes] → Stop before sync; preserve unrelated work and resume only when the required checkout is clean.
- [The website status catalog overstates delivered support] → Compare each claim against the checked-in support matrix and focused evidence; retain partial status where evidence is missing.
- [Website content validation exposes drift or broken links] → Fix only the relevant website content and rerun validation before closeout.
- [The sync script requires a status audit date] → Select and document a date only after human review of the site-owned status copy.

## Migration Plan

1. Commit the already reviewed compiler documentation/status inputs in the owning compiler workstream; do not include unrelated changes.
2. Confirm the compiler source revision and that the companion website checkout is clean.
3. Run `./scripts/sync-website-content.sh`, adding `--audit-date YYYY-MM-DD` only when project-status evidence changed and after reviewing the date and site-owned status copy.
4. Inspect the website diff, run its content validation and build, then commit the website changes separately.
5. Record both revisions, validation commands/results, and any remaining decorator limitations. If a gate fails, leave the release closeout open and report the exact blocker.

Rollback consists of reverting the website-only commit; the compiler revision remains independently reviewable.
