## 1. Manifest

- [x] 1.1 Read and format `capability: "resource";`; reject an invalid resource, a repeated one, and a capability with and without resource.
- [x] 1.2 Carry the resources of each package in the locked graph.

## 2. Question

- [x] 2.1 Ask once at the start with `zirk run`; cover `y`, `n`, nothing missing, part missing, and no terminal.
- [x] 2.2 The same in a compiled program, until it ends.
- [x] 2.3 Show packages apart; verify that an approval is only for its requester.

## 3. Close

- [x] 3.1 Document it in the handbook.
- [ ] 3.2 Run the full suite and `openspec validate --strict`.
