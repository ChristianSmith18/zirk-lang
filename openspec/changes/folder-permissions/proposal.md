## Why

A server that saves what people upload writes files with new names. An approval is for one exact path, so each file is asked for again, and in production nobody answers. Christian approved a permission for a folder with everything in it on 2027-01-01.

## What Changes

- A manifest can name a folder with everything in it: `filesystem.write: "covers/**"`.
- The question says it with the real path, once, and again only when the manifest names another folder.
- It holds the same for `zirk run`, for an approved program and for `/etc/zirk/permissions`.
- `"covers"` keeps its meaning, so no saved approval becomes wider.

## Impact

`zirk-runtime-core` (the form and the folder), `zirk-runtime` (the checks), `zirk-cli` (manifest, approval and inspection), and the handbook.
