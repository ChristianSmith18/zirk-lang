# Zirk — Language specification

<p align="center">
  <img src="assets/zirk-clean.svg" alt="Zirk Logo" width="160" height="160" />
</p>

This document defines the public semantics of `.zrk` source code.

## 1. Lexical structure

Zirk is case-sensitive. Blocks use `{}`. The semicolon is optional for the
parser where there is no ambiguity, but the official formatter adds it. Both
`//` and `/* ... */` are supported; documentation uses multi-line documentation
comments.

Regex literals use `re'pattern'`. The lexer recognizes `**`, `**=`, `..=`,
`do`, `gen`, and `yield`. An unterminated regex is diagnosed at its opening
delimiter.

Strings use either `"…"` or multiline `'''…'''` delimiters. The latter keeps
physical content, escapes and interpolation, but removes the exact leading
character prefix of the opening delimiter from every non-empty content line.
The closing delimiter is alone on a line at or right of that edge; violations
and unclosed literals are diagnostics.

Object literals are ordinary Zirk expressions. Bare identifier keys denote
their literal names, quoted keys may contain arbitrary strings, and quoted
interpolated keys use the same conversion as string interpolation:
`{status: "ok", "{dynamic_key}": value}`. Values are normal Zirk expressions.
JSON is produced by `JSON.stringify`; a quoted-key object literal is not a
serialized JSON document.

Conventions:

- variables, functions, methods, parameters and files: `snake_case`;
- classes, contracts, traits and enums: `UpperCamelCase`;
- constants and globals: `UPPER_SNAKE_CASE`;
- named parameters: `name: value`;
- aliases in imports and destructuring: `Original -> Alias`.

## 2. Variables, scopes and globals

```text
mut count: Int32 = 0;
inmut NAME: String = "Zirk";
inmut::strict CONFIG: Config = Config();
```

`mut` allows reassignment and, for a reference, mutation of its referent.
`inmut` freezes the binding but still permits mutation through the reference.
`inmut::strict` freezes both binding and reachable state. A strict reference
cannot yield a mutable alias and cannot be acquired while an accessible mutable
alias exists; `clone()` may create an independent mutable value when supported.
Uppercase is a convention, not semantics encoded in the name.

Inference is allowed where it is unambiguous. Every type has a default value;
flow analysis prevents reading a variable that is not yet available.

Reference boundaries are syntactic and observable. Assigning, passing,
returning or capturing a variable that contains a complete reference shares
that reference. Reading a projection such as `user.name`, `users[index]`, a
destructured component or pattern binding yields the stored value: a value
copies and a reference shares the same object. No `Clone` is needed. A slice is
a new collection that holds the same elements. A projection used as a place, as
in `users[index].name = "Grace"`, writes original storage. `clone()` is how a
program asks for an independent copy. On a collection it
copies the elements and map values too; map keys and set elements matched by
identity stay shared.

Comma-grouped binding syntax supports declarations and simultaneous assignment.
A declaration such as `mut first, second: String;` creates two independent
bindings of the same declared type and initializes each with that type's
default. Initializers must have exactly the same arity as the declared names:

```zirk
mut left, right: Int32 = 3, 4;
```

Simultaneous assignment also requires exact arity:

```zirk
left, right = right, left;
```

Every right-hand expression is evaluated exactly once, from left to right,
before any destination is written. Each produced value is then checked against
its corresponding destination and committed from left to right. A destination
may appear only once. Rebinding an `inmut` or `inmut::strict` binding is a
compile-time error. A projected place may be updated through a reference only
when its referent permissions allow it; `inmut::strict` therefore rejects every
such internal write. The syntax is assignment, not tuple construction or
destructuring, and a count mismatch is always a compile-time error.

There are block, function, file and module scopes. A file symbol does not leave
it unless published with `share`.

An ordinary local cannot hide another still-visible local or parameter. Lambda
parameters are the deliberate capture exception: the plain name selects the
lambda-local binding and `this.name` selects the captured outer value.

Only an `application` may declare globals in `.zkinit`; packages cannot
own application state. Keys need not be uppercase. A declaration is either a
type shorthand or an expanded object:

```text
globals {
    retry_limit: UInt32;
    settings: {
        type: Settings;
        from: "src/config.zrk";
        readonly: true;
    }
}
```

Expanded entries require `type`; `default`, custom-type `from`, and
`readonly` are optional. `from` is a project-relative source file. `readonly`
defaults to `false`; `true` prevents `Global.set` but not `Global.get`. When no
explicit default is supplied, built-ins use their normal type default. Custom
objects use constructor parameter defaults, falling back to each parameter
type's default. A custom type or default that cannot be resolved is diagnosed
before execution.

The compiler infers a global's type from its literal manifest key:

```zirk
inmut settings = Global.get("settings"); // Settings
Global.set("retry_limit", 4); // checked as UInt32
mut changes = Global.watch("retry_limit");
```

An explicit generic argument cannot override the declared type. Unknown or
dynamic keys are rejected where compile-time key resolution is required.
`Global.set` replaces a snapshot, not a mutable alias. Equal values do not
advance revisions or emit events. `Global.watch` captures an atomic initial
snapshot, emits no initial event, and returns each actual change with
`previous`, `current`, and `revision`. Delivery is ordered and bounded;
subscriptions close explicitly or with their owning scope, and a slow observer
receives a lag error and can recover from a fresh snapshot.

