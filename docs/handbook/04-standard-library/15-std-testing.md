# `std.testing`

The `std.testing` module provides direct and fluent assertions. The compiler
discovers tests, suites, hooks, typed fixtures and benchmarks; `zirk test` runs
the tests and `zirk bench` the benchmarks, without adding private access,
permissions, mutable global environment, or release-binary code.

Tests use the same language, type system, visibility, resource, task, and
permission rules as ordinary source files. Testing APIs improve observation and
reporting; they do not weaken the program being tested.

> **Implementation status:** everything on this page is implemented unless it
> is marked as planned. Both runners need a Unix host. The dedicated
> [Testing](../08-testing/README.md) unit owns runner behavior and benchmark
> methodology in greater depth.

## Imports and discovery

Assertions are explicit imports:

```zirk
import { assert, expect } from std.testing;
```

The compiler recognizes `@test`, `@e2e`, `@bench`, suite hooks, and fixtures in
their valid testing files without another import. They are testing declarations,
not retained runtime annotations.

- `@test` is valid only in files ending in `.spec.zrk`;
- `@e2e` is valid in `test/*.e2e.zrk`;
- `@bench` is valid in files ending in `.bench.zrk`;
- suites, hooks and fixtures are valid in any of these files;
- using one outside its context is a compile-time diagnostic.

Test declarations and generated runner registries are excluded from release
binaries.

## Assertion style

Zirk supports both direct `assert` and fluent `expect`:

```zirk
@test
fn calculates_total() {
    assert.equal(calculate_total(order), 120);
}
```

```zirk
@test
fn creates_active_user() {
    mut user = create_user();

    expect(user.name).to_equal("Ada");
    expect(user.active).to_be_true();
    expect(user.roles).to_contain(Role.Admin);
}
```

Official examples prefer `assert` for small, direct checks. `expect` is useful
when several readable expectations describe one subject. A test should use one
vocabulary consistently unless mixing them materially improves clarity.

All assertion methods use `lower_snake_case`. A failure reports the file, line
and column of the assertion itself, so one inside a helper points at the helper.
An assertion is written directly: `assert.equal` is not a value that can be
stored or passed, and `expect(x)` must be followed by a matcher.

## Test outcomes

A test can return any of:

```text
Void
Result<Void, E>
```

A test that returns something other than `Void` writes its return type.

`AssertionError` implements `Throwable` and needs no `throws` clause. It is not a
`RuntimeError`, so code under test that catches `RuntimeError` cannot hide a
failed assertion.

A returned `Error`, thrown `AssertionError`, unexpected throwable, timeout,
cancellation, or leaked resource produces a failed test with its distinct
category.

An assertion aborts only the current case, after which cleanup runs. Independent
tests continue according to the selected runner failure policy. The runner
captures `AssertionError`; outside a runner it remains an ordinary throwable.

## Core direct assertions

The minimum direct vocabulary includes:

```zirk
assert.equal(actual, expected); // `==`
assert.not_equal(actual, unexpected);
assert.identical(first, second); // `is`
assert.not_identical(first, second);
assert.is_true(condition);
assert.is_false(condition);
assert.is_null(optional);
assert.is_not_null(optional);
assert.contains(collection, 2);
assert.empty(collection);
assert.length(collection, 2);
assert.sequence_equal(collection, [1, 2]);
```

Equality is the type's ordinary `==`, and identity is `is`. A type without
equality is a compile error, as it is for `==`; `assert.sequence_equal` compares
an `Array` with a `List`, or reports the first position that differs. A failure
shows the expected and actual values; a literal is shown as written, a value
without a text form as `<value>`, and a secret as `<redacted>`.

Values made of other values show their content: members, a variant with its
data, and the elements of tuples and collections. The description stops three
levels deep and after eight elements, marked `...`. When two arrays or lists
differ, the failure also names the first position that does, or the two
lengths. This text belongs to the failure message; it does not change how the
value converts to `String`.

Floating comparison requires explicit tolerance:

```zirk
assert.approx(actual, expected, tolerance: 0.001);
```

There is no hidden global epsilon. Invalid, negative, or meaningless tolerance
is rejected.

## Results and throwables

`Result` assertions preserve the enum's `Ok`/`Error` model:

```zirk
assert.is_ok(result);
assert.is_error(result);
expect(result).to_be_ok(expected);
expect(result).to_be_error();
```

Expected throwable checks accept a closure so invocation remains explicit:

```zirk
assert.throws<ValidationError>((): Void => { validate(input); });
assert.throws<ValidationError>((): Void => { validate(input); }, code: "INVALID");
expect((): Void => { validate(input); }).to_throw<ValidationError>();
```

