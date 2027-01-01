## 1. Manifest

- [ ] 1.1 Read and format `capability: "resource";`; reject an invalid resource, a repeated one, and a capability with and without resource.
- [ ] 1.2 Carry the resources of each package in the locked graph.

## 2. Question

- [ ] 2.1 Ask once at the start with `zirk run`; cover `y`, `n`, nothing missing, part missing, and no terminal.
- [ ] 2.2 The same in a compiled program, until it ends.
- [ ] 2.3 Show packages apart; verify that an approval is only for its requester.

## 3. Close

- [ ] 3.1 Document it in the handbook.
- [ ] 3.2 Run the full suite and `openspec validate --strict`.
