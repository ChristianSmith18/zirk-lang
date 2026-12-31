# `std.environment`

`std.environment` provides permission-checked, read-only access to the current
process environment. `Environment` is the full contract name and `Env` is its
exact preferred alias. They expose the same static operations.

Applications and packages declare capability kinds in `requires`; those declarations do not grant access. `Env.get` and secret operations request the concrete environment name when reached. Interactive consent is operation-local and is bound to the locked requester graph; non-interactive runs fail closed.

Name matching follows the host platform: exact and case-sensitive on Unix,
ordinal and case-insensitive on Windows. Permission checks use the same rule as
host lookups, including for `contains` and `list_names`.

Environment variables are external mutable state, not ordinary globals. Every
read can fail, each name is checked against the effective project grant, and
secret values remain redacted.

> **Implementation status:** this chapter defines the target Zirk 1.x contract.
> Initial Zirk intentionally has no API for mutating the current process
> environment.
>
> The native preview provides generic `Env.get<T>` through the static
> `EnvironmentParsable<T>` contract. `Env.get_int32` and `Env.get_float64`
> remain available as explicit convenience methods. The implemented
> environment subset passes full-workspace native CI on macOS ARM64, Linux
> x86_64, Linux ARM64, and Windows x86_64 (run 39359107965, compiler revision
> b28daa7).

## Import and basic access

```zirk
import { Env } from std.environment;
import { println } from std.io::stdout;

inmut mode = Env.get("APP_MODE"); // String?; Error becomes null
println(mode ?? "development");
```

The retrieval method always returns a typed Result. Direct matching preserves
the error; ordinary value use projects it to a nullable value:

```zirk
inmut result: Result<String, EnvironmentError> = Env.get("APP_MODE");
match result {
    Ok(mode) => println(mode);
    Error(error) => stderr.println(error);
}
```

| API | Type |
| --- | --- |
| `Env.get(name)` | `Result<String, EnvironmentError>` |
| `Env.get<T>(name)` | `Result<T, EnvironmentError>`; `T` defaults to `String` |
| `Env.require(name)` | `Result<String, EnvironmentError>` |
| `Env.contains(name)` | `Result<Boolean, EnvironmentError>` |
| `Env.list_names()` | `Result<List<String>, EnvironmentError>` |
| `Env.get_secret(name)` | `Result<SecretString, SecretError>` |

`get` and `require` both demand a present value and currently return the same
`EnvironmentError` outcomes; `require` is an explicit spelling for mandatory
application settings. `Env.get_or_null` and `Env.get_or` were removed because
ordinary projection and `??` express those value-use policies. Remember that
`??` uses the fallback for every `Error`, not only authorized absence.

```zirk
match Env.get("LOG_LEVEL") {
    Ok(level) => configure_logging(level);
    Error(error) => report_configuration_error(error);
}

match Env.get<Int32>("WORKER_COUNT") {
    Ok(count) => configure_workers(count);
    Error(error) => report_configuration_error(error);
}

inmut worker_count = Env.get<Int32>("WORKER_COUNT") ?? 4;
println(worker_count);
```

## Typed values

Generic reads use the ordinary parsing contract of the requested type:

```zirk
inmut port = Env.get<Int32>("PORT");
inmut timeout = Env.get<Float64>("TIMEOUT_SECONDS");
inmut label = Env.get("APP_LABEL"); // T defaults to String
inmut workers: Int32? = Env.get<Int32>("WORKERS");
inmut workers_with_default = Env.get<Int32>("WORKERS") ?? 4;
```

The target result distinguishes:

- `EnvironmentError.Missing` when a required name is authorized but absent;
- `EnvironmentError.Parse` when a present value is not valid for `T`;
- `EnvironmentError.PermissionDenied` when the project lacks authority;
- a platform/encoding error when the host value cannot be represented safely.

Supported `T` satisfies `EnvironmentParsable<T>`, whose static
`parse(String)` returns `Result<T, String>`. This is compile-time constrained;
`Env.get<T>` does not use runtime reflection or guess constructors. User types
can implement the contract with explicit parsing:

```zirk
import { EnvironmentParsable, Env } from std.environment;

class Port implements EnvironmentParsable<Port> {
    value: String;
    construct(value: String) { this.value = value; }
    static parse(text: String): Result<Port, String> {
        if (text == "") { return Error("port is empty"); }
        return Ok(Port(text));
    }
}

inmut port = Env.get<Port>("PORT");
```

A parser failure maps to `EnvironmentError.Parse`. Direct matching retains
`Parse`, permission denial, decoding, and platform errors. Projection maps any
of these errors to `null`; a following `??` therefore defaults on all errors.
Built-in string, numeric, decimal, and temporal parsers use compiler-owned
intrinsics and satisfy the same constraint. The named `get_int32` and
`get_float64` methods remain explicit convenience wrappers.

Named shorthand follows the language-wide rule:

```zirk
inmut name = "PORT";
inmut port = Env.get<Int32>(name:);
```

`name:` means `name: name`; it does not perform positional name matching.

## Environment files

`EnvFile` reads variables from a file, for the machine of a developer or for a
setting that changes with each environment:

```zirk
import { EnvFile } from std.environment::file;

match EnvFile.load() {
    Ok(settings) => {
        inmut port = settings.get<Int32>("PORT") ?? 3000;
        inmut database = settings.get("DATABASE_URL");
    }
    Error(error) => report_file_error(error);
}
```

| API | Type |
| --- | --- |
| `EnvFile.load()` | `Result<EnvFile, EnvFileError>`; reads `.env` in the working directory |
| `EnvFile.load(path)` | the same, from another file, such as `"production.env"` |
| `settings.get<T>(name)` | `Result<T, EnvironmentError>`; `T` defaults to `String` |
| `settings.contains(name)` | `Result<Boolean, EnvironmentError>` |
| `settings.get_secret(name)` | `Result<SecretString, SecretError>` |

- The system wins: the file is used only for a variable the system does not
  have. When the program may not read that name, the answer is
  `PermissionDenied`, even if the file has it.
- `.env` may be absent, and then only the system answers. A file given by name
  must exist: otherwise the result is `EnvFileError.NotFound`.
- Loading a file does not load another one, and does not change the environment
  of the process or of its children.
- Reading the file needs `filesystem.read` for its path, and each variable
  needs its usual permission.

Each line is `NAME=value`. Blank lines, lines that start with `#`, and the word
`export` before the name are ignored, and so is a ` #` comment after the value.
Text in single quotes is taken as written; text in double quotes accepts `\n`,
`\r`, `\t`, `\"`, and `\\`. A value takes one line, the last of two equal names
is used, and `$NAME` is not replaced. A line that cannot be read gives
`EnvFileError.Syntax(line)`, with its number and never its text.

Keep files with secrets out of version control.

## Permissions and non-disclosure

The manifest declares `environment.read`, `environment.list_names`, or
`secrets.read`; it does not contain environment names or a user grant. At first
use, the runtime identifies the exact name and requester and asks `[y/N]` when
a terminal is available. Approval saves that name in the user-owned consent
store. A no-TTY operation is denied without hanging. The `permissions inspect`,
`diff`, `history`, and `revoke` commands show or remove the saved consent; the
former blanket `permissions approve` command does not create a grant.

An unauthorized read returns `EnvironmentError.PermissionDenied` without
revealing whether the requested variable exists. `contains` follows the same
rule, so it cannot be used as an existence side channel.

`list_names()` returns only names visible under the effective grant, in
lexicographic order for stable results across platforms. Discovering all
environment names requires the separate `environment.list_names` capability and explicit
consent for that operation. Without that consent, the call lists the names
approved for reading, or returns `PermissionDenied` when there is none. It never
returns values; temporary process-local copies used by `contains()` and `list_names()` are zeroized after inspection.
This does not erase the operating system's environment storage.

Permission approvals remain bound to the project location, requester versions,
dependency paths, and exact scope as described in the permissions model. A
repository edit alone cannot authorize a new environment name.

## Secrets