The named options `code:` and `message:` constrain what was thrown. Anything
thrown that is not of the expected type leaves the assertion unchanged. A lambda
written at the call, without `return`, runs in place, so it may call functions
that declare `throws`.

## Grouped assertions

Assertions stop at the first failure by default. Explicit `assert.all` evaluates
independent checks and reports every captured assertion failure:

```zirk
assert.all([
    (): Void => assert.equal(user.name, "Ada"),
    (): Void => assert.is_true(user.active),
]);
```

Each closure must be an assertion-only observation. A non-assertion throwable,
cancellation, fatal error, or external failure stops the group immediately and
remains primary. Grouping does not create parallel execution or roll back side
effects.

## Test configuration

All decorator arguments are optional:

```zirk
@test(
    name: "creates a user",
    tags: ["user", "unit"],
    timeout: 2s,
)
fn creates_user() { }
```

The function name is the default display name. Tags are stable filtering labels
rather than permissions or runtime attributes. `timeout:` is a `Duration`
literal and bounds the whole case, including its fixtures and cleanup.

## Suites

`@suite` is Zirk's compile-time equivalent of a `describe` group. It is a
top-level class without a base class that can be constructed without
arguments:

```zirk
@suite(name: "UserService")
class UserServiceTests {
    @before_each
    prepare() { }

    @test(name: "creates an active user")
    creates_active_user() { }

    @test(name: "rejects a duplicate email")
    rejects_duplicate_email() { }

    @after_each
    cleanup() { }
}
```

`@test(name:)` changes one case's display name; it does not form a suite. The
compiler discovers suite membership, validates hooks, and emits a typed runner
registry without executing a `describe` function at startup. Reports use paths
such as `UserService > creates an active user`.

The cases of a suite run one after another on one object of the class, so
fields set by a hook or a case are seen by the later ones. Test methods and
hooks are public instance methods. Suites do not grant access to private
production declarations.

## Parameterized cases

Cases bind tuples to typed parameters in declaration order; with a single
parameter each case is the value itself:

```zirk
@test(cases: [
    (2, 2, 4),
    (3, 4, 7),
])
fn adds(left: Int32, right: Int32, expected: Int32) {
    assert.equal(left + right, expected);
}
```

`cases:` is an array literal. Arity and types are checked during compilation.
Each case is isolated, with its own result and cleanup, and is named by its
text, as in `adds (3, 4, 7)`; repeated texts are numbered (` #2`). A failing
case does not hide the others.

## Hooks and cleanup

The hooks of a suite are methods without parameters:

```zirk
@suite
class Server {
    @before_all
    start_suite() { }

    @before_each
    prepare() { }

    @test
    responds() { }

    @after_each
    cleanup() { }

    @after_all
    stop_suite() { }
}
```

A suite has at most one hook of each kind. A hook returns `Void` or
`Result<Void, E>`, and writes its return type when it is not `Void`.

- `@before_all` runs once before the first case. When it fails, throws, crashes
  or times out, every case of the suite is reported as failed with that reason
  and none of them runs.
- `@before_each` and `@after_each` run around every case. `@after_each` runs
  whether the case passed, failed or threw.
- `@after_all` runs after the cases. Its failure is reported as an error of the
  test file, which fails the run.
- A failure of the test is the primary one; failures of cleanup are added to it,
  and fail a case that had otherwise passed.

A crash or a timeout ends the process, so no cleanup runs in it. The program is
started again for the remaining cases, and `@before_all` of their suite runs
again on a new object. Do not rely on `@after_all` to remove something that
outlives the process.

## Typed fixtures

Fixtures are explicit typed producers, declared in the file that uses them:

```zirk
class TestDatabase {
    mut users: Int32;

    construct() { this.users = 0; }

    add_user(): Int32 {
        this.users = this.users + 1;
        return this.users;
    }
}

@fixture
fn database(): TestDatabase {
    return TestDatabase();
}

@test
fn creates_user(database: TestDatabase) {
    assert.equal(database.add_user(), 1);
}
```

A parameter gets the fixture whose return type is written like its own, or
`Result` of that type and an error. When several fixtures produce the type, the
one named like the parameter is used. A missing, ambiguous or circular fixture
is a compile error. Fixtures can depend on other fixtures through their
parameters. Parameters of a test with `cases:` come from the cases, not from
fixtures.

