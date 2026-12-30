# Zirk Core Language Semantics

Status: **authorial source of truth**, accepted 16 August 2026.

This is the shortest complete reading path for compiler, runtime, library,
tooling, and documentation contributors. It describes final language behavior,
not current implementation availability. A phase may postpone a feature but
cannot redefine it. Older examples, inventories, and phase notes are
non-normative when they conflict with this checkpoint.

Errors, `Result`, resources, permissions, unsafe memory, and concurrency are
outside this checkpoint. They are finalized respectively by
[`ERROR_RESOURCE_PERMISSION_SEMANTICS.md`](ERROR_RESOURCE_PERMISSION_SEMANTICS.md),
[`MEMORY_AND_UNSAFE_SEMANTICS.md`](MEMORY_AND_UNSAFE_SEMANTICS.md), and
[`STRUCTURED_CONCURRENCY_SEMANTICS.md`](STRUCTURED_CONCURRENCY_SEMANTICS.md).
Those later checkpoints supersede shorter historical descriptions at their
interaction boundaries.

In particular, a Result expression is preserved by direct `match` and
explicitly Result-typed contexts; ordinary value contexts project `Ok(T)` to
`T` and `Error(E)` to `null` as defined in
[`ERROR_RESOURCE_PERMISSION_SEMANTICS.md`](ERROR_RESOURCE_PERMISSION_SEMANTICS.md).
In standalone statement position, `Ok` discards its payload and `Error` raises
the throwable error or wraps it in a catchable `NativeError`; `_ =` deliberately
discards either outcome.

## 1. Values, references, places, and projections

- Scalars, tuples, enums, ranges, and declared value types copy as independent
  values. `Object` and class instances are reference objects; `Dynamic` is a
  tagged value, not a universal type root. `Float` is an exact base-ten decimal scalar (the default
  fractional type, no `NaN`, no infinity); the IEEE 754 binary family is
  `Float16`…`Float128` (`Float` = `Float64`), written
  with an `f` literal suffix. The two never combine implicitly.
- Integer `/` produces an exact `Decimal`. Every `T(expression)` conversion
  evaluates the complete expression normally and converts only its final
  value; a target type never propagates into nested operands.
- Classes, `String`, `Array`, `List`, `Map`, and `Set` are reference-backed.
  Assigning, passing, returning, or capturing a **complete variable** shares
  its referent.
- A place such as `users[0].name` on the left of `=` mutates original storage
  when permissions allow.
- Reading a field, element, iterated item, destructured component, pattern
  binding, returned projection, or argument projection yields the stored value.
  A value (scalar, tuple, enum, range) is copied. A reference shares the same
  object. A copied tuple or enum still shares the references it holds. No
  `Clone` is needed. A dynamic property read through `Object` follows the same
  rule and preserves its stored runtime tag.

```zirk
mut users = [User(name: "Ada")]
mut alias = users // shared whole reference
mut first = users[0] // the same User as users[0]
users[0].name = "Grace" // place write
println(first.name) // Grace
```

A slice is a new collection that holds the same elements. `inmut` prevents
rebinding but can allow referent mutation, also through a binding that was read
from a field or element; `inmut::strict` freezes the complete reachable graph and
forbids a weaker alias.

Copying is explicit. `clone()` on a class instance, tuple, or enum copies the
objects it reaches, preserving internal sharing and cycles. `clone()` on a
collection copies its elements and map values in the same way; map keys and set
elements matched by identity stay shared.

Comma-grouped declarations apply one explicit type and permission to every
name. Without explicit initializers, each name receives the type default;
otherwise initializer and destination counts must match exactly. In a
simultaneous assignment, all right-hand expressions evaluate once from left to
right before any write, then their values are assigned positionally. Duplicate
destinations, arity mismatch, incompatible values, rebinding `inmut` or
`inmut::strict`, and mutation through a strict referent are compile-time errors.
This gives `left, right = right, left` swap semantics without constructing a
tuple or exposing a partially updated state.

## 2. Functions and callable values

The native callable type is `Function(P...) => R`; `Fn(P...) => R` is its exact
and preferred alias. Functions, lambdas, bound or unbound methods, and objects
that explicitly implement the callable contract adapt by complete signature.

```zirk
inmut parse: Fn(String) => Result<User, ParseError> = parse_user
mut print: Fn(String) => Void = stdout.println
```

Labels in a callable type govern named invocation. Optional parameters use
`name?: T`; variadics use `...values: T` and expand with `...values` in calls,
collection literals, and `Array(...)`/`List(...)` constructors. The type records
optionality, not a concrete default expression. Parameters are contravariant
and results covariant. There is no implicit partial application.

Lambdas use contextual inference. Recursive lambdas require an explicit
binding type. Closures may escape and the compiler chooses efficient storage:

- immutable captured values are snapshots;
- a captured complete reference shares its referent;
- a member or element that the body reads through a capture is read when the
  closure runs;