Global initialization occurs after project/dependency validation and before
imported modules and application entry statements. A failed initializer
prevents those bodies from running.

## 3. Type system

Typing is static with inference. `Object` is the common reference-object view
for dynamic objects and class instances; it is not a root type for scalars,
tuples, or enums. `Dynamic` is a tagged value used when a property's concrete
type is not statically known, and requires checked narrowing before typed use.
Types are grouped as compiler primitives, native values, native references,
user-defined values or references, and special types. Capabilities such as
equality, comparison, hashing, cloning, iteration and arithmetic come from
contracts.

Fundamental families:

- signed `Int8`, `Int16`, `Int32`, `Int64`, `Int128`, with `Int` and `Integer`
  aliasing the default `Int32`;
- unsigned `UInt8`, `UInt16`, `UInt32`, `UInt64`, `UInt128`;
- `Decimal`, an exact base-ten decimal (a 128-bit integer coefficient with a
  decimal scale, up to 38 significant digits); it is the default fractional
  type and has no width family, no `NaN` and no infinity; `Dec` is an alias;
- binary `Float16`, `Float32`, `Float64`, `Float128`,
  with `Float` aliasing `Float64` — IEEE 754 for graphics, DSP,
  numerics and C interop, written with an `f` literal suffix (`1.5f`, `1.5f32`);
- primitive `Boolean`, exactly `true` or `false`;
- primitive `Char`, exactly one Unicode grapheme, even when composed of
  multiple code points and bytes;
- native reference `String`, a mutable Unicode grapheme sequence with shared
  aliasing and an adaptive internal index/cache;
- immutable native temporal values `Date`, `Time`, `DateTime`, `Instant`,
  `ZonedDateTime`, `TimeZone`, `Duration` and `Period`;
- special `Void`, `Never`, `Null`, `Object`, `Dynamic` and collection families.

There is no numeric truthiness. `Boolean?` admits `null`; `Boolean` does not.
There is no `undefined`.

### Type algebra, singleton types and type-level expressions

Type expressions are recursive. `&` binds more tightly than `|`; parentheses
override precedence, and `T?` is equivalent to `T | Null`. Unions and
intersections accept any number of members, flatten nested members of the same
operator, remove duplicates and `Never`, and remove members already subsumed
by a wider member. Their identity does not depend on source order or alias
spelling. An intersection proves only the capabilities of all its checked
members; it does not manufacture an unrelated nominal class or enum identity.

Assignability checks every possible source-union member and requires an
intersection destination to satisfy every constituent. A destination union
accepts a value if at least one alternative accepts it. `Dynamic` remains a
runtime-tagged value and must be narrowed or checked before concrete use;
error-recovery `Unknown` is not a source-language escape hatch. Before a
union is narrowed, only compatible members available on every alternative may
be read or called. A common property read has the normalized union of the
property result types; writes must be valid for every possible destination.

Literal and constant types preserve one canonical value and its owning type.
The literal domains include Boolean, signed and unsigned integer widths,
Decimal, binary Float, String, Char, Null, Duration, Date, Time, DateTime,
Instant, TimeZone, ZonedDateTime, Period, enum variants with their payloads,
tuples, and recursively immutable user-defined values accepted by constant
evaluation. Integer width and
signedness remain part of identity; Decimal equality uses its normalized
coefficient and scale; Float singleton equality uses the specified ordered
runtime equality, so NaN is never a singleton and signed zero follows that
equality. Temporal values use their validated canonical representation.
Zone-dependent canonical values include the pinned time-zone rule-data
identity. Mutable object identity and mutable aliased state are not constant
values.

Singleton values are assignable to their owning value type. Inference retains
a singleton when a declaration, union alternative, constant expression, or
immutable context requires it. Ordinary mutable bindings widen unless a
narrower invariant is proven. A binding without annotation keeps the literal
when it is `inmut` and the value's declared type is a literal or a union of
literals; narrowing a value declared with the base type, or binding it as
`mut`, gives the base type. Using a kept literal in an operator, call or
conversion treats it as its base type. Contextual object literals are checked against
all viable structural alternatives, including nested properties; literal
discriminants such as `active: true` select the matching alternative. The
checker rejects zero or multiple viable alternatives instead of choosing by
declaration order. Anonymous object shapes support required and optional
properties and the ordinary `inmut`/`mut` property modifiers. Read-only or
otherwise stable discriminants may support flow facts; writes, mutable
aliases, and calls that may mutate a path invalidate those facts.

Conditions refine only the reachable branch. Boolean conditions, null
comparisons, type tests, and literal equality remove only alternatives proven
impossible; the declared type is unchanged after the branch. The same
canonical equality rule is used for checking, narrowing, matching, and
exhaustiveness. `satisfies` checks assignability without converting or
narrowing the expression and preserves its inferred type.

Generic aliases may declare constrained, defaulted type parameters and may
target complete recursive type expressions. Recursive aliases require a
value-bearing guard. The erased type language also supports `keyof`, indexed
access, conditional types with `infer`, mapped types with key remapping and
modifier control, finite template-literal types, and the standard utility
aliases. Conditional distribution applies to a naked type parameter and may
be suppressed by grouping. Inferred variables are scoped to the true branch;
operators respect ordinary visibility and cannot expose private members.
Standard utilities include property selection, omission, partial/required and
read-only transforms, finite-key `Record<K, V>` mapped-object construction,
union extraction and exclusion, null removal, callable parameter/result
extraction, and applicable task-result unwrapping. Generic inference combines
argument, receiver, expected-result, callable-context, and constraint
evidence; it respects
declared variance and reports incompatible ambiguity rather than choosing the
first candidate. These operators have no runtime representation.

