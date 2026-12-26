## 1. Prepare the authoritative compiler source

- [ ] 1.1 Review the decorator support matrix, semantics, handbook, feature status, limitations, and roadmap against the completed decorator implementation evidence; record any stale or unsupported claim and verify the reviewed compiler document set is explicit.
- [ ] 1.2 Commit only the reviewed compiler documentation/status changes needed for the website sync, preserving unrelated worktree changes; verify the compiler checkout is clean and record the source revision.

## 2. Synchronize the companion website

- [ ] 2.1 Confirm `../zirk-lang-site` is clean and run `./scripts/sync-website-content.sh` from the compiler repository; if status evidence changed, review the site-owned status catalog and pass an explicitly reviewed `--audit-date YYYY-MM-DD`; verify the sync records the exact compiler revision and updates expected digests/counts.
- [ ] 2.2 Review the complete website diff, including generated handbook files, source descriptors, checksums, and any site-owned status copy; verify no unrelated website changes or unsupported decorator completeness claims are included.

## 3. Validate and close out

- [ ] 3.1 Run the website repository's content tests and production build, plus `git diff --check` in both repositories; verify all commands pass and the website content matches the committed compiler source.
- [ ] 3.2 Commit the validated website changes separately from the compiler repository; verify both worktrees are clean and record the compiler revision, website revision, sync command, validation results, and any remaining feature limitations in the release evidence.