- a captured binding written by a closure is lifted into one shared cell;
- assignment shares a closure environment; `clone()` deep-clones it;
- callable identity uses `is`; callables do not implement `==`.

A bound method retains its receiver; an unbound method receives it first.
Receiver-mutation metadata stays compiler-internal. Generators (planned, not available) use `fn gen`,
start lazily, suspend at `yield`, clean up deterministically when abandoned, and
expose failures through their declared `Result`-shaped contract rather than
hiding them in completion. `value |> f(a)` lowers to `f(value, a)` and performs
no asynchronous or collection propagation. Result-to-nullable projection is a
separate context rule and never propagates an error into the surrounding call.

## 3. Classes and contracts

Stored object data is called an **attribute**. Zirk has no `property` language
construct. Accessors are ordinary `get_name()` / `set_name(value)` methods.
Omitted attribute initializers use the declared type's default.

A concrete class `extends` at most one concrete class. It uses `super(...)` for
base construction and `super.method()` for inherited behavior. Public and
protected instance methods are virtual by default; private and static methods
are not. Replacing an inherited concrete implementation — a base-class method
or a trait default — requires the `#override` member marker, exact compatible
parameters, and may return a covariant result. Satisfying an `abstract class`
or `contract` requirement takes no marker. `final` seals a class against
`extends` or a method against override, and class bodies may declare static
nested classes, instance-capturing `inner` classes, and (inside bodies) local
classes. Methods are written without `fn` and without `mut`; receiver mutation
is inferred for the `inmut::strict` check.

An `abstract class` is a nominal requirement set: required attributes and
abstract functions, but no body, constructor, state, or layout. It is adopted
with `implements`, never `extends`. A `contract` declares structural property
and operation requirements; it has no storage or default values. Traits contain
operation requirements and reusable bodies but no properties, constructors, or
state. Classes and dynamic objects can satisfy several contracts. Assigning an
open `Object` to a contract validates its required shape and seals its existing
key set for every alias; extra keys remain present. Contract views expose only
declared members. Trait conflicts require an explicit `#override` and may
select `TraitName.super.method()`. Derivation is explicit. `as` is a strict
checked cast; `as?` returns a nullable cast result.

`Object` is an open, identity-bearing object with string-keyed dynamic
properties. Dynamic property values preserve their Zirk runtime types. Class
instances share the object view and may also expose class-declared fields and
methods. An unknown property read produces `Dynamic`, which must be narrowed
with a checked cast, type test, or `match` before concrete use. Object literals
use `{ name: value }`; quoted keys allow arbitrary strings, and interpolation
inside a quoted key uses ordinary string interpolation. Computed access uses
`object[key]`. Adding, replacing, or removing dynamic properties follows the
reference's mutability; a successful contract check prevents key-set changes.

## 4. Generics

```zirk
fn max<T from Comparable<T> & Clone>(left: T, right: T): T
class Cache<K from Hashable & Equatable, out V> { ... }
```

> **Implementation status:** `Comparable`, `Hashable` and `Equatable` cannot
> be named as constraints yet; `Clone` can. Operators come from the class's
> operator methods.

Constraints may name contracts, traits, abstract requirement classes,
concrete bases, or native contracts. Inference uses arguments, receiver,
expected result, callable context, and constraints, but never guesses between
ambiguous solutions. Explicit arguments resolve ambiguity. Defaults are
trailing only. Generic methods are allowed; constructors do not introduce a
separate generic parameter list, so factories cover that need.

Generics are invariant unless declared `out` or `in`; every use position is
checked and mutable APIs normally force invariance. Recursive constraints are
legal. `Box<T>` supplies managed indirection for an otherwise infinite inline
layout. Runtime type identity preserves all type arguments. Bodies are checked
once against constraints; final code may be monomorphized and equivalent code
shared without erasing observable identity. Associated and higher-kinded types
are deferred. A generic API that returns an element needs no `Clone`.

> **Implementation status:** `Box<T>` is not available yet.

## 5. Algebraic data and matching

`Tuple<A, B>` is the type of `(a, b)`. Access is `result[n]`, where `n` is a
compile-time integer literal. Tuples do not slice. Contracts derive component-wise.

Dynamic objects are reference values and use identity; contracts declare their
structural views. Tuples and enums remain the value aggregates. There is no
record declaration category.

Traditional enums are data-only and expose `.name`, `.value`, `to_string()`,
`from_name()`, and `from_value()`. Mappings are unique; no implicit index,
ordering, or user method exists. Algebraic enums can carry generic payloads,
which are extracted only inside `match`, never by direct destructuring.

