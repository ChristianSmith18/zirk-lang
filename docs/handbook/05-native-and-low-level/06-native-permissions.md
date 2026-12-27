# Native Permissions

Native libraries can perform effects invisible to ordinary type analysis. Manifests therefore declare native artifacts, target restrictions, and required capabilities. `unsafe` never grants filesystem, network, process, or environment access.

A package that declares or calls an `extern "C"` function must require
`native.call`; otherwise compilation fails and names the package and the
function:

```text
requires {
    native.call;
}
```

The application does not need the declaration for its own native code.

Names that begin with `zirk_` belong to the runtime, and no `extern`
declaration may take one.

The declaration is not consent. Before a package's first native call, Zirk asks
the user to allow that package to call native code, and stores the answer for
that package alone. Without consent the call throws `PermissionDeniedError`
(code `E_PERMISSION_DENIED`) before control, or any argument evaluation,
reaches the native function:

```text
try {
    native_library_call();
} catch PermissionDeniedError(error) {
    stdout.println(error.code());
}
```

A function declared by a package needs that package's consent wherever it is
called from, including through closures and re-exports. A package calling a
function declared elsewhere needs its own. The application's own native
functions run without a prompt. Native code is not confined once allowed: it
can do anything the process can.

A package's raw memory operations need the same declaration and the same
consent: `Pointer.from`, `read`, `write`, `offset`, `offset_bytes`, a cast
between `Pointer<T>` types, `as_slice`, and `as_slice_mut`. This holds however
the code is reached, including generics, closures, decorators, and inherited
methods. `unsafe` marks the operation; it does not authorize it. Without consent
the operation throws `PermissionDeniedError` before it reads, writes, or forms a
pointer. Indexing a `NativeSlice<T>` that already exists is bounds-checked and
needs nothing more. The application's own memory operations run without a
prompt, and the standard library is part of the toolchain.

A precompiled package (`.zpkg`) runs as the package that shipped it, whatever
its compiled form says, and needs its own consent for every protected
operation. It cannot call native functions or use raw memory operations yet: the
build refuses it, with or without `native.call`. Depend on the package's sources
to use either.

`zirk prepare` audits the boundary; `zirk build` remains strict and noninteractive.

`commit` acknowledges irreversibility; it is not authorization. Filesystem,
network, process, shell, environment, secret, and native scopes are checked
before the effect even when the call occurs inside unsafe code.

---

**Previous:** [← Name Mangling](05-name-mangling.md) · **Next:** [ Intrinsics](07-intrinsics.md)
