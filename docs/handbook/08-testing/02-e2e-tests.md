# End-to-End Tests

E2E tests live in `test/*.e2e.zrk` and use `@e2e`. They exercise project boundaries, processes, files, networking, or complete workflows with explicitly declared permissions.

Isolate temporary state and report reproducible setup, command, output, and teardown failures.

```zirk
import { assert } from std.testing;
import { Environment } from std.environment;

@e2e(name: "starts without an undeclared variable")
fn starts_without_configuration(): Void {
    assert.is_error(Environment.get_int32("APP_PORT"));
}
```

A failed setup prevents the body from running. Cleanup still runs after a
failure, and a cleanup failure is added to the body's rather than replacing it.
Runner-allocated temporary directories and ports are planned: until then a test
creates its own and must not guess fixed global paths or ports.

E2E permissions are a reviewed test profile, not ambient developer authority.
They remain bounded to temporary paths, loopback endpoints, approved child
executables, and named environment inputs whenever possible.

---

**Previous:** [← Unit Tests](01-unit-tests.md) · **Next:** [ assert and expect](03-assert-and-expect.md)