Constant evaluation is deterministic and effect-free. It accepts supported
scalar and temporal literals, pure arithmetic, explicitly constant functions,
enums, tuples, and recursively immutable values. I/O, environment access,
network, filesystem, clock, randomness, tasks, mutable globals, and unknown
native calls are rejected. Evaluation is bounded to 100,000 fuel steps, 32
call frames, aggregate depth 64, and 1 MiB per canonical value. Type-relation
solving is bounded to 100,000 pair visits and depth 256; each normalized union
or intersection is bounded to 256 source or flattened members. Template
expansion is bounded to 10,000 generated members and 1 MiB of generated type
source. Exceeding a limit produces a source-located `E0482`
diagnostic; the compiler does not return a partial result or silently widen.

Literals admit scientific notation (`1e2`) and `_` as a separator
(`1_000_000`). A suffix-less fractional literal is an exact `Decimal`; an `f`
suffix (`1.5f`, `0.1f128`) makes it a `Float`; an optional width (`f16`,
`f32`, `f64`, `f128`) selects the `FloatN` type. `Decimal` is the default
fractional type and takes no suffix. A suffix-less literal that
needs more than 38 significant digits to be exact is a compile error that
suggests the `f` suffix. `Decimal` `+ - *` and integer `**` are exact; `/`, `%`,
`sqrt` and fractional `pow` round half-to-even to a 28-significant-digit
budget. `Decimal` has no `NaN` and no infinity — coefficient overflow and
division by zero are controlled errors. `Float` keeps IEEE 754 behavior:
explicit positive and negative infinity, no valid `NaN`, and a `NaN`-producing
operation as a controlled error. `Decimal` and `Float` never combine in one
operation — an explicit `Float(x)` / `Decimal(x)` conversion is required.
Duration suffixes are `ns`, `us`, `ms`, `s`, `m`, `h`, `d` and `w`; calendar
months and years use `Period`.

Ordinary overflow produces a controlled error; wrapping, saturating and checked
variants must be explicit operations. Safe widening may be implicit where
unambiguous; signed/unsigned and lossy conversions are explicit. Every integer
converts implicitly and exactly to `Decimal`; mixed integer and `Decimal`
arithmetic produces `Decimal`, and mixed integer and `Float` arithmetic
produces `Float`.

`/` is mathematical division: two integer operands produce an exact `Decimal`,
so `3 / 4 == 0.75`. A native scalar conversion `T(expression)` evaluates the
complete expression under its ordinary rules and converts only the final
result. It never propagates `T` into nested operands: `Int32(3 / 4)` converts
the completed `Decimal` quotient, while `String("value=" + 42)` remains invalid
because the mixed concatenation itself is invalid.

Every value-producing type automatically satisfies the standard
`Stringifiable` trait and answers `to_string(): String`; `print`, `println`
and string interpolation invoke it. The trait supplies a default body, so a
class replacement uses `#override`. `Void` and `Never` have no text form.
Absent nullable values render `<Null>`, collections render recursively, ranges
mirror their literals, and opaque handles render `<TypeName>`.

## 4. Nullability, equality and operators

`T?` is equivalent to `T | Null`. Safe access uses `?.` and the fallback value
uses `??`.

- `==` and `!=`: type-defined value equality; classes and `Object` do not infer
  structural equality.
- `is`: same instance, only for types with observable identity.
- Comparators: `<`, `<=`, `>`, `>=`, per the contracts of the type.
- Logical: `&&`, `||`, `!`, booleans only.
- Arithmetic and compound: `+`, `-`, `*`, `/`, `%`, `**`, `+=`, `-=`, `*=`, `/=`, `%=`, `**=`.
- Increment: `count++`, `count--`, `++count`, `--count`, preserving conventional
  postfix/prefix semantics.
- Ternary: `condition ? when_true : when_false`.

Integer remainder keeps the dividend sign, so `-10 % 3 == -1`. Converting a
fractional result to an integer truncates toward zero after validating range,
so `Int32(-10 / 3) == -3`. `String + String` concatenates;
`String * Integer` and `Integer * String` repeat with a checked non-negative
count (`"ja" * 3 == "jajaja"`). A negative/non-integer count or impossible
allocation is a controlled error. Boolean admits only equality and
short-circuit logical operators. Native types expose no undocumented operator.

Operators may only be overloaded through contracts defined by the language; an
overload cannot alter precedence or arity.

User-defined types implement those contracts with reserved methods such as
`_add` and `_subtract` in safe code. Application code cannot reopen native
types or replace their fundamental behavior; `unsafe` remains for memory and
ABI operations, not ordinary operator implementation.

## 5. Control flow and pattern matching

`if`/`else`, traditional `for`, `for ... in`, `while`, `do ... while`, `loop`,
`break` and `continue` are included.

Parentheses around a control-structure header are **optional** in every one of
these forms and in `match`. The canonical style, which the formatter produces
and the documentation uses, omits them; writing them is valid and changes
nothing:

```text
while pending { }        // canonical
while (pending) { }      // equally valid
```

`if` may be an expression when every branch produces compatible types. The
ternary is preferred for a short value choice. An effect-only `if` may govern
one immediate statement without braces:

```text
if closed return;
```

