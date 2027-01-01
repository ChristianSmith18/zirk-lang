## Decisions

- **Explicit.** The specification forbids to infer a subtree from a path, so the manifest writes `/**`. Widening `"covers"` would change what people already approved.
- **Kept apart.** The approval is an operation scope whose operation is `*`, which no program can ask for. A file whose name is `**` is still one file.
- **What it covers.** Creating the folder, and creating, writing, replacing and removing what is in it. Links, locks and watchers stay apart, as the specification asks. Removing or moving the folder itself changes the one above it, so it is not included.
- **Moving out.** A file moved to another folder can be read there, so moving it takes reading and writing.
- **Real paths.** The folder is the part that exists, without links, followed by what does not exist yet. Each operation compares its own real path, so a link that appears later leads to another path and is not covered.
- **Not the whole disk.** The root of a disk is refused.
