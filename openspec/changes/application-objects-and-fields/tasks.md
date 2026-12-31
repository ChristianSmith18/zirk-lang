## 1. Errors found by the framework

- [x] 1.1 Read variadic decorator parameters; verify classes, text, and none.
- [x] 1.2 Apply numeric rules to fields; verify the constructor, assignments, increments, and the codec.
- [x] 1.3 Keep the built-in `Timer` for the libraries when a program declares its own.
- [x] 1.4 Accept an error class declared after the resource that names it.
- [x] 1.5 Fix what the tests showed: a class declared before the error it extends lost its methods; a checked assignment inside a `try` asked its function to declare the error; `Settings();` as a statement stopped the compiler; an artifact could not carry a private class.

## 2. Applications and fields

- [x] 2.1 Add `HTTPModule`; verify a shared provider, each scope, and a class out of reach with real requests.
- [x] 2.2 Add `builder.initialize_field`; verify each type, a missing value, several constructors, and its errors.
- [x] 2.3 Document both.

## 3. Close

- [ ] 3.1 Run the full suite and `openspec validate --strict`.