The traditional loop is `for mut i = 0; i < 10; i++ { ... }`. A post-condition
loop is `do { ... } while condition;` and always executes its body once.

`match` over a closed domain is exhaustive in both statement and expression
form. A statement produces `Void`; an expression unifies branch results, with
`Never` compatible with every result:

```text
mut message: String = match result {
    Ok(value) => "Value: {value}";
    Error(error) => "Error: {error}";
};
```

Patterns admit compatible values, types, enum variants, unions, complete-match
regex literals, comma-grouped alternatives, wildcards and nested object/payload
forms. Pattern guards are not part of Zirk: conditional logic belongs in the
branch body. A demonstrably unreachable branch is an error. Pattern bindings
hold the matched values, so a reference binding shares the object. Tuples may be
destructured directly when irrefutable; object property patterns are partial,
and an algebraic enum is unpacked only inside `match`. Rest destructuring
`[first, ...rest]`, `{ field, ...rest }`, and explicit `...value` spread in
calls and collection literals is supported.

Commas group alternative patterns before one `=>` body. A regex literal is a
string pattern, and nested patterns compose:

> **Implementation status:** grouped alternatives, object and list patterns
> inside `match`, and literal or variant patterns inside a variant's field are
> not available yet. A direct object pattern needs a `...rest` binding.

```text
match input {
    re'^[0-9]+$' => parse_number(input);
    _ => reject(input);
}

match event {
    UserCreated({ id, name }) => audit(id, name);
    _ => ignore(event);
}
```

`match with` acquires a `Resource<E>` and guarantees it is closed when any
branch ends, including error, exception, `return` or cancellation:

```text
match acquire_resource() with resource {
    Ok(resource) => process(resource);
    Error(error) => report(error);
}
```

The resource is closed before the value is delivered and cannot escape directly
or indirectly.

## 6. Functions and closures

```text
fn add(a: Int32, b: Int32): Int32 {
    return a + b;
}
```

The native callable type is `Function(P...) => R`; `Fn(P...) => R` is its exact
alias and the conventional spelling. Parameter labels may be written when a
callable publishes named invocation. Optional parameters use `name?: T`, a
variadic uses `...values: T`, and defaults belong to the concrete function, not
the callable type. Parameters are contravariant and results covariant; expected
failure remains explicit in a result such as
`Fn(String) => Result<User, ParseError>`.

Local inference, typed optional parameters (`name?: String`), nullable types
(`String?`), default values, named parameters and variadics (`...values`) are
supported. Optional positional parameters follow required ones. A variadic
parameter is an ordered read-only `Iterable<T>` inside the function body. The
same `...expr` syntax expands any `Iterable<T>` into positional arguments,
array/list literals, and `Array(...)`/`List(...)` constructor calls. Rest
destructuring `[first, ...rest]` collects remaining ordered elements, and
`{ field, ...rest }` collects remaining object properties.
There is no traditional overloading; unions, generics or different names are
used instead.

Lambdas are equivalent to function values:

```text
import { println } from std.io::stdout;

inmut ADD = (a: Int32, b: Int32): Int32 => a + b;
inmut SUBTRACT = (a: Int32, b: Int32): Int32 => a - b;
inmut ACTION = (): Void => {
    println("ok");
};
```

A contextually typed lambda may omit parameter/result annotations; without a
complete context its parameters and block result must be explicit. Closures may
escape through parameters, returns, attributes and collections. Immutable
value captures are snapshots, a whole reference capture shares its referent,
a member or element read through a capture is read when the closure runs, and a
mutable binding written by closures is lifted into one shared compiler-managed
cell.
Escape analysis selects inline/stack or managed storage without changing
behavior. Assignment shares a closure environment; `clone()` deep-clones it
when all captures are cloneable. Callables have identity through `is` and no
structural equality.

A lambda is written without `fn`. When a lambda-local name collides with
a capture, `this.name` selects the capture (not available yet: give the local a
different name). Naming a function produces its
callable directly. `receiver.method` binds the evaluated receiver;
`Type.method` exposes an unbound receiver as the first parameter. A bound
callable preserves receiver mutation requirements internally. Partial
application is never implicit. A class may adapt to `Fn` only through the
explicit callable contract.

## 7. Objects and data types

```text
class User implements Serializable {
    inmut id: UInt64;
    name: String;

    construct(id: UInt64, name: String) {
        this.id = id;
        this.name = name;
    }
}

mut user = User(1, "Cristian");
mut named_user = User(name: "Cristian", id: 1);
```

The constructor is called `construct`; there is no `new`; the current instance
is `this`. Visibility is `public`, `private` or `protected`. An unmodified class
attribute is `public mut`; either modifier may be written explicitly. In a
class with a written `construct`, every omitted attribute receives its type
default before explicit initializers and constructor execution. A constructor may finalize an `inmut` attribute before
the instance becomes available. An `inmut::strict` attribute takes its value
only from its declaration or from a promoted constructor parameter; a
constructor body cannot assign it. While an attribute whose type has no default
is still empty, a constructor cannot call a method, a base constructor, or a
function that would read it. There is no property declaration or implicit
accessor dispatch; APIs use ordinary `get_` and `set_` methods.

`contract` is the structural declaration for required properties and
operations. `Object` is the open, identity-bearing object type; it accepts
class instances and object literals, but not scalars, tuples, or enums. A
property read through an open `Object` has type `Dynamic`; checked narrowing
makes a concrete type available. Dynamic object properties preserve nested
reference identity when read. Object literals use `{ name: value }`, quoted
keys, and quoted interpolated keys such as `"{dynamic_key}"`; computed access
uses `object[key]`. Successful contract conformance seals the existing key set
across aliases while preserving extra properties on the object.

