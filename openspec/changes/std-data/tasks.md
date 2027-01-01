## 1. Classes that are only data

- [x] 1.1 Read and write them without `JSONCodec`; a missing field is an error that can be caught.
- [x] 1.2 Accept them in `@Body`.
- [x] 1.3 Refuse an implicit constructor that leaves an object without value.

## 2. Validation

- [x] 2.1 `ValidationError` with every failure, when creating, assigning and reading JSON.
- [x] 2.2 `@Strict`.
- [x] 2.3 The rules of the library, `message` and `each`.
- [x] 2.4 `Validator<T>`, `@Validate` and `validate.check`.

## 3. Transformation

- [x] 3.1 `@Name`, `@InputOnly`, `@OutputOnly`, `@Ignore`; verify that an input-only field does not appear when printing, comparing messages or encoding by any other path.
- [x] 3.2 `@Trim`, `@Lowercase`, `@Uppercase`, `@Transform`.
- [x] 3.3 `from_json`, `to_json`, `list_from_json`, `from_object`, `to_object`.

## 4. Close

- [x] 4.1 Document both modules.
- [ ] 4.2 Run the full suite and `openspec validate --strict`.
