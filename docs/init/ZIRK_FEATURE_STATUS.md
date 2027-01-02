# Zirk feature status catalog

This is the single source of truth for the implementation status of every
language feature that has an owning phase in the roadmap. Other documents
(`README.md`, `docs/init/ZIRK_ROADMAP.md`, `docs/init/ZIRK_AGENT_PROMPT.md`,
`docs/decisions/README.md`) link here instead of restating the same
enumeration.

Status values for the pipeline columns:

- **yes** — the stage is fully implemented for the feature's scoped delivery.
- **partial** — the stage works for the subset the change actually shipped, with
  known gaps documented in the *Notes* column.
- **no** — the stage is not implemented; the feature is still gated by a
  `NOT_IMPLEMENTED` (parser), `NOT_LOWERED` (IR), `PENDING_FEATURE`
  (checker), or equivalent diagnostic.

The evidence for each row is the relevant active or archived OpenSpec change, the
automated tests, or the source file that gates the feature. A row is updated
only when the same change that changes the code also updates this file.

Last reviewed for `harden-optimize-complete-zirk`, **2026-12-30**. Corpus programs named below run in `the_valid_corpus_compiles_and_produces_the_expected_output` (`crates/zirk-cli/tests/end_to_end.rs`).

## Browser-hosted interpreter tooling

`add-browser-ir-interpreter` adds an optional, versioned WASM tooling package,
not a Zirk target. It executes verified IR for scalar and text values, exact
Decimal through `zirk-runtime-core`, closures, collections, regex, temporal
values, the object model (classes, inheritance, abstract classes, contracts,
traits, static and nested classes, generic classes, dynamic objects, enums, typed
exceptions) and bounded output. The package contract has deterministic compiler,
capability, runtime, and resource-limit responses.

The conformance evidence is the native end-to-end corpus: each valid program
reproduces its native output in the browser or is a listed capability exclusion
(concurrency, timers, ambient clocks, `parallel`, channels, pointers, native
slices, `unsafe` journals, `Pin`/`Dependent`, resource transfer, job handles,
`std.sync` primitives, managed background work, native
filesystem, sockets and HTTP transport) or exceeds the browser heap limit
(`native_corpus_runs_in_the_browser_or_is_explicitly_excluded`); deep `clone()` runs on the interpreter heap. Object-model coverage is catalogued in
[`browser-oop-coverage.md`](../browser-oop-coverage.md). `run` can also return an opt-in, bounded, read-only execution trace of object
events (ADR-022). Native effects and multi-file/package execution remain
outside the browser baseline. The exhaustive
policy is [`browser-interpreter-support-matrix.md`](../browser-interpreter-support-matrix.md);
no native feature becomes browser-available merely because its frontend or
native backend is delivered.

---

## Legend

| Phase | Meaning |
|---|---|
| 0 | Decisions before writing code (ADRs, workspace, toolchain). |
| 1 | Minimal end-to-end pipeline. |
| 2 | Core language surface. |
| 3 | Objects and the type system. |
| 3b | Complete scalars, conversions and text. |
| 4 | Failure, callable completion and memory. |
| 4a | Expected errors (`Result<T,E>`). |
| 4b | Exceptions (`throws`/`try`/`catch`/`finally`). |
| 4c | Deterministic resources (`Resource<E>`, `match ... with`). |
| 4d | Callable and binding completion. |
| 4e | Managed memory and unsafe boundaries. |
| 5 | Concurrency and parallelism. |
| 6 | Project system and CLI. |
| 7 | Standard library. |
| 7b | Functional style and generators. |

---

## Phase 0 — Decisions

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `std.collections` import facade | yes | yes | yes | yes | yes | yes | Bundled `package.zrk` re-exports the canonical compiler-owned collection type names without wrapper identities. CLI source test imports all nine families and exercises List, Map, Set, Array, Range, Deque, Queue, Stack, and PriorityQueue operations; unqualified built-in spellings retain their existing resolution. |
| LLVM 20.1 toolchain pin | yes | yes | yes | yes | yes | yes | `ADR-001`; CI on all four active platforms. |
| `zirk-runtime` as staticlib | yes | yes | yes | yes | yes | yes | `ADR-002`; linked into every produced binary. |
| Memory strategy constraints | n/a | n/a | n/a | n/a | partial | n/a | `ADR-003` closed; non-moving mark-sweep delivered in Phase 4e. |
| Portability A/B | n/a | n/a | n/a | n/a | n/a | n/a | `ADR-004`; B verified by target-matrix tests; A verified in CI for Linux x86_64/aarch64, macOS aarch64, Windows x86_64. |

## Phase 1 — Minimal end-to-end pipeline

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| File-scope application entry (no required `fn main`) | yes | yes | yes | yes | yes | yes | The selected file executes top-level statements; `fn main` is an ordinary callable. Module initialization is depth-first and once-only. |
| `Void`, `Int32`, `Boolean`, `String` | yes | yes | yes | yes | yes | yes | `Type::from_name` resolves every one. |
| `mut`/`inmut` | yes | yes | yes | yes | yes | yes | — |
| Literals, arithmetic, comparison, logic | yes | yes | yes | yes | yes | yes | Overflow checks in codegen. |
| `if`/`else` | yes | yes | yes | yes | yes | yes | — |
| `std.io` standard streams | yes | yes | yes | yes | yes | yes | Source-defined `stdin`, `stdout`, and `stderr`; synchronous native/interpreter input, destination-labelled output, and browser stdin preflight. Every operation has a suspending `_async` form, and `std.terminal` adds capabilities, styles, cursor and screen control, raw key input, and progress, supported on Linux and macOS; its Windows implementation type-checks but has not been run. The browser rejects reachable reads and terminal control. Evidence: [stream and terminal tests](../../crates/zirk-cli/tests/std_streams_terminal.rs). |
| `std.path` and `std.fs` | yes | yes | yes | yes | yes | yes | `deliver-std-fs-core` plus `complete-std-fs-advanced`: lexical paths, bounded file operations, managed resources, progressive and async reads/writes, bounded directories, links, temporary resources, locks, watchers, metadata, atomic replacement, and exact-resource permissions. macOS ARM64 passes 25 filesystem runtime tests, 10 permissions runtime tests, and 20 filesystem CLI E2Es; Linux ARM64 container runs pass 25 filesystem runtime tests, 10 permissions runtime tests, and 20 filesystem CLI E2Es. Native Linux x86_64 Actions run [40259785377](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40259785377) passes 25 filesystem runtime tests and 20 filesystem CLI E2Es. Focused native Windows x86_64 run [40260247485](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40260247485) passes 10 filesystem CLI E2Es and 12 Windows runtime tests; the full Windows workspace suite was not run. Browser preflight rejects filesystem effects before execution. Native non-Unicode paths remain outside the documented surface. `complete-standard-libraries` adds single-file copy, move, and removal, `_async` counterparts, `stem`/`extension`/`with_*`, `PathStyle`, `same_file`, and file names that are not Unicode. Its Windows implementation of locks, watchers, temporary resources, no-replace moves, and single-file operations type-checks but has not been run. Evidence: [`std_fs_path.rs`](../../crates/zirk-cli/tests/std_fs_path.rs) and [`native_path_tests.rs`](../../crates/zirk-runtime/src/filesystem/native_path_tests.rs). |

## Phase 2 — Core language surface

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `for`, `for ... in` over ranges | yes | yes | yes | yes | yes | yes | `Keyword::For`, `Keyword::In` no longer gated. |
| `while`, `loop`, `break`, `continue` | yes | yes | yes | yes | yes | yes | — |
| `if` as expression | yes | yes | yes | yes | yes | yes | — |
| `match` with exhaustiveness over simple enums | yes | yes | yes | yes | yes | yes | Grouped alternatives, union member, object and list patterns, and literal or variant patterns inside a variant field are not available ([limitations](../handbook/13-appendices/07-current-limitations.md)). |
| `Enum` declarations | yes | yes | yes | yes | yes | yes | Including associated data after `fase-3-recursive-enums`. |
| Nullability (`T?`, `?.`, `??`) | yes | yes | yes | yes | yes | yes | `T?` folds into the `nullable` bit. |
| `share`/`import`/`use` | yes | yes | yes | yes | yes | yes | Single-crate module linking; per-module namespacing is Phase 6. |
| Local closures | yes | yes | yes | partial | partial | yes | Captures are copied when the closure is created, and a closure cannot write a local of the enclosing function (`E0417`). A closure may be passed, returned, or stored; see the limits in Phase 4d. `capturing_callable_passed_through_a_function_parameter_executes`, `captured_http_style_handler_survives_list_storage` (`end_to_end.rs`), `valid_closure_returned_from_a_function` (`typing.rs`). |
| Optional/named/variadic parameters | yes | yes | yes | yes | yes | yes | Includes spread/rest operators: `...expr` in calls/collections, `[first, ...rest]`, `{ ...source, field }`, `{ field, ...rest }` (`spread-rest-operators`) `...` does not spread a `String`, `Set`, or `Map`. |
| Compound assignment (`+=`, etc.) | yes | yes | yes | yes | yes | yes | `TokenKind` compound operators. The receiver and every part of the place are evaluated once: [`evaluated_once_compound`](../../crates/zirk-cli/tests/corpus/valid/evaluated_once_compound.zrk). |