A `class` constructor parameter carrying one or more member modifiers declares
and initializes a field with the same name. For example,
`construct(public name: String, private inmut id: UInt64)` is equivalent to
explicit field declarations followed by assignments from the parameters. The
parameter remains available in the constructor body. Promotion is restricted
to a single `class construct`; it cannot be variadic or duplicate a declared
field. A promoted field is an ordinary field: every method may use it.

A class with no written `construct` has an implicit zero-argument constructor.
It is not materialized in source or tooling. For a subclass it invokes an
accessible zero-argument base constructor; construction is rejected at the
call site when the base needs arguments. Declaring any `construct` removes the
implicit constructor.

A top-level class with no written `construct` and no base class also receives
its public fields by name, in any order: `NewItem(name: "lamp", price: 5)`. A
public field that is not nullable and has no initializer is required, and
leaving it out is a compile error that names it. The others keep their
initializer or `null`. A field filled by a decorator, such as `@Env`, is not
asked for. Positional arguments are rejected, because nothing in the class says
that the order of its fields is part of its use.

A class may declare multiple `construct` members when their effective
positional parameter signatures differ. Parameter labels do not distinguish
constructors that accept the same positional arity and types: declaring both
`construct(x: Int32)` and `construct(y: Int32)` is an error. Resolution uses
arity, type and argument labels, including reordered named arguments, and
rejects genuinely ambiguous calls. This exception does not enable ordinary
function or method overloading.

Named calls use `name: value`. When a simple visible identifier has exactly the
parameter name, `name:` abbreviates `name: name`, so
`client.get(timeout:, url:)` is explicit, reorderable named binding rather than
positional inference. After the first named argument, every remaining argument
must be named. Repeated labels, missing shorthand variables and shorthand on a
member expression are compile-time errors.

Inside a `class`, `abstract class`, `contract` or `trait` body a
method is declared without `fn`: `name(params): Return { ... }`, while a field
keeps `name: Type;`. `fn` remains only for top-level functions, function types
(`fn(Int32): Void`), `fn dec`, `unsafe fn` and `extern "C" fn`; writing `fn`
inside a type body is a targeted compile-time error. `mut` does not apply to
methods either: whether a method mutates its receiver is inferred by the
compiler — a method mutates if it writes `this.*` (directly or through a place
rooted at `this`) or calls another inferred-mutating `this` method, computed by
fixed point over the intra-class call graph. For an `inmut::strict` receiver,
calling an inferred-mutating method is an error whose diagnostic shows the
mutation chain; plain `inmut` is unaffected, and methods without an analyzable
body (`extern "C"` callables) are conservatively treated as mutating. `mut` on
fields and local bindings is unchanged.

A concrete class may `extends` one concrete class and uses ordinary `super(...)`
or `super.method()`. Public/protected instance methods dispatch virtually by
default; private/static methods do not. Replacing an inherited concrete
implementation — a base-class method or a trait default — requires the
`#override` member marker, written on its own line above the method; the method
keeps exact parameter contracts and may narrow the result. Satisfying an
`abstract class` or `contract` requirement needs no marker, and writing
`#override` where nothing is overridden is an error (a warning when it merely
satisfies a signature-only requirement). `#override` applies only to instance
methods, never to fields, constructors, nested classes or `static` members.

Classes are inheritable by default, and `final` opts out: a `final class`
cannot be extended (it may still implement contracts and be instantiated) and a
`final` method cannot be overridden. `final` and `abstract` on the same class
are contradictory and rejected; a `final` method inside a `final class` is
redundant and produces a warning. `final` on fields, constructors, contracts,
or traits is an error — attribute mutability is covered by
`mut`/`inmut`/`inmut::strict`.

A class body may also declare nested classes. `class Nested {}` is a static
nested class: pure namespacing under the canonical name `Outer.Nested`, with no
access to the enclosing instance, arbitrary depth, and ordinary member
visibility. `inner class Inner {}` captures the enclosing instance through a
hidden `outer` field and a hidden constructor parameter; inner methods may
reference `outer` and access `private`/`protected` members of the enclosing
class, and the outer class may access private members of its inners. An `inner`
class may not declare `static` members. Construction binds an enclosing
instance: `Inner()` inside `Outer` captures `this`; outside, `o.Inner()`. A
`class` declaration is also a valid statement inside a function, method or
constructor body: a local class is scoped to its block, receives a mangled
canonical name and does not capture enclosing local variables. Anonymous
classes (`Contract() { ... }`) are not part of the language — a local class or
a closure is the idiomatic replacement.

An `abstract class` is instead a nominal set of required attributes and
`abstract` method signatures with no constructor, body, allocated state or
layout contribution; a class adopts it with `implements`. A `contract` is the
single structural declaration for required properties and operation signatures.
Properties specify types and mutability but have no storage or defaults;
operations specify signatures but have no bodies. Traits retain reusable
operation bodies and compose with classes through `implements`. Classes and
open dynamic objects may satisfy multiple contracts. Static shapes are checked
at compile time; a value known only as `Object` is checked at runtime.
Successful conformance seals the object's complete existing key set across
aliases, retains extra properties, and exposes only declared members through
the contract view. Cycles and incompatible requirements fail. Competing trait
defaults still require `#override` or `TraitName.super.method()`.
Capability derivation is always requested explicitly.

