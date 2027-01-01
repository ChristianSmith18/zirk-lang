## 1. Names

- [x] 1.1 Leave out the names in `--release`, and keep them with `--debug-info` and without `--release`.

## 2. What the runtime names

- [x] 2.1 Reach the network from the executor through hooks.
- [x] 2.2 Read known property names without the Unicode tables.
- [x] 2.3 Leave out the backtraces of the smallest program. The engine of tasks stays: it also ends the program and attends signals.
- [x] 2.4 Give the operations of cookies, of the HTTP client, of the HTTP server and of TLS their own entry.
- [x] 2.5 Take the characters of a host name from the tables of `idna`, without a pattern.
- [x] 2.6 Encode the responses of a server with gzip, without the Brotli encoder.

## 3. Libraries

- [x] 3.1 Leave out the methods that no call can reach.
- [x] 3.2 List the declarations of an installed library with `zirk api`.

## 4. Verification

- [ ] 4.1 Measure size and speed before and after: a text, JSON, an HTTP server and the eight programs of the comparison.
- [x] 4.2 Fix the largest size of the smallest program in a test.
- [ ] 4.3 Run the full suite and `openspec validate --strict`.
