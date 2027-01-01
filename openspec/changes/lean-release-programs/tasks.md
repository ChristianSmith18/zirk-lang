## 1. Names

- [x] 1.1 Leave out the names in `--release`, and keep them with `--debug-info` and without `--release`.

## 2. What the runtime names

- [x] 2.1 Reach the network from the executor through hooks.
- [x] 2.2 Read known property names without the Unicode tables.
- [ ] 2.3 Leave out what the smallest program still carries: tasks, threads and backtraces.

## 3. Libraries

- [x] 3.1 Leave out the methods that no call can reach.
- [x] 3.2 List the declarations of an installed library with `zirk api`.

## 4. Verification

- [ ] 4.1 Measure size and speed before and after: a text, JSON, an HTTP server and the eight programs of the comparison.
- [x] 4.2 Fix the largest size of the smallest program in a test.
- [ ] 4.3 Run the full suite and `openspec validate --strict`.