Generics use `<T>` and combined constraints use `from A & B`:

```text
fn serialize<T from Clone & Serializable>(value: T): String { ... }
```

Trailing generic defaults are allowed. Inference uses arguments, receiver,
expected result, callable context and constraints but never guesses. Parameters
are invariant by default; `out T` is restricted to output positions and `in T`
to input positions, while mutable storage requires invariance. Recursive
constraints are allowed when verifiable; `Box<T>` supplies managed indirection
for otherwise infinite inline values. Associated and higher-kinded types are
not initially included. Generic bodies are checked once against constraints;
portable IR retains complete instantiation identity and final builds may
monomorphize or share code only without observable or ABI change.

> **Implementation status:** `Box<T>` and self-referential enums are not
> available yet.

Additional data types:

- traditional enums, whose unmapped cases expose their exact names as default
  string values and may map with `->` to compatible string or numeric values;
- algebraic enums with zero or more associated typed values, unpacked only by
  `match`; enums are data-only and declare no user methods;
- aliases via `type`;
- unions `A | B`;
- open reference objects with dynamic string-keyed properties and identity;
- immutable heterogeneous tuples typed `Tuple<A, B>`, constructed `(a, b)` and
  indexed only by compile-time integer literal `tuple.n`;
- fixed-length arrays written as `T[]`, canonically sized as `T[n]`, or
  constructed as `Array<T>(n)`; resizable `List<T>`; `Map<K,V>` and `Set<T>`.

A union is order-independent and removes duplicates, `Never`, and alternatives
subsumed by a supertype; before narrowing it exposes only common compatible
capabilities. A traditional enum exposes native `.name` and `.value`, plus
explicit name/value lookup, without implicit mapping conversion or declaration
order. Domain behavior for any enum is an external function using `match`.

A normal class has identity, declared state and behavior; an `Object` has
identity and an open set of dynamic properties. Neither gains structural
equality or implicit copying. `clone()` exists only through an explicit
capability and may be derived when every reachable value is cloneable.

## 8. Iteration and functional style

`Iterable<out T>` and `Iterator<T>` define iteration. `Iterator.next()` returns
the native data-only enum `Iteration<T>` with `Item(value)` and `Done`, avoiding
nullable ambiguity. Ordinary iteration binds the stored elements.
Structural container mutation invalidates an existing iterator and its next
operation raises a controlled invalidation error. Explicit `view(slice)` is a
read-only bounded-lifetime shared view; a slice is a new collection that holds
the same elements.

Generators use `fn gen`,
produce values in a suspendable way, preserve locals between `yield` points,
and implement both iteration contracts. `String` is iterable over its public
character units. Collections offer `map`, `filter` and `reduce` without
mutating the source. The pipe `|>` passes the left-hand result into the next
ordinary function, so pure functions need not be methods on the value's class.

`Range<T>` is lazy, iterable and independent of slicing. `start..end` excludes
the end; `start..=end` includes it. Direction follows the relative bounds; an
explicit non-zero step uses `start..end:step` (or `..=:step`), and a computed
bound or step must be braced, as in `0..{number}:2`. A zero step raises
`InvalidStepError`; a dynamic step whose sign moves away from its end raises
`InvalidRangeDirectionError` before iteration or collection allocation. Slicing uses
`[start:end:step]`, permits omitted or negative components, applies to ordered
collections and `String`, and excludes its end. With positive/omitted step,
omitted `(start,end,step)` default to `(0,length,1)`; with negative step they
default to `(last,before-first,step)`. Thus `[::]` copies all and `[::-1]`
copies in reverse. A zero step or explicitly out-of-range bound is a controlled
error. A slice is a new collection that holds the same elements; slice
assignment requires the same number of elements and never resizes.

## 8.1 Temporal values

`Date` is a calendar date; `Time` a clock time; `DateTime` combines them without
a zone; `Instant` is an absolute timeline point; `ZonedDateTime` combines an
instant with an IANA `TimeZone`. They are distinct immutable values in a sealed
`Temporal` capability family. `Date + Time` produces `DateTime`, and assigning
a zone produces `ZonedDateTime`; unrelated combinations are rejected.

Range elements may be integer scalars or `Duration`; range elements in `[...]`,
`Array(...)`, and `List(...)` expand in source order. An unannotated `[...]`
infers `Array<T>`; a `List<T>` destination selects a resizable list. `T[n]`
allocates exactly `n` zero-initialized fixed array slots.

`Duration` is a signed exact timeline quantity with nanosecond precision and a
conceptual `Int128` range. It contains fixed units through weeks and supports
arithmetic, comparison, scalar multiplication/division, ratios and remainder.
Wait/timeout APIs reject negative durations even though temporal differences
may be negative. `Period` contains calendar years, months, weeks and days; it
has no context-free total seconds or ordering. Adding one month to January 31
clamps to the final valid February day; `add_strict` rejects the missing day.

Time zones are canonical IANA zones, not fixed offsets. Ambiguous and
nonexistent local times reject by default; explicit earlier/later and
previous/next-valid policies resolve them. Temporal construction, parsing,
formatting, overflow, invalid dates/times/zones and DST resolution use
controlled typed errors.

## 9. Errors