## Phase 3 — Objects and type system

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `class`, `construct` | yes | yes | yes | yes | yes | yes | — |
| Promoted constructor parameters and implicit constructors | yes | yes | yes | yes | yes | yes | `add-class-construction-sugar`: member-modified class constructor parameters become fields; constructor-less classes accept zero arguments; an implicit subclass constructor delegates to an accessible zero-argument base constructor. |
| Visibility (`public`/`private`/`protected`) | yes | yes | partial | yes | yes | yes | `private` on a constructor is accepted but not enforced. The default text and JSON of a class show public fields only, and a cycle prints `<cycle>`: `only_public_fields_reach_the_text_and_json_of_an_object`, `the_default_text_of_a_class_ends_at_a_cycle` (`object_engine_parity.rs`). |
| Inheritance (`extends`) | yes | yes | yes | yes | yes | yes | Single inheritance; `super`/`#override`; `final` seals classes and methods. |
| `contract`/`trait` | yes | yes | yes | yes | yes | yes | `contract` unifies structural property and operation requirements; traits retain reusable default behavior. Legacy `interface` and `record` declarations receive migration diagnostics. A contract that extends another gives access to the inherited members: `an_inherited_member_is_reached_through_the_contract_that_extends_it`, `an_open_object_is_required_to_have_what_the_contract_extends` (`object_engine_parity.rs`). A contract value is read as one it implements: `a_contract_is_read_as_one_it_implements`. |
| `implements` | yes | yes | yes | yes | yes | yes | — |
| Generics with `from` constraints | yes | yes | yes | yes | partial | partial | `fase-3-verificacion-constraints`; `from` is verified at use and in the body, declared variance is checked positionally, and generic enum dispatch, generic function bodies/defaults, trait-default substitution, nested contract arguments, and generic contract methods have local native/interpreter cases. The named generic combinations passed interpreter/native execution on all five hosts in [run 41114248962](https://github.com/ChristianSmith18/zirk-lang/actions/runs/41114248962); this does not establish untested generic compositions. A value of a parameter bound to a contract reaches the members the contract inherits, and a `T[n]` bound to a parameter keeps its length: [`generics_carried_bounds`](../../crates/zirk-cli/tests/corpus/valid/generics_carried_bounds.zrk). Of the capability contracts only `Clone`, `Iterable`, and `Iterator` are declared; `Box<T>`, recursively self-referential enum payloads, and an `out T` result inside another generic type are not available. |
| Type aliases, unions, intersections, and singleton values | yes | yes | yes | partial | partial | partial | Recursive n-ary expressions, normalization, structural shapes, scalar/temporal constants, alias-aware diagnostics, and relation budgets are implemented. Focused host-target native/interpreter cases cover discriminated structural unions, structural/scalar unions, identity-preserving intersections, captured structural payloads, and generic contract dispatch for `Watched<T>.on`; open templates infer one constrained hole such as `"{K}Changed"` and contextually type the callback from `T[K]`. Generic contract specializations are compile-time only and add no runtime type descriptor; exported package metadata fingerprints generic contract signatures and rejects stale metadata before client emission. Focused structural/open-template CI filters pass on Linux x86_64, Linux aarch64, Windows x86_64, and macOS aarch64 ([structural run](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40497897350), [generic contract run](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40497901428)); these are focused runs, not a full workspace matrix. General alternative-family/container ABI coverage and GC stress remain incomplete; unsupported structural combinations must still fail before backend emission. Existing scalar/string, enum-constant, narrowed nominal class-reference, temporal, and other documented union evidence remains unchanged. A union of literals cannot be a `Set` element or a `Map` key; a value that fits two members is rejected (`a_value_that_fits_two_union_members_is_reported`, `end_to_end.rs`). |
| Flow narrowing and exhaustiveness | yes | yes | yes | partial | partial | partial | Boolean/null/literal/type branch facts, common-member completion, flow-aware hover/inlay, and exhaustive union matching are implemented. Native lowering and runtime evidence vary by alternative family. A narrowing that a loop turn, a handler, `finally`, a call, or a task can undo does not hold there: [`narrowing_across_loop_turns`](../../crates/zirk-cli/tests/corpus/valid/narrowing_across_loop_turns.zrk), [`narrowed_place_rechecks`](../../crates/zirk-cli/tests/corpus/valid/narrowed_place_rechecks.zrk), `a_narrowed_field_cleared_by_a_task_is_tested_again` (`end_to_end.rs`). |
| Generic type operators | yes | yes | yes | yes | yes | yes | `keyof`, indexed access, conditional `infer`, mapped types, finite template types, bounded open-template inference from a string singleton, and standard utilities erase during checking; semantic regressions cover visibility, modifiers, constraints, contextual callback types, and computation budgets. |
| `Object` / `Dynamic` open objects | yes | yes | yes | yes | yes | yes | Dynamic string-keyed objects, tagged property values, computed access, checked narrowing, and class sidecars; contract checks seal key sets across aliases. |
| Tuples (literals, `.N` indexing, `match` destructuring) | yes | yes | yes | yes | yes | yes | `array-list-tuple-duration-regex`. |
| Algebraic enums with data | yes | yes | yes | yes | yes | yes | Includes recursive/mutual declaration order. |
| Enum static members (`E.count`, `E.keys()`, `E.values()`, `E.from_name()`, `E.from_value()`, `E.to_string`, `Enums.*`) | yes | yes | yes | yes | yes | yes | `enum-static-members`; `count`/`keys`/`values`/`to_string` lower to constants, the lookups expand to a comparison chain returning `Result<E, LookupError>`. `values()`/`from_*` apply to traditional enums only. |
| `static` class members (`static` methods, `static` fields, `ClassName.member`) | yes | yes | partial | yes | yes | yes | `fase-3-miembros-y-defaults`; statics excluded from vtables, contract tables, Object equality, and clone graphs. A static field holds no state: it is evaluated at each read, and writing to it or changing a collection through it is an error (`a_write_to_or_through_a_static_field_is_rejected`, `typing.rs`). |
| Field default initializers (`field: T = expr;`) | yes | yes | yes | yes | yes | yes | `fase-3-miembros-y-defaults`; evaluated in declaration order before the constructor body, unless the constructor assigns the field. |
| `as` casts | yes | yes | partial | yes | yes | yes | `value as Shape` takes a class value up to a contract it implements (`as_takes_a_value_up_to_a_contract_it_implements`, `object_engine_parity.rs`). A cast cannot go down from a contract or `Object` to a contract, or start from a nullable class value. |
| `as?` nullable casts | yes | yes | partial | yes | yes | yes | `fase-3-cierre-contratos`; returns `T?` with `null` on mismatch. The same limits as `as` apply to casts to contracts. |
| `TraitName.super.method()` | yes | yes | yes | yes | yes | yes | `fase-3-cierre-contratos`; explicit trait default selection. |
| Type-parameter defaults (`<T = Int32>`) | yes | yes | yes | yes | yes | yes | `fase-3-cierre-contratos`; defaults filled at use sites and checked against `from` constraints. |
| Contract `implements` clauses | yes | yes | yes | yes | yes | yes | `fase-3-cierre-contratos`; parsed, DAG checked, transitive conformance enforced. |
| Comparison operator contracts (`<`, `<=`, `>`, `>=`) | yes | yes | yes | yes | yes | yes | `fase-3-cierre-contratos`; `_less`/`_less_equal`/`_greater`/`_greater_equal` reserved methods. |
| `abstract class` dynamic dispatch | yes | yes | yes | yes | yes | yes | `fase-3-abstract-dispatch`. |
| Record structural equality | n/a | n/a | n/a | n/a | n/a | n/a | Removed with record declarations; `Object` and classes use reference identity unless equality is explicit. |
| Structural `contract` conformance | yes | yes | yes | yes | yes | yes | Object literals, dynamic objects, and classes satisfy required properties and operations; runtime checks are catchable. |
| `type` alias lowering | yes | yes | yes | yes | yes | yes | `array-list-tuple-duration-regex`; an alias resolves to its underlying type through the whole pipeline and is usable in executable programs. |
| `value class` | n/a | n/a | n/a | n/a | n/a | n/a | **Removed** by `array-list-tuple-duration-regex`; migrate to `contract` for a structural constraint and `Object` for open data (or `class` for nominal behavior). |
| Derived `Clone` for enums | n/a | n/a | yes | yes | yes | yes | Clone derivation follows supported payload graphs, including tuples, nullable values, nested enums/unions, and cloneable class graphs; unsupported members diagnose at the variant/field path. These compositions pass their named interpreter/native cases on all five hosts in [run 41114248962](https://github.com/ChristianSmith18/zirk-lang/actions/runs/41114248962). Dynamic objects still require explicit clone behavior. |
| Generic contract conformance (`class` implements `Contract<T>`) | yes | yes | yes | yes | yes | yes | Generic classes implement and dispatch through substituted contracts; contract composition is transitive. Nested applications such as `Container<Box<T>>` and trait defaults under substitution have local native/interpreter cases; the named generic and Clone combinations passed on all five hosts in [run 41114248962](https://github.com/ChristianSmith18/zirk-lang/actions/runs/41114248962); untested compositions remain outside that evidence. |

## Phase 3b — Scalars and text

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| All 10 integer widths | yes | yes | yes | yes | yes | yes | `Int8`–`Int128`, `UInt8`–`UInt128`; `Type::from_name` resolves. |
| Exact base-ten `Decimal` | yes | yes | yes | yes | yes | yes | `Base::Decimal`; 128-bit coefficient + scale, no `NaN`/infinity; the fractional default. Division precision uses exact decimal magnitude and integer powers retain the full `i128` exponent. `0.1 + 0.2 == 0.3`. `Decimal.format(spec)` and an explicit `RoundingMode` are not implemented. [`exact_decimal_float`](../../crates/zirk-cli/tests/corpus/valid/exact_decimal_float.zrk). |
| `Float16`/`Float32`/`Float64`/`Float128` | yes | yes | yes | yes | yes | yes | `Float` aliases `Float64`; IEEE 754, `f` literal suffix. The old `BinaryFloat*` spellings no longer resolve (redirect diagnostic). |
| `Char` as grapheme | yes | yes | yes | yes | yes | yes | `ADR-014`; runtime exposes grapheme helpers. |
| Bitwise/shift operators | yes | yes | yes | yes | yes | yes | `TokenKind` `Amp`/`Pipe`/`Caret`/`Tilde`/`Shl`/`Shr`. |
| Final-result scalar conversion | yes | yes | yes | yes | yes | yes | `T(expr)` evaluates `expr`, then converts its completed value. Float-to-integer native conversion checks finiteness and exact target bounds before LLVM conversion; interpreter and native boundary failures are compared. |
| String interpolation | yes | yes | yes | yes | yes | yes | `to_string()` contract. |
| `Float128` on Windows | yes | yes | yes | yes | yes | yes | Focused Windows x86_64 native build/run and all-nine-triple object emission passed in [GitHub Actions run 40551155892](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40551155892); object emission is cross-target evidence, separate from native execution. |
| Contextual numeric literal typing / mixed-width arithmetic | yes | yes | yes | yes | yes | yes | Every width resolves; literals take the destination context where applicable; binary operators promote to the smallest common numeric type, except integer `/`, which returns `Decimal`. `Float.format(spec)` uses `[0][width][.precision][e|E]`; `Float128` `to_string()` and `format(spec)` operate directly on binary128 precision. |
| `String` methods and mutation | yes | yes | yes | yes | yes | yes | `array-list-tuple-duration-regex` plus `native-type-member-surface`: `s[i] = c` write with grapheme-cache invalidation, `[start:end:step]` slicing, `trim`/`search`/`contains`/`starts_with`/`ends_with`/`substring`, `length`/`byte_length`/`is_empty`, `find()`, `replace()`, `trim_start()`/`trim_end()`, `to_lowercase()`/`to_uppercase()`, `normalize()`, `split()`/`split_whitespace()`/`lines()`, `bytes()`/`codepoints()`/`chars()` views, `clone()`, and `to_string()`. |
| `Char` classification and normalization | yes | yes | yes | yes | yes | yes | `array-list-tuple-duration-regex` plus `native-type-member-surface`; `byte_length`, `codepoint_count`, `ascii_code()`, `is_ascii()`, `is_alphabetic()`, `is_numeric()`, `is_alphanumeric()`, `is_letter()`/`is_digit()` aliases, `is_whitespace()`, `is_uppercase()`, `is_lowercase()`, `to_uppercase()`, `to_lowercase()`, `normalize()`, and `to_string()`. |

## Phase 4a — Expected errors

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `Result<T,E>` | yes | yes | yes | yes | yes | yes | Native `enum Result<T,E>`; contextual nullable projection and statement-position failure propagation. `Ok()` builds and matches a `Result<Void, E>`: [`result_of_void_empty`](../../crates/zirk-cli/tests/corpus/valid/result_of_void_empty.zrk). |
| `_ = expr` discard | yes | yes | yes | yes | yes | yes | — |

## Phase 4b — Exceptions

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `throws`/`try`/`catch`/`finally` | yes | yes | yes | yes | yes | yes | `Keyword::Throws`/`Try`/`Catch`/`Finally` in subset. |
| `throw`, rethrow | yes | yes | yes | yes | yes | yes | — |
| `fatalError` / `Never` | yes | yes | yes | yes | yes | yes | — |
| Typed catch dispatch | yes | yes | yes | yes | yes | yes | `Throwable` hierarchy. |
| Catchable implicit native errors | yes | yes | yes | yes | yes | yes | All six concrete `RuntimeError` subclasses (div0, range shift, negative repeat, `NaN`, arithmetic overflow, invalid cast) are catchable; `ArithmeticOverflowError` and `InvalidCastError` closed the last gap. Fixtures in `crates/zirk-cli/tests/corpus/`. |
| `Throwable.suppressed()` | yes | yes | yes | yes | yes | yes | Runtime links a new exception thrown inside a `catch` to the exception being handled. What sibling branches of a `concurrent` block failed with is kept too: [`concurrent_body_leaves`](../../crates/zirk-cli/tests/corpus/valid/concurrent_body_leaves.zrk). |
| `Throwable.stack_trace()` | yes | yes | yes | yes | yes | yes | Lazily builds and caches a placeholder `String` per exception object; real frame capture is not implemented. |
| Deep immutability of caught objects | yes | yes | yes | yes | yes | yes | Caught exception bindings are `inmut::strict`; writes and mutable aliases through their reachable graph are rejected. |

## Phase 4c — Resources

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `match ... with` | yes | yes | yes | yes | yes | yes | Single-resource and grouped `match ... with` parse, type-check, and lower; left-to-right acquisition and right-to-left cleanup are implemented. |
| `Resource<E>` contract | yes | yes | yes | yes | yes | yes | `register_native_resource_contract`; the base `Resource<E>` contract is fully usable. Result-based `ResourceFailure` merging and cancellation-aware cleanup are implemented end-to-end. A close failure that no `error` arm receives is raised, and one that happens while an exception propagates is suppressed on it. |
| Single-resource cleanup | yes | yes | yes | yes | yes | yes | `fase-4c-recursos`. |
| Grouped acquisition / transfer | yes | yes | yes | yes | yes | yes | Grouped `match ... with` acquisition/transfer parses, type-checks, lowers, and runs end-to-end. `transfer(r)` works with `TransferableResource`; use-after-transfer is rejected at compile time. Result-based `ResourceFailure` merging and cancellation-aware cleanup are implemented, and a close failure during a propagating exception is suppressed on it. |

## Phase 4d — Callable and binding completion

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `Fn(P...) => R` / `Function(P...) => R` annotations | yes | yes | yes | yes | yes | yes | `fase-4d-callables`; named/capture-less lambda freely interchangeable. |
| Escaping capturing closures | yes | yes | yes | yes | yes | yes | Locals, reassignment, fields, List/Array elements, parameters, returns, ternaries and generic calls take any closure of the `Fn` type when every capture can be cloned and none is a borrowed view (D14); others keep their own type and a second one is rejected by the checker. Optional function types and `Box<Fn(...)>(closure)` with an explicit argument are rejected too. |
| `is` between callables | yes | yes | yes | yes | yes | yes | D15; `==`/`!=` still rejected. |
| Recursive lambda with explicit binding | yes | yes | yes | yes | yes | yes | `fase-4d-callables` corpus. |
| Multiple declarations, simultaneous assignment | yes | yes | yes | yes | yes | yes | `fase-4d-declaraciones-multiples`; `left, right = right, left` swaps. |
| General callable polymorphism | yes | yes | yes | partial | yes | yes | `MakeCallable`/`CallCallable` works end-to-end. `.clone()` on callables, GC tracking of capture blocks, and stored/returned callables are implemented. Capturing closures of one function type are not yet interchangeable in one place; see the escaping closure row. |
| Optional return annotation (inferred return types) | yes | yes | yes | yes | yes | yes | `inferred-return-types`: `fn`, methods, and trait default bodies may omit `: T`; demand-driven inference unifies the body's `return`s, detects recursion cycles, and keeps the explicit annotation authoritative. `zirk check --types` emits the declaration/expression type map consumed by the VS Code hover. |

## Phase 4e — Managed memory and unsafe

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| Non-moving mark-sweep GC | n/a | n/a | n/a | yes | yes | partial | `ADR-003` closed; `zirk_rt_alloc` now reclaims ordinary objects, `String`/`Char` handles, and cycles. |
| `Weak<T>` | yes | yes | yes | yes | yes | yes | `fase-4e-weak`. |
| Deep `clone()` for reference graphs | yes | yes | yes | yes | yes | yes | `fase-4e-clone`. |
| `unsafe fn`/`unsafe {}` | yes | yes | yes | yes | yes | yes | `Keyword::Unsafe` in subset. `unsafe {}` is accepted inside a function, not among the top-level statements of a file. |
| `Pointer<T>` | yes | yes | partial | yes | partial | yes | `fase-4e-unsafe-pointer-extern`. `*p`, pointer `+`/`-`, `cast<T>`, a null pointer value, `as_view`, `as_bytes`, and volatile access are not available; the delivered spellings are methods such as `read`, `write`, and `offset`: [`pointer_offset_cast`](../../crates/zirk-cli/tests/corpus/valid/pointer_offset_cast.zrk). |
| `NativeSlice<T>` / `NativeSliceMut<T>` | yes | yes | yes | yes | yes | yes | `fase-4e-native-slice`; also delivered `expr[index]`. |
| `extern "C" fn` | yes | yes | yes | yes | yes | yes | `ADR-015`; `Keyword::Extern` in subset. |
| `commit {}` | yes | yes | yes | yes | yes | yes | `Keyword::Commit` in subset. |
| Transactional unsafe journal/rollback | yes | yes | yes | yes | yes | yes | `fase-4e-unsafe-journal`; `phase-4e-pending-closeout` closed `return`/`break`/`continue` early-exit rollback. |
| `Pointer.from` on dynamic object fields | n/a | n/a | n/a | n/a | n/a | n/a | Dynamic object properties have managed reference storage, not inline addressable fields. Class field pointer rules remain separately supported. |
| `String[index]` grapheme access | yes | yes | yes | yes | yes | yes | `phase-4e-pending-closeout` delivered read access; `array-list-tuple-duration-regex` adds `s[i] = c` write. |
| Dependent references | yes | yes | yes | yes | yes | yes | `Dependent<T>` lifetime and escape analysis rejects returns, field stores, captures, and non-dependent parameter passing; valid local use runs end-to-end. |
| Automatic bounded native pinning | yes | yes | yes | yes | partial | yes | `Pin(c)` constructs a `Pin<T>`, automatic unpin provides field/method access, and reassignment of the pinned variable is rejected. `Pin.address()` is not available: [`pin_automatic_unpin`](../../crates/zirk-cli/tests/corpus/valid/pin_automatic_unpin.zrk). |

## Phase 5 — Concurrency and parallelism

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| Cooperative executor + scheduler control block + timer + per-task GC roots | n/a | n/a | n/a | n/a | yes | n/a | `fase-5-executor-core` runtime infrastructure: `executor.rs` / `task.rs` / `timer.rs` and `collector.rs` per-task root chains. `zirk_rt_run_main` runs `main` as the executor's root scheduler task. The scope table, join-or-cancel-and-clean protocol, and ambient-timer registration were added by `concurrent-blocks-and-timers`. |
| removed `task` / `await` / `select` surface | n/a | targeted diagnostic | n/a | n/a | retained runtime only | yes | `remove-task-await-model`: `task`, `await`, `Task<T>`, task scope, selection, and shields were removed from lexer, AST, sema, IR, codegen, and corpus. Construct-shaped legacy syntax reports `E0318` with its replacement. |
| `concurrent { }` / `spawn` / `Job<T>` / `Timer` | yes | yes | yes | yes | yes | yes | `concurrent-blocks-and-timers`: the `concurrent` block hoists its bindings and orders branches by a Rule B dataflow DAG; `spawn` adds a dynamic branch yielding a linear must-use `Job<T>` (`wait`/`cancel`/`done`); `Timer.sleep` is a cancellation safe point, `Timer.after` / `Timer.every` are ambient branches the scope cancels on exit. IR: `ScopeEnter` / `ScopeExit` / `BranchStart` / `JobWait`; codegen emits a per-site `extern "C" fn(ptr) -> i64` branch thunk and the renamed C-ABI (`zirk_rt_spawn` / `zirk_rt_job_wait` / `zirk_rt_scope_*` / `zirk_rt_timer_*` / `zirk_rt_sleep`). A branch's cancellation or unhandled exception unwinds natively through its own `uwtable`-marked stack; `main` runs in an implicit scope when it starts a branch directly. `concurrent` and `parallel` are accepted as file-level statements. A statement of the block that throws cancels the branches and waits for their cleanup; `return`, `break`, and `continue` wait for them: [`concurrent_body_leaves`](../../crates/zirk-cli/tests/corpus/valid/concurrent_body_leaves.zrk), [`concurrent_top_level`](../../crates/zirk-cli/tests/corpus/valid/concurrent_top_level.zrk). What a task throws is caught around the block or declared with `throws`. |
| `Concurrent.of(...).first()` / `.settled()` / `.within(Duration)` | n/a | yes | yes | yes | yes | yes | `concurrency-completion`: direct homogeneous thunk pipelines, deterministic completion selection, ordered `Outcome<T>` payload roots, cleanup-aware cancellation, and timeout with caller-cancellation precedence. `.settled()` maps a thrown `CancelledError` to `Outcome.Cancelled` after cleanup; a cleanup failure becomes `Rejected`. `Void` and `Never` result types are rejected. |
| `Concurrent.each` / `Concurrent.each_settled` | n/a | yes | yes | yes | yes | yes | Native scheduler only; Array/List of at most 256 elements, input held through `inmut::strict` with a deeply `Share` element graph, default concurrency 32 and explicit limit 1..=256. Both preserve input order and validate bounds before admission. `each` cancels and joins siblings after callback failure; `each_settled` returns one typed outcome per callback. Caller cancellation joins admitted work and returns no partial list. Browser interpreter excludes native managed scopes/outcomes. |
| `parallel` | yes | yes | yes | yes | yes | yes | `parallel-cpu-regions`: `parallel { }` (`;`-separated `cores`/`chunk` header) opens a CPU region on a worker pool (`crates/zirk-runtime/src/pool.rs`), separate from the cooperative executor. `for` over `Array`/`List` work-splits through `InstKind::ParallelForStart`; ordered `map`/`filter`, `for_each`, `Parallel.each`, `sum`, and associative `reduce` use the same worker dispatch, with input-order materialization. `reduce_ordered` remains sequential. I/O and suspension are rejected in a region. What a region captures is immutable inside it, and only a write another task could observe is an error: [`parallel_plain_captures`](../../crates/zirk-cli/tests/corpus/valid/parallel_plain_captures.zrk). `sum()` reports overflow as a loop of `+` does, and `.parallel.sum()` when the total does not fit: [`sequence_sum_overflow`](../../crates/zirk-cli/tests/corpus/valid/sequence_sum_overflow.zrk), [`sequence_sum_overflow_parallel`](../../crates/zirk-cli/tests/corpus/valid/sequence_sum_overflow_parallel.zrk). The stop-the-world safepoint collector is delivered alongside it (`ADR-019`). Language-level synchronization and full `Transfer`/`Share` enforcement remain incomplete. |
| `Thread.run(fn)` | n/a | yes | yes | yes | yes | yes | Native supported 64-bit targets only. Uses a 64-worker process-wide managed pool with 1,024 queued callbacks and cooperative backpressure. Sema enforces callback shape, complete effects, no suspension/spawn, capture ownership, and result ownership. Runtime registers worker roots and joins before releasing caller slots; codegen fails closed on Wasm and 32-bit pointer ABIs. Blocking FFI whose effects/collector transition cannot be proven remains rejected; browser interpreter excludes the operation. |
| `Mutex<T>` / `mutex.with` | n/a | yes | yes | yes | yes | yes | Native managed mutex with inline, descriptor-traced payload. Only `with` exposes a writable borrowed view, through which lists, maps, and objects are read and modified; sema rejects escape and transitive suspension/block/spawn, IR verifies region/lock/root invariants, and LLVM calls the FIFO cooperative runtime ABI. Unwind and source-exception cleanup are verified; the other synchronizers are in `std.sync`. |
| `Channel<T>` | yes | yes | yes | yes | yes | yes | `typed-channels`: bounded/rendezvous/growable channels, cooperative send/receive, try outcomes, closure, GC tracing, and indirect native ABI. `select`/drain follow-ups remain. |
| `Atomic<T>` language feature | yes | yes | yes | yes | yes | yes | Native source API and managed lowering support `Boolean` and signed/unsigned 8/16/32/64-bit integers when the target provides that atomic width; the scalar payload is inline in the GC-managed object. Operations default to `SeqCst`; weaker orders require `unsafe`, and a dynamically invalid order raises `InvalidArgumentError`. Pointer atomics are unsupported. Native-host E2E coverage passes. Runtime build checks pass on nine configured LLVM triples plus `wasm32-unknown-unknown`, but are compile-only and do not establish non-host execution support. `RwLock`, `Once`, `Semaphore`, and `Barrier` are in `std.sync` (`std_sync.rs`: `once_publishes_one_value_and_retries_after_a_failed_initializer`, `semaphore_serves_waiters_in_order_and_cancellation_takes_no_permit`, `barrier_has_one_leader_and_stays_broken_after_a_cancellation`, `rwlock_releases_after_a_failed_closure`). `Thread<T>` and `ConditionVariable` are unavailable. |
| Detached background work and supervisor | n/a | yes | yes | yes | yes | yes | `concurrency-completion`: native `Concurrent.detach` validates zero-argument `Void` callbacks and capture ownership, lowers to the bounded executor-owned supervisor, retains capture roots, reports failures through `App.on_background_error`, and maps the 256-job ceiling to `BackgroundCapacityError`. `application.spawn_service` provides readiness, dependency ordering, failure propagation, and bounded shutdown; `App.set_shutdown_grace(Duration)` configures cooperative drain and generated CLI exits 124 at deadline. Host shutdown signals are integrated. Cancellation remains cooperative and does not forcibly terminate arbitrary native work. An error a service or a detached task does not handle is always reported: `a_service_that_throws_is_reported_exactly_once` (`end_to_end.rs`). |

## Phase 6 — Project system and CLI

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `.zkinit` / multi-file projects | n/a | yes | yes | yes | yes | partial | Typed manifest, project discovery, application entry/package root, local/vendored graphs, lock metadata, top-level initialization, globals, dependencies, migration, and `zirk init` are implemented. Signed registry acquisition/publication is implemented for local-directory, Git, and HTTPS transports; deterministic loopback TLS fixtures cover HTTPS faults and yank/unyank. Independently hosted HTTPS interoperability remains unverified. |
| Unified `requires` and first-use consent | n/a | yes | yes | yes | partial | yes | One capability list, provenance tree, signed exact-resource consent, operation-local prompts, no-TTY denial, inspection/diff/history/revoke. Runtime enforcement covers environment/secrets, network, and the delivered filesystem operations, and the programs `std.process` starts. |
| Application globals | n/a | yes | yes | yes | yes | yes | Typed manifest keys, defaults, custom type source, `Global.get`/`set`/`watch`, snapshot replacement, revisioned changes, bounded subscriptions, and readonly checks have focused CLI/runtime coverage. |
| `zirk init` | n/a | yes | yes | n/a | n/a | yes | Interactive prompts and `-y` defaults atomically create only `.zkinit`; existing manifests are protected. |
| `zirk new`, `add`, `remove` | n/a | n/a | n/a | n/a | n/a | yes | `a_new_project_runs_passes_its_test_and_is_canonical`, `add_and_remove_change_the_manifest_and_the_lock_together`, `a_change_that_fails_leaves_both_files_as_they_were` (`project_commands.rs`). |
| `zirk lint`, `zirk doc` | n/a | yes | yes | n/a | n/a | yes | `lint_reports_findings_in_both_forms_and_chooses_what_fails`, `doc_writes_the_page_of_a_project_inside_its_build_folder` (`project_commands.rs`). |

## Phase 7 — Standard library

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `Array<T>`, `List<T>` | yes | yes | yes | yes | yes | yes | `collection-sequence-pipeline` adds eager `map`/`filter`/`for_each`/`reduce`/`sum`/`count`/`collect`, membership, in-place reverse/sort, and nullable first/last/pop; existing indexing, slicing, cloning, rendering, and mutations remain supported. `complete-standard-libraries` adds the eager and lazy sequence operations, conversions, structural members, content equality, read-only views, and covariant iteration, with cases such as `collections_eager_operations_match_native_and_interpreter`, `collections_lazy_adapters_match_native_and_interpreter`, and `collections_views_match_native_and_interpreter`. Collector stress is pending. `sum()` raises `ArithmeticOverflowError` as a loop of `+` does: [`sequence_sum_overflow`](../../crates/zirk-cli/tests/corpus/valid/sequence_sum_overflow.zrk). |
| Fixed-size `T[n]` | yes | yes | yes | yes | yes | yes | The type knows its length. A shorter array taken as `T[n]` is copied and filled with the default of `T`, with warning `W0498` where the lengths are known; a longer one is an error. `T[n]?` writes one that may be absent. `a_shorter_array_taken_as_a_fixed_length_warns_with_both_lengths` (`typing.rs`), [`fixed_array_lengths`](../../crates/zirk-cli/tests/corpus/valid/fixed_array_lengths.zrk). |
| `Deque<T>`, `Queue<T>`, `Stack<T>`, `PriorityQueue<T>` | yes | yes | yes | yes | yes | yes | Deque uses typed GC-traced ring storage; Queue and Stack expose FIFO/LIFO-only surfaces; PriorityQueue uses a stable min-heap and ordered iteration cache. Constructors, typed empty outcomes, allocation errors, iteration invalidation, composite/reference elements, native/interpreter parity, and GC edge release have focused coverage. |
| `Map<K,V>`, `Set<T>` | yes | yes | yes | yes | partial | yes | `map-set-collections` plus `type-safety-and-runtime-hardening`; Map/Set use typed layout-aware storage, insertion-order traversal, GC tracing, typed snapshots, and Set algebra. Native/interpreter cases cover nested String/Char tuple and active-variant enum text snapshots, nullable Decimal, recursive enum payloads, direct union keys/elements (including nullable and tuple-contained cases), mutable-reference identity, and canonical float/Decimal equality. Intersections and structural compositions are admitted and records are rejected at any depth. Cases include `collections_composed_keys_match_native_and_interpreter`, `generated_nested_collection_keys_match_native_and_interpreter`, and `keys_that_hold_a_record_are_rejected_in_every_composition`. Evidence includes `composite_text_collection_keys_match_native_and_interpreter`, `enum_text_collection_keys_use_variant_aware_content_snapshots`, `nullable_decimal_collection_keys_match_native_and_interpreter`, and `union_collection_keys_match_native_and_interpreter`. The `std.collections` package re-exports existing compiler-owned identities. Source evidence: [parity cases](../../crates/zirk-cli/tests/object_engine_parity.rs), [semantic checks](../../crates/zirk-sema/tests/typing.rs), and [GC end-to-end cases](../../crates/zirk-cli/tests/end_to_end.rs). |
| `Range<T>` | yes | yes | yes | yes | yes | yes | `collection-sequence-pipeline` adds eager `map`/`filter`/`for_each`/`reduce`/`sum`/`count`/`collect`; ranges retain their arithmetic properties and materialize as `List<T>` at the terminal boundary. |
| `Duration` (literals, arithmetic, printing) | yes | yes | yes | yes | yes | yes | `array-list-tuple-duration-regex`; exact signed nanosecond duration with suffixes `ns`–`w`. `native-type-member-surface` added `abs()`, `sign()`, `is_zero()`, `is_positive()`, and `is_negative()`. `humanize(locale:, max_units:)` localizes unit names from bundled CLDR data; named construction and `Duration.parse` are delivered. Evidence: [`temporal_locale`](../../crates/zirk-cli/tests/corpus/valid/temporal_locale.zrk) and [`temporal_durations`](../../crates/zirk-cli/tests/corpus/valid/temporal_durations.zrk). Civil `Date`/`Time`/`DateTime` localized formatting is recorded in the temporal members row. |
| `Date` / `Time` / `DateTime` (civil temporal) | yes | yes | yes | yes | yes | yes | `date-and-time-types` + `temporal-rich-api`: validated constructors throwing `InvalidDateError`/`InvalidTimeError`; component, calendrical (`day_of_week`, `day_of_year`, ISO `week_of_year`, `quarter`, `days_in_month`/`days_in_year`, `is_leap_year`) and sub-second (`millisecond`, `microsecond`, `nanosecond`) properties; `is_before`/`is_after`/`is_same`/`is_same_or_before`/`is_same_or_after`/`is_between`/`is_weekday`/`is_weekend` queries; validated `with_*` replacements; `start_of`/`end_of(unit)` → `Result<_, ParseError>`; strict ISO `Date.parse`/`Time.parse`/`DateTime.parse`; `format(pattern)`, explicit-locale `format_locale(locale, style)`, and `parse_locale(text, locale, style)` with ICU4X 2.4.0 / CLDR 49 data; localized parse reports invalid text and ambiguous/two-digit-year inputs through typed `LocaleError` subtypes; `DateTime.format_locale_in_zone(zone, locale, style, overlap, gap)` with IANA/fixed-offset rendering and explicit DST policies; the Web-target wasm-bindgen package passes locale examples in the 378-case WASM behavior run under Node; `to_iso_string`; `Date ± Int`, `Date - Date`, `Time ± Duration` returning a clock `TimeShift` with wrapped `Time` and signed day carry, `Time - Time`, `Date + Time`, `DateTime ± Duration`, `Date ± Duration` → `DateTime`, `DateTime - DateTime` → `Duration`; `Date.today()`/`Time.now_local()`/`now_utc()`/`DateTime.now_*`. Localized parsing and formatter round-trip cases pass native/interpreter parity on the five native hosts in [run 41114248962](https://github.com/ChristianSmith18/zirk-lang/actions/runs/41114248962) and in the browser interpreter corpus. Pattern parsing and `Date`/`DateTime ± Period` are delivered ([`temporal_pattern_parsing`](../../crates/zirk-cli/tests/corpus/valid/temporal_pattern_parsing.zrk), [`temporal_period_arithmetic`](../../crates/zirk-cli/tests/corpus/valid/temporal_period_arithmetic.zrk)). |
| `Instant` (absolute-time scalar subset) | yes | yes | yes | yes | yes | yes | RFC 3339 parse, checked Unix seconds/milliseconds/nanoseconds factories, Unix-unit properties, UTC RFC 3339 rendering, ordered comparisons, `Instant ± Duration`, `Instant - Instant -> Duration`, and native `Instant.now()` are delivered. Parsing, arithmetic, formatting, Unix-unit properties and factory errors have native/interpreter parity on macOS arm64; `Instant.now()` is tested in the native end-to-end corpus because the browser interpreter intentionally denies ambient clock access. Unix-unit properties preserve exact nanoseconds and floor negative fractional values. Factory errors use `Result<Instant, ArithmeticOverflowError>` and reject timestamps outside the runtime's supported range. Other native hosts/targets and zone conversion APIs remain unverified; this does not imply zone support. Evidence: `instant_parse_arithmetic_and_format_match_across_engines`, `instant_unix_factories_and_range_errors_match_across_engines`, and `instant_now` in the end-to-end corpus. |
| Zone/calendar temporal family (`ZonedDateTime`, `TimeZone`, `Period`, `TimeShift`, locales) | yes | yes | yes | yes | yes | yes | `DateTime.format_locale_in_zone(zone, locale, style, overlap, gap)` exposes pinned IANA/fixed-offset rendering with explicit DST policies; ICU4X 2.4.0 / CLDR 49 backs locale output. `TimeZone` parses/canonicalizes pinned IANA and fixed-offset IDs and exposes version, offset/DST/abbreviation and local projection queries. `ZonedDateTime` supports checked zoned parsing, Instant conversion/reprojection, local projection, instant comparisons, and local DateTime resolution under explicit overlap/gap policies. Static `LocaleError` results preserve concrete unknown-zone, invalid-zone, ambiguous-time, nonexistent-time, invalid-policy, and temporal-range subtypes; the named native/interpreter and runtime-core cases pass on all five hosts in [run 41114248962](https://github.com/ChristianSmith18/zirk-lang/actions/runs/41114248962). `Period` exposes constructors, components, ISO parsing/formatting, and native/interpreter parity. `TimeShift` exposes tagged clock/calendar forms, nullable form-specific fields, calendar application with explicit DST policies, a canonical source-facing rendering, and native/interpreter parity. Localized civil parsing is delivered; the named temporal parity and runtime-core cases passed on all five hosts in [run 41114248962](https://github.com/ChristianSmith18/zirk-lang/actions/runs/41114248962). Source evidence: [native/interpreter parity cases](../../crates/zirk-cli/tests/object_engine_parity.rs) and [localized parsing fixture](../../crates/zirk-cli/tests/corpus/valid/temporal_locale_parse.zrk). `TimeZone.UTC`, `TimeZone.system()`, clocks, and timer resources are delivered; the browser denies ambient clocks and does not run timers ([`temporal_zones`](../../crates/zirk-cli/tests/corpus/valid/temporal_zones.zrk), [`temporal_clocks`](../../crates/zirk-cli/tests/corpus/valid/temporal_clocks.zrk), [`temporal_timers`](../../crates/zirk-cli/tests/corpus/valid/temporal_timers.zrk)). |
| `Regex` (literals, `matches`, `find`, `replace`) | yes | yes | yes | yes | yes | yes | `array-list-tuple-duration-regex` plus `native-type-member-surface`; includes `re'...'`, `matches`, `find`, `replace`, `split`, `find_all`, `Regex.parse`, and `match` integration. Runtime cache is bounded to 128 entries, 16 KiB per source pattern, and 256 KiB total retained source; compiled regex size is capped at 256 KiB. New patterns are rejected when limits are reached; entries are not evicted because handles may refer to them. |
| `std.testing`, `zirk test`, and `zirk bench` | n/a | yes | yes | yes | yes | yes | `assert`, `expect`, `@test`, `@e2e`, `@bench`, `@suite` with its hooks, `@fixture`, parameter cases, tags, timeouts, seeds, snapshots, and human/JSON/JUnit reports. Failures keep secrets redacted. The runners need a Unix host with the native backend; elsewhere the commands return `NOT_IMPLEMENTED`. Evidence: `crates/zirk-cli/tests/zirk_testing.rs`. |
| `std.process` | n/a | yes | yes | yes | partial | yes | `Process.run`, `Process.command`, and `ChildProcess` for native programs on macOS and Linux, with exact consent, bounded capture, timeout, and children that end with their task. Stream pipes, file redirection, detached children, pipelines, the shell API, and Windows are not implemented. Evidence: `crates/zirk-cli/tests/std_process.rs`. |
| `std.sync` | n/a | yes | yes | yes | yes | yes | Exports `Mutex` and `Atomic` and adds `RwLock`, `Once`, `Semaphore`, and `Barrier` for the native engine. A primitive stays on its executor: it may cross `spawn`, not `Thread.run` or `parallel`. Evidence: `crates/zirk-cli/tests/std_sync.rs`. |
| `std.system` | n/a | yes | yes | yes | yes | yes | Program arguments, exit, platform description, and shutdown signals. Evidence: `crates/zirk-cli/tests/std_system.rs` and `std_system_signals.rs`. |
| `std.reflect` | n/a | yes | yes | yes | yes | yes | Type identity only: `type()` with names, kind, and `is`/`extends`/`implements`. No descriptor lists members. The class of a value from a precompiled package cannot be identified by its importer, and the program stops instead of misnaming it. Evidence: `crates/zirk-cli/tests/std_reflect.rs`. |
| `std.environment` | yes | yes | yes | yes | yes | yes | The scoped `deliver-std-http-and-environment` feature is complete: bundled `Env`/`Environment` provide exact-grant reads and queries, lexicographically ordered names, compile-time `EnvironmentParsable<T>` parsing, and redacted `SecretString`. Approved reads fail closed on stale grants. GitHub Actions run 39359107965 passes the full native workspace matrix on macOS ARM64, Linux x86_64, Linux ARM64, and Windows x86_64; each target passes 155/155 CLI E2Es. Secret values have explicit HTTPS-header and authenticated-proxy sinks, and render as `<redacted>` elsewhere ([`secret_redaction.rs`](../../crates/zirk-cli/tests/secret_redaction.rs), [`std_handbook.rs`](../../crates/zirk-cli/tests/std_handbook.rs)). See [the environment handbook](../handbook/04-standard-library/18-std-environment.md) and archived `deliver-std-http-and-environment` evidence. |
| `std.net` | yes | yes | yes | yes | yes | yes | The baseline feature delivers bundled IP/address values, bounded DNS, TCP streams/listeners, and authenticated TLS client/server APIs with exact grants, peer identity validation, cancellation, and owner-task cleanup. The `complete-stdlib-networking-and-http` change adds bounded UDP, local IPC, interface snapshots, configurable TLS, and controlled shutdown. The 2026-10-22 evidence snapshot has focused native conformance on all targets and composite full-suite evidence across runs 39739088146 and 39702042337; this is not one green full-matrix run at a single revision. `complete-standard-libraries` adds typed DNS records, DNS over TLS and HTTPS, local DNSSEC validation, a bounded cache, address racing, socket options, scoped IPv6, `TLSConfiguration`, multicast and broadcast, typed address values, and the `Net.*` namespace, with cases such as `bundled_std_net_dns_needs_consent_for_the_name_and_for_the_resolver` and `bundled_std_net_tls_configuration_upgrades_and_listens` ([end-to-end tests](../../crates/zirk-cli/tests/end_to_end.rs)). Those additions have no recorded multi-host run. Browser socket APIs remain excluded. See [the network handbook](../handbook/04-standard-library/11-std-net.md). |
| `std.json` | yes | yes | yes | yes | yes | yes | Strict JSON and JSON5 parsing use ordinary `Dynamic`, `Object`, lists, scalars, exact JSON number tokens where applicable, duplicate-key checks, and catchable conversion errors. Delivered APIs include RFC 6901 Pointer, bounded parse/stringify, RFC 9535 JSONPath, deterministic pretty output, RFC 8785 canonical output, bounded JSON Schema Draft 2020-12 validation with explicit resource resolution, an incremental public reader accepting text or byte chunks (including split UTF-8), and a pull writer that serializes through a bounded channel without materializing the output document. Public reader and writer calls are synchronous Zirk operations; they do not require language-level task suspension or `task`/`await`. `std.json::stream` adds suspending source, sink, and file transfers ([`std_json_stream.rs`](../../crates/zirk-cli/tests/std_json_stream.rs)). The browser interpreter runs the incremental reader and writer without worker threads (`browser_runs_incremental_json_like_native`); file adapters are not available there. `JSONCodec<T>` supports manual implementations and compile-time derivation for the tested nested fields, collection, nullable, enum, generic-enum, and mutable/immutable-default cases; generated-codec native/interpreter parity passed on all five hosts, and codec objects emitted for all nine triples in [run 41114248962](https://github.com/ChristianSmith18/zirk-lang/actions/runs/41114248962). The reader materializes the final JSON value tree but not a second complete source buffer. Both public APIs use caller-managed push/pull boundaries; I/O strategy belongs to the caller. Source evidence: [native/interpreter parity cases](../../crates/zirk-cli/tests/object_engine_parity.rs), [JSON corpus fixtures](../../crates/zirk-cli/tests/corpus/valid/json_stringify_dynamic.zrk), [generated immutable-default fixture](../../crates/zirk-cli/tests/corpus/valid/json_generated_codec_field_defaults.zrk), [generated enum fixture](../../crates/zirk-cli/tests/corpus/valid/json_generated_codec_payload_enum.zrk), [public synchronous streaming fixture](../../crates/zirk-cli/tests/corpus/valid/json_streaming_public_api.zrk), and [runtime-core JSON profile/conformance tests](../../crates/zirk-runtime-core/src/json.rs). |
| `std.http` | yes | yes | yes | yes | yes | yes | The baseline includes HTTP/1.1 and TLS HTTP/2 clients/servers, QUERY (RFC 10008), bounded bodies and streaming, redirects, cookies, caching, retries, proxies, routing/middleware, SSE, and HTTP/1.1 plus HTTP/2 WebSocket paths. The `complete-stdlib-networking-and-http` change adds optional native HTTP/3/QUIC client and server paths, RFC 9220 WebSocket, validated server options, and shareable controlled shutdown across TCP/TLS/HTTP/3. The 2026-10-22 evidence snapshot has full-suite and independent-peer passes on macOS ARM64 and Linux targets (run 39739088146), and on Windows x86_64 (run 39702042337); focused Windows regression verification is in 39748669844. A later Windows rerun failed during temporary executable cleanup (`WinError 5`) in the public HTTP/3 WebSocket step, so that snapshot is composite and not a clean all-target green run. Browser Fetch passes; browser listeners and sockets are excluded. The overall standard library is still partial. See [the HTTP handbook](../handbook/04-standard-library/12-std-http.md). `complete-standard-libraries` adds URL components, query and path parameters, `Cookie`/`CookieJar`, TLS client identity (also for WebSocket), stacked content codings, redirect history, a retry policy, server limits, and `response.json<T>()`, with cases such as `bundled_std_http_client_identity_stays_on_its_listed_origin_across_a_redirect`, `bundled_std_http_client_retries_only_under_a_policy`, and `every_http_serving_method_accepts_server_limits` ([end-to-end tests](../../crates/zirk-cli/tests/end_to_end.rs)). Those additions have no recorded multi-host run. |

### Historical snapshot: Result and nullable standard-library outcomes (2026-10-22)

At that date, the OpenSpec change `unify-result-nullable-collection-access` made
Array/List/Map `get` the single safe lookup and represents HTTP/TLS successful
absence with non-null outcome enums. Compiler sema and IR crates pass
`cargo check`; compiled CLI `check` and `build` accept typed Result lookups,
nullable projection, the new HTTP/TLS signatures, and their outcome enums.
Runtime behavior and the existing
workspace suite have not been verified for this change. See
[ADR-025](../decisions/ADR-025-unified-result-and-nullable-stdlib-outcomes.md).

## Historical native standard-library target verification (2026-10-20)

GitHub Actions run [39359107965](https://github.com/ChristianSmith18/zirk-lang/actions/runs/39359107965), on compiler revision `b28daa73379a527159c9c303509632bd3ecf413a` (runtime/test revision `73a8bbccbf878b85f6b093de4e279cc033d73d22`), passes the full serial workspace suite on macOS ARM64, Linux x86_64, Linux ARM64, and Windows x86_64. Each target passes 155/155 compiled-Zirk CLI E2E tests. `zirk-runtime` passes 498 tests with 3 ignored and `zirk-runtime-core` passes 164 with 1 ignored on macOS and both Linux targets; Windows passes 500/3 ignored and 165/1 ignored, respectively. Generic response-producer backpressure fixtures pass for HTTP/1.1 and HTTP/2 on Unix and HTTP/2 on Windows; the Windows HTTP/1.1 socket-buffer fixture remains Unix-gated.

This records the native execution gates for the `deliver-std-http-and-environment` baseline as reviewed on 2026-10-20. The broader Phase 7 standard-library surface remains incomplete. Later networking delivery is recorded in the dated historical snapshot below and the current module rows above.

## Historical networking extension snapshot (working tree, 2026-10-21; archived 2026-10-22)

At that date, the OpenSpec change `complete-stdlib-networking-and-http` added UDP, local
IPC, interface snapshots, extended TLS, optional HTTP/3 and HTTP/3 WebSocket,
and injected browser Fetch. These changes are still uncommitted and have not
passed the complete native CI matrix. Evidence gathered on macOS ARM64:

- `cargo test -p zirk-runtime local_transport::tests -- --nocapture`: 5 local
  transport tests passed; the Zirk CLI Unix-socket exchange E2E passed.
- `python3 scripts/test-http3-websocket-public-api.py`: HTTP/3 WebSocket echo
  and close passed between two compiled Zirk programs and in both directions
  with independent `aioquic` 1.7.0 peers; an unapproved Origin receives 403
  before the Zirk handler runs. The Zirk HTTP/3 client also completed GET and
  QUERY against aioquic, with the peer validating the query body and content
  type and the client confirming the negotiated HTTP/3 response protocol.
- `cargo test -p zirk-runtime --features http3 --lib
  http3_transport::tests -- --test-threads=1`: 15 HTTP/3 transport tests passed,
  including HTTP/3 handler cancellation after the configured drain deadline.
- The independent `aioquic` peer also verifies HTTP/3 response QPACK limits:
  17 bounded response fields exceeding the aggregate limit produce a typed
  `Protocol` error. It verifies that an unsupported RFC 9220 WebSocket peer
  returns `Protocol` without cross-version replay. A focused runtime test
  verifies proxy policy: `Auto` retains its ordinary proxy configuration while
  forced HTTP/3 refuses an unsupported non-MASQUE proxy.
- `cargo check -p zirk-runtime --features http3 -p zirk-ir
  -p zirk-codegen-llvm -p zirk-sema -p zirk-cli` passed. Compiled-Zirk E2Es
  passed for cross-task TCP shutdown, idempotent shutdown/options validation,
  and the official HTTP/3 server binding. TCP and TLS accept-wakeup runtime
  tests also passed and confirmed listener-port release.
- `scripts/test-browser-http-fetch.sh`: the `wasm32-unknown-unknown` build and
  injected-Fetch checks passed, including GET, POST, QUERY, origin denial,
  body limits, CORS failure, and cancellation.
- `cargo test -p zirk-browser -- --test-threads=1`: 41 passed, 1 ignored.
  `cargo deny check all` and `cargo audit` passed for the current lockfile.
- `cargo check -p zirk-runtime --features http3 --target
  x86_64-pc-windows-msvc` could not run on this Mac because the Windows C
  compiler/SDK is unavailable (`assert.h` was not found). A separate
  `x86_64-pc-windows-gnu` cross-check of `zirk-runtime` passed in a Linux ARM64
  container. Neither check provides native Windows runtime conformance; the
  configured Windows CI runner must provide that evidence.
- `cargo xwin check --target x86_64-pc-windows-msvc -p zirk-runtime --tests`
  passed, including compilation of Windows-specific typed unsupported tests.
  This remains compile-only evidence; no Windows binary was executed.
- Earlier CI run 39558631485 failed in the Windows CLI unit suite because two
  bundled standard-package tests compared Windows `\\` path separators with
  `/`-based package-relative names. The loader now normalizes the relative path
  before matching; both affected tests pass locally on macOS.
- Focused native Windows filesystem conformance (2026-10-25): [CI run
  40260247485](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40260247485)
  passed all 10 selected filesystem CLI E2Es and all 12 selected `windows_`
  runtime tests. This covers permission path-prefix matching, readonly changes,
  recursive directory replacement, reparse-point protection, and typed
  unsupported operations. The workflow skipped the full workspace suite,
  Clippy, and non-Windows/browser jobs to keep the check targeted.
- Native Linux x86_64 filesystem conformance (2026-10-25): [CI run
  40259785377](https://github.com/ChristianSmith18/zirk-lang/actions/runs/40259785377)
  passed 20 focused filesystem CLI E2Es and 25 `filesystem::tests` runtime
  tests. The workflow skipped the full workspace suite, Clippy, license checks,
  and browser jobs; the separately reviewed `notify` v8.2.0 license exception
  is scoped in `deny.toml` and `cargo deny check licenses` passes locally.

The follow-up browser preflight suite now also covers both shared HTTP server
control instructions as explicit native-only capabilities. On 2026-10-21,
`cargo test -p zirk-interpreter -p zirk-browser -- --test-threads=1` passed
(65 interpreter tests, 38 browser unit tests, 3 browser corpus tests; one
browser test ignored), `cargo check -p zirk-browser --target
wasm32-unknown-unknown` passed, and `cargo test -p zirk-sema` passed 688 tests.
Compiled-Zirk E2Es passed for validated server options, cross-task shutdown,
and the official HTTP/3 server binding after rebuilding the default-feature
runtime archive. An initial standalone CLI failure came from the previous
HTTP/3-enabled static archive being linked into the default-feature compiler;
the rebuilt default archive produced the expected result.

## Historical networking extension evidence (reviewed 2026-10-22; archived 2026-10-22)

GitHub Actions run [39739088146](https://github.com/ChristianSmith18/zirk-lang/actions/runs/39739088146)
passed the focused networking and HTTP/3 conformance step on macOS ARM64,
Linux x86_64, Linux ARM64, and Windows x86_64. Complete workspace suites and
public independent-peer HTTP/3 WebSocket interoperability also passed on both
Linux targets and macOS ARM64; the browser Fetch job passed. Windows passed the
same complete suite and peer step in [run 39702042337](https://github.com/ChristianSmith18/zirk-lang/actions/runs/39702042337)
at `634179a`; the only code difference in `2c06c67` is the test-only
deterministic repair, verified on Windows by [focused run 39748669844](https://github.com/ChristianSmith18/zirk-lang/actions/runs/39748669844).
The latest push run available at that review [39752131334](https://github.com/ChristianSmith18/zirk-lang/actions/runs/39752131334)
passes Linux x86_64, Linux ARM64, macOS ARM64, and browser Fetch. Its Windows
job passes the main test suite and networking conformance, then exits with
`WinError 5` while the public HTTP/3 WebSocket interoperability script removes
its temporary `program.exe`. The log does not show a protocol assertion failure,
but this run is not green; Windows HTTP/3 WebSocket remains pending a clean CI
rerun. The previous Windows full suite and peer interoperability passed in
run 39702042337, and the deterministic regression test passed in focused run
39748669844. The complete per-target evidence is therefore composite across
runs rather than one green matrix. OpenSpec tasks 2.8 and 4.6 are implemented;
the Windows cleanup result remains an outstanding CI issue. The recorded macOS
ARM64 release-size comparison remains the only final linked application size
measurement; non-macOS final executable sizes are not measured. The companion
website was synchronized and built against compiler docs commit `d760edd`; the
final OpenSpec close-out commit advances its provenance manifest.

## Phase 7b — Functional style

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `fn gen` / `yield` | yes | yes | yes | yes | yes | yes | A call answers a lazy `Generator<T>`, an object that keeps the locals between values; no stack or runtime support of its own. Leaving a loop or an operation early runs the pending cleanup once. Class methods, `throws` and decorators are refused. Evidence: `crates/zirk-cli/tests/generators.rs`, in both engines. |
| `|>` pipe | yes | yes | yes | yes | yes | yes | An ordinary call with the left side as its first argument, in both engines, the formatter, and the language server. One chain holds at most 1,000 operators. Evidence: `crates/zirk-cli/tests/corpus/valid/pipe_operator.zrk`. |
| `map`/`filter`/`reduce` | n/a | yes | yes | yes | yes | yes | Delivered for sequences, sets, maps, ranges, and lazy iterators; see the collection rows of Phase 7. |

## Phase 8+ — Packaging, DX, metaprogramming, production

| Feature | Lexer | Parsed | Sema | Lowered | Runtime | CLI | Notes |
|---|---|---|---|---|---|---|---|
| `.zpkg` / package manager | partial | partial | partial | partial | partial | partial | Deterministic `.zpkg` v1 create/verify, typed API and structured decorator provenance, bounded integrity validation, local `path:` imports, and package-to-package calls with API/ABI identity checks are implemented. Signed immutable publication/resolution supports local-directory and Git transports; HTTPS publish/install and yank/unyank client flows have deterministic loopback TLS fixture coverage. Independently hosted HTTPS interoperability remains unverified. Browser requests accept bounded caller-supplied signed `.zpkg` graphs and run generated members plus selected generic free-function/method calls; no registry access is performed in browser. Path and git dependencies are compiled from their sources, a fetched package cannot name a path outside itself, and packaging warns about a path dependency: `a_path_dependency_is_compiled_from_its_sources`, `a_git_dependency_is_compiled_from_its_sources`, `a_fetched_package_cannot_name_a_path_outside_itself`, `packaging_warns_about_a_dependency_named_by_a_path` (`source_dependencies.rs`). |
| LSP / formatter / debugger | n/a | n/a | n/a | n/a | n/a | partial | `zirk-format` provides canonical whole-document formatting to the CLI, `zirk-lsp`, and browser package. The LSP serves in-memory diagnostics, type hover (including imported declaration kinds, signatures, aliases, and source modules), document/workspace symbols, formatting, cross-module definition/references, safe rename, contextual completion and completion resolution, signature help with generic substitutions, inferred-type and parameter-name hints, document highlights, diagnostic-backed versioned quick fixes, and negotiated full/delta/range semantic tokens over stdio. Import path suggestions use a bounded on-demand index over compiler-authorized local, standard-library, and declared-package roots; import-name completion can parse top-level `share` exports from one unopened module at a time. LSP request cancellation, workspace-generation supersession, and negotiated analysis progress are implemented; blocking compiler work cannot yet be interrupted cooperatively, and the import-path index has no granular progress. The interpreter DAP supports source breakpoints, pause/continue/step, bounded stack and local snapshots, unavailable-value reporting, stale-handle invalidation, and SecretString redaction; it rejects programs that need unsupported native host capabilities. The native debug path emits LLVM DWARF and uses LLDB DAP, with native debugger behavior accepted in Devin on macOS; other native toolchains remain target-specific. Browser DAP is not implemented. The formatter and the server format a range of a file (`range_formatting_edits_only_the_lines_of_the_touched_statements`, `zirk-lsp`). A full semantic index over every unopened file, Devin latency baselines, and native debugger acceptance on other toolchains remain unfinished parts of Phase 9; the `zirk-ide-semantic-intelligence` change was archived 2026-10-23. |
| Decorators (`fn dec`) | yes | yes | partial | yes | partial | yes | The delivered target, phase, engine, and package subset is itemized in [`DECORATOR_SUPPORT_MATRIX.md`](../DECORATOR_SUPPORT_MATRIX.md), with a generated [implementation status](../DECORATOR_IMPLEMENTATION_STATUS.md). Focused evidence covers generated class APIs, attribute validation, function/method wrappers, parameter validation on functions, methods, lambdas, and initializers, and browser/native/interpreter parity for linked matrix rows. `.zpkg` carries typed generated API and provenance; source-free imported diagnostics map tested generated origins. Signed immutable package publication and resolution are covered for local-directory/Git transports and deterministic loopback HTTPS fixtures; yank/unyank client behavior is tested. Browser callers can pass signed in-memory package graphs and run generated APIs plus selected generic calls. Remaining limits include the closed catalog boundary, non-generic browser IR linking, generic constructors and contract methods, and independently hosted HTTPS interoperability. Arbitrary AST/source generation and runtime decorator reflection remain excluded; see `DECORATOR_SEMANTICS.md`. Framework metadata feeds tested static DI graphs and direct factories, and typed HTTP bindings and OpenAPI output, with three runnable vertical demos (capability slices, not framework compatibility claims). Browser DOM integration and general ORM/database access are also outside the delivered scope. |

---

## Notes on evidence sources

- Lexer: `crates/zirk-lexer/src/token.rs` (`Keyword::phase`, `TokenKind::phase`); a construct whose keyword has `phase() == None` is recognized and lexed.
- Parser: `crates/zirk-parser/src/parser.rs` gates unimplemented syntax with `NOT_IMPLEMENTED`; a `yes` means the real production exists and has a parser test.
- Sema: `crates/zirk-sema/src/checker.rs` and `crates/zirk-sema/src/types.rs` (`pending_type`); a `yes` means the type resolves and no `PENDING_FEATURE`/`NOT_LOWERED` diagnostic is emitted for ordinary use.
- Lowered: `crates/zirk-ir/tests/lowering.rs` and `crates/zirk-ir/src/lower.rs` gate unsupported constructs with `NOT_LOWERED`.
- Runtime: `crates/zirk-runtime` and `crates/zirk-codegen-llvm/tests/emission.rs`.
- CLI/Tooling: `crates/zirk-cli/tests/end_to_end.rs` and the `corpus/valid`/`corpus/invalid` fixtures.
- Standard-library documentation: the current `std.net`, `std.http`, and
  `std.environment` handbook chapters contain 10 canonical complete Zirk
  examples that pass `zirk check`; 32 additional fences are intentional
  fragments and are excluded from standalone compilation.
- Dependency/security audit for `deliver-std-http-and-environment` (2026-10-18):
  `cargo deny check` passes advisories, bans, licenses, and sources under the
  explicit permissive allowlist with narrowly scoped Unicode exceptions;
  `cargo audit --no-fetch` reports no vulnerability findings across 219 locked
  dependencies. The macOS ARM64 optimized executable-size regression passes.
  A fresh `hello.zrk` application is 3,626,712 bytes (3.459 MiB), below the
  5 MiB macOS ceiling. The Linux ARM64 release compiler size is separately
  recorded in the OpenSpec task evidence; the complete target size matrix is
  still open.
- Contextual Result projection refresh (2026-10-22): `Result<T,E>` remains intact in explicit `match` and typed contexts; ordinary value use projects to `T?`, and redundant extraction APIs plus `Env.get_or`/`Env.get_or_null` are removed. Native macOS ARM64 passes `cargo fmt --all -- --check`, semantic typing (647), IR lowering (171), CLI check (45), browser corpus parity, native LLVM/interpreter numeric parity, focused environment approval/fail-closed E2Es, and the full `cargo test --locked --workspace -- --test-threads=1` suite (2,852 passed, 16 ignored across 75 suites). The full run initially exposed five E2E callers that still inferred nullable values or used removed `unwrap`; they were migrated to explicit Result handling and all five now pass. The browser corpus records native-slice fixtures as excluded because `unsafe` journal blocks remain unsupported there. Linux and Windows native Result parity remain unverified. See [ADR-024](../decisions/ADR-024-contextual-result-value-projection.md) and the active `contextual-result-value-projection` change.
- Current hostile-input/security matrix refresh (2026-10-18): `cargo test
  --locked -p zirk-runtime -p zirk-runtime-core -- --test-threads=1` passes
  1,019 tests with 12 ignored across 28 suites on native macOS ARM64, and the
  full compiled-Zirk CLI E2E suite passes 155/155. This refresh covers the
  redirect, DNS-rebinding, proxy, cookie, credential-redaction, TLS-identity,
  cancellation, and memory-bound regressions; native Linux x86_64 and Windows
  execution remain separate open gates.
- Full compiler workspace refresh (2026-10-18): `cargo test --locked
  --workspace -- --test-threads=1` passes 2,786 tests with 16 ignored across
  75 suites on native macOS ARM64, including compiler, runtime, and CLI E2E
  coverage. This does not close the Linux x86_64 or Windows native execution
  gates.
- Windows x86_64 MSVC compile-only refresh (2026-10-18): runtime/runtime-core
  test targets and the no-LLVM CLI checker test target compile through
  `cargo xwin`; no Windows binary has been executed.
- Linux x86_64 Docker emulation refresh (2026-10-18): after fixing the signed
  approval fixture's isolated toolchain `PATH` and extending the cache fixture's
  accept deadline for emulated compiler startup, the complete current CLI E2E
  suite passes 155/155 in 834.21 seconds. An earlier concurrent run showed
  Rosetta guard-page and fixture-startup failures; a clean serial rerun passed
  all cases. This is emulation evidence only; native Linux x86_64 execution
  remains open.
- Linux x86_64 Docker runtime refresh (2026-10-18): the complete
  `zirk-runtime` and `zirk-runtime-core` package test suites exit successfully
  with the pinned LLVM 20 toolchain path; runtime passes 498 with 3 ignored and
  runtime-core passes 164 with 1 ignored, including integration and doc tests.
  A prior runtime attempt aborted once with a stack-guard `ENOMEM`, but the
  direct full-suite rerun passed. These results use emulation and do not replace
  native Linux x86_64 execution.
- Linux x86_64 Docker checker/compiler refresh (2026-10-18): CLI package checks
  pass 40/40, including bundled `std.http`, `std.environment`, and `std.net`
  declarations. The `zirk-sema`, `zirk-ir`, and `zirk-codegen-llvm` test suites
  also exit successfully, including host object emission. These tests run under
  Rosetta emulation and are not native Linux execution.

## Recommended future direction

Maintaining this table by hand is the source of the drift this change fixes.
The long-term solution is to generate the catalog from the code:

1. Extract `Keyword::phase()` and `TokenKind::phase()` into a known map.
2. Extract the `pending_type` table from `crates/zirk-sema/src/types.rs` and the
   `NOT_IMPLEMENTED`/`PENDING_FEATURE`/`NOT_LOWERED` diagnostics from the parser,
   checker, and lowerer.
3. For each named feature, query whether it has a valid `.zrk` fixture in
   `crates/zirk-cli/tests/corpus/valid`, an IR lowering test in
   `crates/zirk-ir/tests/lowering.rs`, and an emission test in
   `crates/zirk-codegen-llvm/tests/emission.rs`.
4. Fail a documentation lint if the catalog and the code disagree.

That pipeline is compiler/tooling work and is not implemented here; this file
is intentionally single and manually maintained until that change is proposed.
