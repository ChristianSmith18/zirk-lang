# Grammar Summary

A source file contains declarations and imports. Blocks use braces; parser semicolons may be omitted when unambiguous, while formatting writes them. Declarations include bindings, functions, object/data types, contracts, implementations, decorators, and published declarations.

Decorator grammar includes `fn dec Name(parameters) { target-blocks }`, `repeatable fn dec`, `@Name`/`@Name(arguments)`, and optional `requires decorators [...]`, `before decorators [...]`, and `after decorators [...]`. Target blocks are limited to `class`, `attribute`, `function`, `method`, and `parameter`. Transform and wrapper variants use ordinary exact-arity match patterns; repeatable `applications` is never introduced implicitly.

Inside `class`, `abstract class`, `contract`, and `trait` bodies, members use no `fn`: a method is `name(params): Return { ... }` and a field is `name: Type;`. A member prefix may carry `#` markers (`#override` is the defined one), then modifiers (visibility, `static`, `abstract`, `final`, `mut`, `inner`). `final` seals a class against `extends` or a method against override. `class Nested {}` declares a static nested class, `inner class` captures the enclosing instance, and `class` is also a valid statement inside a body for a block-scoped local class. `fn` remains only for top-level functions, function types, `fn dec`, `unsafe fn`, and `extern "C" fn`.

Expressions include literals (including `re'pattern'` regex literals), names,
calls, member/index access, lambdas with optional leading `fn`, unary, binary and
conditional operators, `if`, and `match`. Statements include
expression/declaration forms, braced or single-statement `if`, traditional
`for`, `for ... in`, `while`, `do ... while`, control transfer, `try`, and unsafe
or concurrent constructs.

A pipe, `value |> step`, is left-associative and binds looser than every
operator except assignment. A step is a call, which receives the value as its
first argument, or a callable.

Low-level syntax includes `unsafe { ... }`, `unsafe fn`, and irreversible
`commit { ... }` regions inside unsafe. Delivered concurrency syntax includes
`concurrent { ... }`, `spawn expression`, `parallel { ... }`, and
`parallel for`. The former `task`, `await`, `select`, cancellation-shield, and
`thread` constructs are not part of the current grammar.
`commit` is invalid outside unsafe, and reversible unsafe regions cannot suspend
or spawn concurrent work.

Failure syntax includes `throws T | U`, `throw expression`, exact `throw;`
inside catch, `try`, guard-free `catch Type(binding)` patterns, and `finally`.
Resources use `match acquisition with binding`, including grouped acquisition.
Applications and packages declare capabilities in one finite `requires` block. The removed `permissions`, `compile_permissions`, and `during` forms are diagnosed during migration/validation.

Ranges use `start..end`, `start..=end`, `start..end:step` or
`start..=end:step`; non-literal bounds and steps use `{...}`. Range construction
does not use `.reverse()`. Slices use `[start:end:step]`. Multiple patterns use comma before
one shared `=>` body. Traditional enums may map cases with `->`; algebraic enum
patterns may destructure nested enum payloads and tuples. This summary does not replace the
machine-readable grammar or its complete precedence and recovery rules.

Type expressions include names, generic application (`List<String>`), fixed
arrays (`Decimal[4]`), tuples (`Tuple(String, Int)`), unions (`A | B`), nullable
shorthand (`T?`), and callable types (`Function(P...) => R`, preferably
`Fn(P...) => R`). Conversion uses type construction syntax. Concrete classes
use `extends`; contracts, traits, and state-free abstract requirement classes
use `implements`. Postfix assignment targets must be places; indexed or sliced
assignment obeys permissions and equal-width replacement rules.

Tuple values use `(a, b)` and constant `result.n` access. Match has no guards,
is exhaustive over closed domains in both forms, and unpacks algebraic enums
only inside match. Slice components may be omitted; explicit bounds remain
strict and a slice is a new collection that holds the same elements.

---

**Previous:** [← Literals](04-literals.md) · **Next:** [ Attributes and Decorators](06-attributes-and-decorators.md)


`contract` declarations may require properties and operations. `record` and `interface` declarations have been removed and are reported with migration diagnostics. Object literals support identifier keys, quoted keys, interpolated quoted keys, and computed access with `object[key]`.