`Result<T,E>` is `Ok(T) | Error(E)` and is the primary mechanism for expected
failure, analogous to Go's visible value/error outcome without an invalid
two-value state. A direct `match` or a value context explicitly typed
`Result<T,E>` preserves the complete result. Every other value-demanding
context projects `Ok(value)` to `value` and `Error(_)` to `null`, yielding
`T?`; this intentionally loses the error payload. Use direct `match` or an
explicit `Result<T,E>` binding when the error detail is needed. A Result used as
a standalone expression statement is still a compile error; `_ = operation()`
is explicit discard. There is no `?` and no implicit conversion to or from an
exception. Result combinators preserve a callback's declared exception effect.

Explicit extraordinary exceptions are checked and must be caught or declared
with `throws`. Declared sets participate in `Fn` compatibility. Compiler-known
`RuntimeError` safety failures remain typed and catchable without mandatory
signature declaration.

A method that implements a contract, overrides a method of a base class or
fills an abstract one declares only the errors declared there, or subclasses of
them; `Clone` declares none, so a `clone()` that can throw does not satisfy
`Clone` or `T from Clone`. Arithmetic, shift, cast and the other failures any
expression can raise do not count.

```text
try {
    execute();
} catch HttpError.Timeout(duration) {
    retry_after(duration);
} catch HttpError(error) {
    stderr.println(error);
} finally {
    metrics.flush();
}
```

Catch uses guard-free patterns and exhausts explicit exceptions not propagated.
`throw;` exactly rethrows the current exception; wrapping creates a new
`Throwable` with the original as `cause`. Thrown values are deeply immutable
identities with code/message, cause, suppressed failures and lazy structured
trace. Direct control transfer in `finally` cannot replace an active outcome.

`fatalError(message)` represents an unrecoverable state and terminates the
process after the diagnostic and whatever safe shutdown is possible. An index
error, division by zero, null or invalid state never becomes undefined
behaviour.

## 10. Modules, project and packages

```text
package acme.cli;
share mod terminal from "./terminal";
import { terminal } from acme.cli;
import { stdin, stdout, stderr } from std.io;
```

`package` gives a package root its logical identity. `mod` is a namespace
inside that package; `share mod name from "./path"` is the root's barrel
export and its path is relative and omits `.zrk`. Local paths use quotes;
logical package paths, including standard packages, are unquoted. A package is
the only importable/distributable unit—"library" is ordinary prose for a
package intended for reuse.

`share` publishes a declaration or module; `import` brings selected published
names into a file; `use` only enables application globals. It does not open a
module. Published module members open by default only while their unqualified
name is unique. Thus both `clear()` and `terminal.clear()` are valid after
`import { terminal } from acme.cli;`; a collision requires the qualified form.
Aliases bind the written import name (`import { terminal -> console } from
acme.cli;`) and explicit member imports select one member
(`import { println } from std.io::stdout;`).

After `import { stdout } from std.io`, `println("hello")` resolves to
`stdout.println("hello")`. The same opening rule applies to every published
module, not just `std`; an unimported module, including `stdout`, is never
made available merely by writing its name.

`.zkinit` is a typed declarative DSL, not executable code. Its `project`
object requires `name`, semantic `version`, and `type` (`application` or
`package`), with optional `authors`, `description`, and SPDX `license`.
Applications select `entry` (default `src/main.zrk`); packages select `root`
(default `src/package.zrk`). Repeated `source "path";` declarations choose
project-relative source roots, defaulting to `src`. Applications may list
`build_targets`; explicit CLI `--target` takes precedence, then the manifest
list, then host detection. `zirk run` always selects the host target.

The manifest may also contain `dependencies`, `dev_dependencies`, `globals`,
and the single `requires` block. Dependencies use a stable logical package
name and either a version shorthand or expanded `from` locator. Source imports
always use the logical package name. `zirk.lock` pins exact versions, source,
revision/integrity, and package root. Development dependencies are excluded
from normal builds and consumers.

`native` names C libraries of the project, each with its `.c` files:

```text
native {
    prices: { sources: ["native/prices.c"]; }
}
```

A source is in a folder of the project, and the library also has every `.h` in
that folder and below. The build compiles them with fixed options, and the
`extern "C" fn` of whoever has the library reaches its functions. C that runs by
itself, that has assembly, or that includes a file outside those folders and the
system is an error. Each library is its own resource of `native.call`, for an
application too: the program asks for it when it starts, and a call without
approval throws `PermissionDeniedError`. A package with `native` declares
`native.call`.

> **Implementation status:** C libraries are built on macOS and Linux with
> Clang 16 or newer, for the same system. Windows, `--target` and precompiled
> packages refuse them.

`requires` is one finite list of capability identifiers shared by applications
and packages. `permissions`, `compile_permissions`, and `during` are removed
syntax. Package needs propagate through the locked graph with package identity
and dependency-path provenance. A requirement describes possible behavior but
is not consent. Exact resource approval lives in a signed user-owned store and
is checked at the protected operation. Missing consent does not stop startup:
handled `Result` errors stay local, ordinary value contexts project failure to
`null`, denied effects warn, and no-TTY execution fails closed.

`zirk init` asks for project type, identity, entry/root, optional metadata,
source roots, and application targets, showing the default for each answer.
Enter accepts a default; blank optional answers are omitted. `zirk init -y`
creates the application defaults without a TTY. Existing `.zkinit` files are
never overwritten.