Unions normalize order, duplicates, subsumed members, and `Never`; only common
compatible capabilities are accessible before narrowing. Every statement and
expression `match` over a closed domain is exhaustive. Patterns support values,
types, enum variants, unions, regex, alternatives, partial object properties,
and nesting. Guards are not
part of Zirk. Proven unreachable patterns are errors. Bindings hold the
matched values; a reference binding shares the object. Direct destructuring supports tuples, partial object properties with an
object rest binding (`{ field, ...rest }`), and ordered collections with a rest
binding (`[first, ...rest]`);
enum destructuring remains invalid. `Never` unifies with every branch result type.

> **Implementation status:** grouped alternatives, and object or list patterns
> inside `match`, are not available yet. A direct object pattern needs a
> `...rest` binding.

Unions and intersections are recursive n-ary type expressions; intersection
binds more tightly, and explicit grouping overrides precedence. Canonical
identity is independent of source order and alias spelling. Assignability
checks every possible source-union member and every required intersection
constituent. Literal types preserve their canonical value and owning type,
including temporal values and recursively immutable user-defined values
accepted by constant evaluation. Contextual object literals select a unique
structural union alternative by required members and literal discriminants;
ambiguous or unmatched literals are errors. Boolean, null, type, and literal
tests refine only the reachable branch, and mutation or escaping effects
invalidate facts that are no longer sound. `satisfies` checks compatibility
while preserving the expression's inferred type. Generic aliases and erased
type operators are specified in [`ZIRK_LANGUAGE_SPEC.md`](ZIRK_LANGUAGE_SPEC.md)
§3; their evaluation, relation, normalization, and expansion budgets are
source-located and never return partial results.

## 6. Collections and iteration

`Array`, fixed arrays, `List`, `Map`, and `Set` are reference containers;
`Range` and tuples are values. A range uses `..`/`..=` with optional `:step`;
an omitted step follows its bounds, and range elements expand in collection
literals and `Array(...)`/`List(...)` calls. Whole-variable assignment aliases, and index,
entry, iterator, destructuring, and returned component reads yield the stored
values.

`String`, tuple, array, and list indexing accepts negatives. Missing direct
access is a typed controlled error. `get` returns `Result`; nullable value
contexts project that same result when callers intentionally collapse lookup
errors to absence. Collections do not expose a parallel `get_or_null`.

`String`, arrays, and lists slice with `[start:end:step]`; tuple, map, and set do
not. End is exclusive. Positive or omitted step defaults to `(0, length, 1)`;
a negative step defaults to `(length - 1, before-first, negative-step)`. Thus
`[::]` copies all, `[::-1]` reverses, and `[n:w]` uses step `1`. Step zero and
explicitly out-of-bounds indexes are errors: Zirk does not clamp explicit
bounds. A slice is a new collection that holds the same elements. Replacement must have exactly
the same length; list resizing uses an explicit structural operation.

Array/list equality is ordered, map equality compares mappings, and set
equality compares membership. Required element/key contracts control whether
an operation exists.

These are the language's own declarations, shown for reference; a program does
not declare them again.

```zirk
enum Iteration<T> { Item(value: T), Done }
contract Iterable<out T> { iterator(): Iterator<T> }
contract Iterator<out T> { next(): Iteration<T> }
```

Ordinary loops yield the stored values. Structural mutation
invalidates active iterators deterministically. Explicit read-only views may
share storage for a checked lifetime; mutable iteration is deferred. `Range`
is a finite lazy reusable value iterable. Collection transformations are eager;
iterator adapters are single-pass/lazy and require an explicit materialization
terminal. Concurrent streams remain a separate contract so iteration never
hides a suspension boundary. List growth is automatic and allocation capacity is not a public
source-level API.

## 7. Mandatory contributor reading order

1. [`ZIRK_SPEC_FINAL.md`](ZIRK_SPEC_FINAL.md): authority and invariants.
2. This checkpoint: accepted cross-feature semantics.
3. [`ERROR_RESOURCE_PERMISSION_SEMANTICS.md`](ERROR_RESOURCE_PERMISSION_SEMANTICS.md): accepted failure, cleanup and authority semantics.
4. [`ZIRK_LANGUAGE_SPEC.md`](ZIRK_LANGUAGE_SPEC.md): normative language.
5. [`ZIRK_RUNTIME_SPEC.md`](ZIRK_RUNTIME_SPEC.md): runtime and enforcement.
6. [`ZIRK_STDLIB_SPEC.md`](ZIRK_STDLIB_SPEC.md): native and library contracts.
7. [`ZIRK_COMPILER_SPEC.md`](ZIRK_COMPILER_SPEC.md): checking and tooling.
8. [`handbook/README.md`](handbook/README.md): teaching and examples.
9. `openspec/specs/` plus an active change's artifacts: implementable rules.

`01_plantilla_zirk.md`, roadmaps, archived changes, and old phase discussions
preserve provenance; they do not outrank the sources above.

---

**Previous:** [Master Specification](ZIRK_SPEC_FINAL.md) · **Next:** [Errors, Resources, and Permissions](ERROR_RESOURCE_PERMISSION_SEMANTICS.md)