`Env.get_secret` requires secret-specific authority and returns `SecretString`:

```zirk
import { Env, SecretString } from std.environment;

match Env.get_secret("DATABASE_PASSWORD") {
    Ok(password) => connect_database(password:);
    Error(error) => report_secret_error(error);
}
```

`SecretString` exposes no raw-value accessor. Direct formatting,
`to_string()`, interpolation, collection rendering (including lists and map values), and `Throwable.message()` redact it. Two explicit reveal sinks accept it directly:
`HTTP.request_with_secret_header(method, url, body, headers, name, secret)`.
It accepts the secret directly, requires an HTTPS URL, rejects a duplicate
header name, and sends only after the HTTP runtime validates the exact network
origin grant. It does not follow redirects. The secret is never returned to
Zirk as an ordinary `String`.

For proxy authentication, pass the value to
`HTTPProxy.create_authenticated(proxy_url, credentials)` and configure that
proxy on an `HTTPClient`. The value must contain `username:password`; the
runtime rejects an empty username, username colons, and control bytes before
networking. Credentials can be sent to loopback HTTP proxies or HTTPS proxies;
remote cleartext HTTP proxies fail closed. For HTTPS proxies, Zirk validates
the proxy TLS identity before sending credentials, and never forwards proxy
authorization through the destination tunnel. The client separately checks
the proxy and destination grants. Formatting the proxy redacts its credentials.

Every place that renders a runtime value redacts a secret, including one held
in a class, tuple, enum, or collection, derived with `with_prefix`, captured by
a closure, or carried by a thrown value:

- formatting, `to_string()`, interpolation, and error messages show
  `<redacted>`;
- `JSON.stringify` and the other JSON writers, streaming included, write the
  string `"<redacted>"` where the secret is;
- reading the payload through an `Object` view or a JSON pointer finds no
  property;
- the debugger and the interpreter's execution trace show `<redacted>`;
- a generated JSON codec cannot be declared for a `SecretString` field.

The [rendering inventory](../../development/SECRET_REDACTION_CHECKLIST.md) lists
each place with its code location and test, and is a review gate for any new
one. The toolchain has no heap snapshot, test runner, or logging library yet.

`SecretString` prevents accidental disclosure through ordinary language sinks; it is not a locked or zeroizing heap allocation. The runtime zeroizes the temporary native copy after transferring the value into the managed heap, but the managed value follows ordinary garbage-collector lifetime and is not promised to be erased when collected.

The wrapper defines no public equality or hashing API and carries no
per-instance permission metadata. Secret-name permission is checked when
`get_secret` reads the value; later reveal remains limited to explicit sink
APIs. Wrapping or copying a value does not grant access to another environment
name or bypass the sink's own permission checks.

## No global mutation

Zirk 1.x does not provide `Env.set`, `Env.remove`, or a mutable environment map.
Process-wide environment mutation is unsafe in concurrent programs, leaks
state between libraries and tests, and can race native code.

Configure a child without changing the parent:

```zirk
inmut operation = Process.command("worker")
.env("APP_MODE", "production")
.run();
```

Child environment inheritance and secret transfer remain governed by
`std.process` permissions. Tests that need alternative variables use an isolated
runner-provided environment rather than mutating the real process environment.

## Errors and portability

Environment names and values follow the host platform's constraints but enter
Zirk only through validated strings. Invalid names, embedded NUL, unavailable
encoding, and platform lookup failures are typed errors. Case sensitivity is
platform-defined and exposed consistently by the operation; portable programs
must not declare two required names that differ only by case.

Environment reads are synchronous process-environment lookups; they do not
perform asynchronous I/O or suspend a cooperative branch. This contract does
not imply that arbitrary filesystem, process, or network operations are
non-blocking. Reads allocate the returned safe value. Implementations may cache
immutable decoded metadata, but must not cache a permission decision beyond its
effective signed policy or silently return a stale secret after authority
changes.

---

**Previous:** [← `std.system`](17-std-system.md) · **Next:** [Standard Library Indexes →](19-standard-library-indexes.md)