Project entry files execute their top-level statements sequentially; no
source-level `fn main` is required. An explicit `zirk run <path>` chooses a
file for that invocation while retaining containing-project dependencies,
lockfile, globals, and requirements. Pathless `zirk run` uses the project's
configured/default application entry. The compiler checks the full static
import graph before runtime effects. Imported modules initialize once,
depth-first in source import order, before their importer and the selected
entry. Import declarations precede executable file-scope statements.

## 11. Conversion and casts

Safe conversions use constructors or typed methods that may return a `Result`.
Explicit casts admit postfix and prefix forms:

```text
inmut value = source as String;
inmut value = <String>source;
inmut field = <CustomObject>(obj.field).field;
```

Checkable casts fail in a controlled way. Casts that reinterpret memory or
remove guarantees require `unsafe {}`.

## 12. Decorators and reflection

A non-repeatable decorator uses `fn dec`; grouped decorators use
`repeatable fn dec`. Configuration parameters describe each application and
inner blocks select the only five Zirk 1.x targets: `class`, `attribute`,
`function`, `method`, and `parameter`. Parameter includes initialization
parameters; bodyless method signatures can be inspected but not wrapped.

```text
fn dec Route(path: String) {
    class(target) {
        match target.transform {
            Inspect(context) => { validate_path(path); }
            Augment(builder) => { builder.register_route(path); }
            _ => {}
        }
    }
}
```

Expansion follows `Inspect -> Augment -> Wrap`. `match target.wrap` selects
`Before()`, `After(result)`, `After(result, transform)`, `Catch(error)`, or
exclusive `Around(next)`. Compiler values exist only through explicit target,
payload, or local bindings. Wrappers preserve callable contracts and expose any
new error or permission effect.

Applications evaluate top-to-bottom and compose outer-to-inner. Optional
`requires decorators [...]`, `before decorators [...]`, and
`after decorators [...]` validate visible source order without reordering it.
Self-reference and dependency cycles are invalid. `implements` names the
families of a decorator, which are contracts without members. Contiguous applications of a
`repeatable fn dec` form one ordered expansion with explicit `applications`
payloads and typed `application.arguments`.

Member markers such as `#override` are a distinct built-in surface, not
decorators: a `#` marker is checked directly by the compiler and is never
resolved through `fn dec` lookup or decorator expansion, so the `#` and `@`
surfaces do not collide.

Decorators use an immutable validated Syntax API. Expansion is hygienic,
bounded, source-mapped, deterministic and incrementally fingerprinted. The manifest has no separate build-time permission phase; the current Syntax API does not expose external host effects to decorators. Decorators are erased after
expansion: there is no `runtime fn dec`, automatic annotation retention, or
general `Reflection.decorators(...)`. Frameworks explicitly generate ordinary
typed descriptors and registries. General `comptime {}` remains excluded. The
complete normative contract is `DECORATOR_SEMANTICS.md`.

## 13. Safety and low level

Safe code guarantees the absence of use-after-free, uncontrolled null
dereference, data races and undefined behaviour. Indices are checked except
under provably safe optimization.

```text
unsafe {
    mut pointer: Pointer<Int32> = Pointer.from(value);
    pointer.write(20);
}
```

`unsafe` enables specific operations; it does not disable the type checker,
scopes, mutability or permissions. Safe references are non-null and respect
verified lifetimes. Native interoperability uses the C ABI as its stable
boundary; C++ and Rust expose `extern "C"` wrappers.

Unsafe operations form a closed set: pointer construction/dereference/
arithmetic/casts, unsafe native calls, unchecked native construction, untagged
native-union access, weak atomic ordering, and manual internal safety contracts.
An `unsafe fn` requires unsafe at the call site and still uses visible unsafe
blocks around dangerous expressions in its body.

> **Implementation status:** `unsafe {}` is accepted inside a function, not
> yet among the top-level statements of a file.

Ordinary unsafe blocks transactionally isolate writes to managed state and
validated `NativeSliceMut<T>` ranges. Controlled `Error`, exception, checked
trap, or pre-commit cancellation closes newly acquired resources and rolls
those writes back. The compiler/runtime may optimize the journal but cannot
remove the observable atomicity.

Irreversible effects require `commit {}` inside unsafe. Entering the region
publishes pending writes; filesystem/network/process/device effects, unknown
FFI, volatile writes, manual release, concurrent publication, and unbounded raw
writes cannot be promised rollback. Reversible transactions cannot `await`,
spawn work, or expose tentative state. Permissions remain enforced. Full rules
are in `MEMORY_AND_UNSAFE_SEMANTICS.md`.

## 14. Syntax reserved for concurrency

`task`, `await`, `task scope`, `cancellation shield`, and `select` are removed
constructs. The parser reports a targeted removal diagnostic that names the
replacement; `scope` and `shield` are ordinary identifiers.

The delivered Phase 5 source surface includes `concurrent` / `spawn`,
`parallel`, typed channels, scalar `Atomic<T>`, and managed `Thread.run` on
supported native 64-bit targets. `Mutex<T>` exposes scoped access only through
`mutex.with`; its borrowed payload view cannot escape, and the callback cannot
suspend, block, or spawn. Completion combinators and bounded
`Concurrent.detach` are also available, and `std.sync` provides `RwLock<T>`,
`Semaphore`, `Barrier`, and `Once<T>`. There is no `async fn` or
independent `worker`.
Internal `Transfer`/`Share` properties are compiler-derived and never ordinary
user-implemented contracts.

`spawn` also names a method in a class and after `.` or `?.`, as in
`Process.spawn`; there it does not start a task.
