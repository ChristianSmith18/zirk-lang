# CLI

The implemented CLI includes `init`, `new`, `add`, `remove`, `lint`, `doc`, `run`, `build`,
`check`, `test`, `bench`, `format`, `migrate`,
`package create|verify`, `publish`, dependency resolution commands, and
`permissions inspect|diff|approve|revoke|history`.
Other documented Zirk 1.x commands remain subject to the feature status
catalog.

## Local package artifacts

```sh
zirk package create [PROJECT] --output FILE.zpkg
zirk package verify FILE.zpkg
```

Version 1 uses a 48-byte `ZPKG` header (little-endian format version and index
length, zero flags, and a 32-byte SHA-256 integrity root), followed by a
canonical JSON index and path-sorted uncompressed entries. Verification checks
the root, per-entry digests, normalized paths, bounded sizes, manifest/API/IR/
source-map/provenance schemas, and provenance references before exposing a
package. Limits are 4 MiB for the index, 100,000 entries, 64 MiB per entry,
512 MiB total content, and 1,024 UTF-8 bytes per path. Local `path:` references
to `.zpkg` files retain the package's logical identity and lock the verified
artifact digest. Registry packages use the same import syntax and are verified
against a detached signature, registry trust policy, identity/version, and raw
artifact digest before decoding. Local-directory, Git, and HTTPS registry transports implement signed publish/install; HTTPS client behavior and yank/unyank are covered by loopback TLS fixtures. Independently hosted HTTPS interoperability remains unverified.

```sh
zirk publish [--registry NAME] --key-id ID --signing-key FILE
zirk yank [--registry NAME] PACKAGE@VERSION
zirk unyank [--registry NAME] PACKAGE@VERSION
```

`publish` validates the package, signs its `.zpkg` bytes with an owner-only
Ed25519 PKCS#8 key file, and publishes the artifact and detached signature as
an immutable version. Configure endpoints in
`~/.config/zirk/registries.conf` and trusted public keys in
`~/.config/zirk/registry-trust.json`. Locks pin registry identity, artifact
digest, and key ID; ordinary locked installs do not silently rebind trust.
Same-digest retries are idempotent, conflicting bytes are rejected, and
interrupted staging remains invisible. The private signing key is never
printed by the CLI.

## Initialize a project

```bash
zirk init
zirk init -y
```

Interactive mode asks one question at a time and shows each default. Enter
accepts the default; optional metadata and target lists can be left blank.
`-y` selects application type, a directory-derived name, version `0.1.0`,
entry `src/main.zrk`, and source root `src`. It works without a terminal.
Neither mode overwrites `.zkinit` or creates source files.

## Create a project

```bash
zirk new <name>
```

Creates the directory `<name>` with an application manifest, `src/main.zrk`, a
module it imports, one test and a `.gitignore`, so that `zirk run` and
`zirk test` work inside it. The name is one directory name; a directory that
exists and is not empty is refused. The project appears whole or not at all.

## Lint sources

```bash
zirk lint [--json] [--fail-on=warning|error] [path]...
```

`lint` reads the `.zrk` files under each path, the current directory by
default, without their dependencies and without running them. A file that does
not parse gets its syntax errors. Findings are warnings in the same form as
`check` diagnostics, and by default any of them gives a nonzero status.

| Rule | Reports |
| --- | --- |
| `unused-binding` | a `mut` or `inmut` name that is never read; `_name` is exempt |
| `unused-import` | an imported name the file never mentions; an import kept only for a file of the project with decorators or file-scope statements is exempt |
| `empty-catch` | a `catch` with no statements and no comment saying why |

`// lint: allow(rule, rule)` allows those rules on its line, or on the next one
when the comment stands alone. A suppression that hides nothing is reported as
`unused-suppression`.

## Document a project

```bash
zirk doc [--all] [--out <directory>] [project]
```

`doc` writes `build/doc/index.html`, one static page with the signature and
documentation comment (`/** ... */` or `///`) of each shared declaration;
`--all` includes the rest. Test files are left out. The sources are only
parsed. The page has no scripts and loads nothing; source text is escaped, and
`[label](address)` in a comment becomes a link only for `http` and `https`.

## Run declared framework generators

```bash
zirk generate [PROJECT]
zirk generate [PROJECT] --check
```

Generation is explicit: ordinary `check`, `build`, and `run` do not execute
project generators. The command requires the project's `zirk.lock`, verifies
the exact locked package, takes its portable IR from the verified artifact or
compiles a source package, reads only manifest-declared
inputs, and runs the exported generator in the bounded compile-time profile.
Output paths, file count, and total bytes are checked before publication.
Generated roots are staged and replaced as a rollback-capable batch;
`--check` executes the generator and verifies its fingerprint and file hashes
without writing files. Generator functions use the `generate_<id>` export and
return the versioned JSON file bundle described in the project generator
specification.

## Run an application

```bash
zirk run
zirk run src/dev.zrk
```

Without a source path, `run` discovers the nearest application `.zkinit` and
executes its configured/default entry. A source path selects the entry for
that invocation while preserving its project dependencies, lockfile, globals,
and requirements. A standalone file uses standalone import rules. Source entry
files execute file-scope statements; no user `fn main` is required.

`check` analyzes without generating code, `build` produces artifacts without
running the application, and `run` builds and starts it. Without a file, the
program takes the name of the project: `build/<name>`, with `_` in place of its
dots, because macOS does not start some names that have an ending. Target selection uses
the explicit CLI `--target`, then an application's `build_targets` list, then
host detection; `run` always chooses the host target.

## Run again on every change

```bash
zirk watch
zirk watch src/dev.zrk
```

`watch` takes the same path as `run`. It builds the program, starts it, and
does both again when one of the files it was built from changes, or its `.env`,
until Ctrl-C. `zirk watch --help` lists the options.
On macOS, a server receives some changes without starting again.

- A build that fails reports its errors and leaves the previous version running.
- The previous program gets the signal to end, and has five seconds to finish
  its work. What it held in memory is lost.
- Permissions are those of `run`: the same questions, and the same saved
  answers.
- On macOS the program is loaded in memory without linking an executable, so it
  starts sooner. Its files in `build` cannot be run by themselves; use `build`
  for that.

It needs macOS or Linux.

## Release builds

```bash
zirk build --release app.zrk
zirk run --release app.zrk
```

`build` and `run` accept `--release`, which runs the LLVM `default<O2>` pipeline
over the program before emitting it. Without the option no optimization passes
run. A release build reports the same output and failures as the default build.

## Permission commands

`permissions inspect` and `diff` show the dependency requirement tree and exact
saved resource scopes. `history` shows authenticated approval and revocation
events. `revoke` invalidates the saved project record. `approve` does not mint a
blanket grant: first-use consent is requested at the operation with a `y/n`
prompt. A noninteractive protected operation fails closed and can be handled by
Zirk code.

---

**Previous:** [← Diagnostics](07-diagnostics.md) · **Next:** [Formatter](09-formatter.md)
