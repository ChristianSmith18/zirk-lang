# Decorator Release Evidence

Evidence collected in the `proposal/remaining-decorator-capabilities` worktree
on 2026-11-02. This record distinguishes local test and fixture results from
independent hosted interoperability. The supported feature boundaries live in
[`DECORATOR_SUPPORT_MATRIX.md`](DECORATOR_SUPPORT_MATRIX.md).

## Workspace and focused tests

| Command | Result |
| --- | ---: |
| `cargo test --workspace -- --test-threads=1` | 3,886 passed, 18 ignored, 0 failed; 98 suites; 1,242.78 s |
| `cargo test -p zirk-parser -p zirk-sema -p zirk-decorators -p zirk-package-core -p zirk-browser -- --test-threads=1` | 1,295 passed, 1 ignored; 17 suites; 131.91 s |
| `cargo test -p zirk-cli --test registry_delivery --test zpkg_artifacts --test decorator_wrappers --test decorator_wrapper_parity --test decorator_catalog -- --test-threads=1` | 47 passed; 5 suites; 91.23 s |
| `cargo test -p zirk-cli --lib https_` | 11 passed; 104 filtered out |
| `cargo test -p zirk-browser --test package_import` | 1 passed |

The focused CLI set includes native/interpreter wrapper parity, generated API
catalog checks, signed local/Git delivery, corruption, and reproducible `.zpkg`
creation. Browser package import tests use signed inputs and trust bindings
supplied in memory. The full workspace run includes the registry fault suite;
none of these tests contacts an external registry.

## Demos and browser checks

- Typed generated API: `demo/59-decoradores-generacion-completa.zrk` ran and
  printed the generated field, method, contract, and descriptor values.
- String validator: `demo/51-decorador-atributo.zrk` ran successfully.
- Numeric validators: `demo/fixtures/54-parametro-numerico-matriz.zrk` ran;
  the out-of-family negative fixture failed with the expected `E0497`.
- Repeatable wrappers: `demo/58-decoradores-repetibles-todas-las-capas.zrk` and
  `demo/fixtures/56-runtime-wrapper-nested-aggregate.zrk` ran successfully.
- Signed producer/consumer: `demo/60-signed-decorator-package/run.sh` created
  an ephemeral key and local registry, removed producer source, installed the
  signed artifact, and printed `generated id: 0` and `answer: 42`.
- HTTPS publish retry and yank/unyank passed against an in-process TLS server
  using test-owned certificates and fake credentials. Hosted interoperability
  was not attempted.
- Browser signed package import passed with generated declarations, supported
  generic templates, and transitive calls; the browser makes no registry or
  storage request.
- `./scripts/audit-browser-dependencies.sh` and
  `cargo check -p zirk-browser --target wasm32-unknown-unknown` passed.
- The reproducible browser package built and behavior-matched before/after
  `wasm-opt -Oz` at compiler revision `9e50c885`. `verify-browser-package.sh`
  passed provenance and behavior checks. Size: 11,598,305 raw, 3,669,897 gzip,
  2,544,728 Brotli bytes. All three are below hard errors, with reviewed
  warning-budget notices. The audit script was corrected to recognize the exact
  native runtime crate and permit the shared `zirk-runtime-core` crate; test-only
  native file I/O is excluded from its production-source check.

## Quality gates

- `cargo fmt --all --check` passed.
- `./scripts/check-format.sh` passed: 496 canonical examples, 124 skipped
  fragments.
- `cargo clippy --workspace --all-targets -- -D warnings` passed after fixing
  the redundant constant-type condition, package-core item ordering, needless
  borrows, and documenting the explicit signed-publication parameter boundary. The browser audit also now distinguishes the allowed `zirk-runtime-core` shared crate from the forbidden native `zirk-runtime` crate and excludes test-only host I/O while checking production sources.
- `python3 scripts/generate-decorator-status.py --check` passed; overall status
  remains `partial`.
- `openspec validate complete-remaining-decorator-capabilities --strict` and
  `git diff --check` passed.

The browser package was built against the committed compiler implementation
revision above; the subsequent evidence/checklist commit changes documentation
only. The public status
remains partial: browser non-generic IR linking, generic constructors, generic
contract methods, and independent hosted HTTPS interoperability remain outside
verified support.
