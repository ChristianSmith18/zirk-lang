## 1. Classes that are only data

- [ ] 1.1 Read and write them without `JSONCodec`; a missing field is an error that can be caught.
- [ ] 1.2 Accept them in `@Body`.
- [ ] 1.3 Refuse an implicit constructor that leaves an object without value.

## 2. Validation

- [ ] 2.1 `ValidationError` with every failure, when creating, assigning and reading JSON.
- [ ] 2.2 `@Strict`.
- [ ] 2.3 The rules of the library, `message` and `each`.
- [ ] 2.4 `Validator<T>`, `@Validate` and `validate.check`.

## 3. Transformation

- [ ] 3.1 `@Name`, `@InputOnly`, `@OutputOnly`, `@Ignore`; verify that an input-only field does not appear when printing, comparing messages or encoding by any other path.
- [ ] 3.2 `@Trim`, `@Lowercase`, `@Uppercase`, `@Transform`.
- [ ] 3.3 `from_json`, `to_json`, `list_from_json`, `from_object`, `to_object`.

## 4. Close

- [ ] 4.1 Document both modules.
- [ ] 4.2 Run the full suite and `openspec validate --strict`.
