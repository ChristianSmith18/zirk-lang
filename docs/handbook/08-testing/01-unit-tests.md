# Unit Tests

`@test` is valid exclusively in `.spec.zrk` files.

```zirk
import { assert } from std.testing;

class User {
    inmut name: String;

    construct(name: String) { this.name = name; }
}

@test
fn creates_user(): Void {
    mut user = User("Ada");
    assert.equal(user.name, "Ada");
}
```

Unit tests should isolate one contract, avoid uncontrolled I/O, and remain deterministic under parallel execution.

A test may return `Void` or `Result<Void,E>`. Concurrent work created by a
test belongs to its runner-owned scope and is joined or cancelled before the
case completes. Uncaught throwables fail the test with their structured trace.

Use fixtures for repeated setup and explicit test data for edge cases. A unit
test has the same visibility as another ordinary module: it cannot access
private declarations merely because it is a test. Put a test beside the public
contract or expose a narrow internal testing contract deliberately.

```bash
zirk test --file test/user.spec.zrk
```

Suites, hooks, fixtures, parameterized cases and snapshots are described in
[`std.testing`](../04-standard-library/15-std-testing.md).

---

**Previous:** [← Testing](README.md) · **Next:** [ End-to-End Tests](02-e2e-tests.md)