Every case gets its own fixtures, and each is created once per case even when
several others need it; there is no suite-wide fixture. A fixture whose class
declares that it implements `Resource` is closed when the case ends, whether it
passed or not, in the reverse order of creation. A fixture that returns `Error`
fails the case.

## Fakes, spies, and replacement

General mocking, monkey patching, and replacement of global functions are not
part of `std.testing`. Tests substitute behavior through interfaces, traits,
first-class functions, explicit dependencies, generated typed adapters, or
small handwritten fakes.

Testing helpers may provide typed observation/spying around a callable or
interface implementation, but cannot rewrite an arbitrary global symbol,
violate visibility, suppress permission effects, or modify a standard-library
operation in place.

## Snapshots

A snapshot compares the text of a value with a stored file:

```zirk
@test
fn renders_greeting() {
    mut rendered = "Hello, Ada";
    expect(rendered).to_match_snapshot();
}
```

The file is `snapshots/<test file name>/<case>.snap` beside the test file, where
`<case>` is the function name, `Suite.name` in a suite, and `name[n]` for the
`n`th of parameterized cases. Further snapshots of one case are
`<case>.2.snap` and so on. A file holds exactly the text of the value.

A run compares and never writes: a missing or different snapshot fails the
case. The rest of the case still runs, and the report shows the stored and the
actual value. Only this writes them:

```text
zirk test --update-snapshots
```

The report names each file it wrote or updated. A case whose name would not be
a plain file name (a path separator, `..`, a leading dot), and a snapshot
reached through a symbolic link, are refused. Snapshots of removed cases are
not deleted. A secret is stored as `<redacted>`. Differences are not shown line
by line yet.

## End-to-end tests

E2E declarations exercise public application boundaries. They live in
`test/*.e2e.zrk` files:

```zirk
import { assert } from std.testing;
import { Environment } from std.environment;

@e2e(name: "starts without an undeclared variable", tags: ["config"])
fn starts_without_configuration(): Void {
    assert.is_error(Environment.get_int32("APP_PORT"));
}
```

They receive no implicit filesystem, network, environment, process, shell,
native, or secret authority. Their declared test policy must grant each effect,
and noninteractive CI fails closed when approval is absent.

## Runner commands

The initial command surface is:

```text
zirk test
zirk test --unit
zirk test --e2e
zirk test --all
zirk test --file <path>
zirk test --tag <tag>
zirk test --seed <seed>
zirk test --jobs <n>
zirk test --report human|json|junit
zirk test --update-snapshots
```

`--tag` selects declarations carrying a tag. Selection never grants their
permissions or changes semantics.

`--seed` fixes runner-controlled randomization, generated/property-test data,
and other explicitly deterministic test facilities. Every affected failure
prints its reproduction seed. It does not control `SecureRandom` or
cryptographic behavior.

`--jobs` bounds how many test files run at once. `1` is serial; the default is
the available parallelism.

`--report human` is the default, `json` is for tooling and CI, and `junit` for
other ecosystems. Every format escapes text from the program under test. Secret
values are redacted where the program renders them; what a test prints itself is
reported as written.

`--update-snapshots` writes the snapshots that are missing or differ.

## Benchmarks

`@bench` declarations live in `*.bench.zrk` files and run only through
`zirk bench`, not ordinary tests or release startup:

```zirk
import { Bench } from std.testing;

fn sum_to(limit: Int32): Int64 {
    mut total: Int64 = 0;
    mut i = 0;
    while i < limit {
        total = total + i;
        i = i + 1;
    }
    return total;
}

@bench
fn sums(bench: Bench): Void {
    mut limit = 1000;
    bench.measure((): Int64 => sum_to(limit));
}
```

Testing and benchmarking remain distinct: assertions answer correctness;
benchmarks measure evidence under a recorded environment. See
[Benchmarks](../08-testing/07-benchmarks.md).

## Visibility, permissions, and isolation

A test can access exactly what an ordinary source file at the same visibility
boundary can access. It receives no friend/private access. Test compilation can
include test-only public helpers, but production privacy does not disappear.

Tests receive no undeclared permissions, do not mutate the real process
environment, and do not silently share ports, directories, clocks, randomness,
or mutable globals. Runner-provided isolated facilities remain explicit typed
fixtures. Permission denial, sandbox failure, test failure, and infrastructure
failure remain separate report and exit categories.

## Failure diagnostics

A failure shows the source location, the expected and actual values, the test's
name, what it printed, the operations it was refused, and the seed when one was
given. Output is bounded and truncation is marked. Structured diffs are planned.

---

**Previous:** [← std.crypto](14-std-crypto.md) · **Next:** [std.reflect →](16-std-reflect.md)
