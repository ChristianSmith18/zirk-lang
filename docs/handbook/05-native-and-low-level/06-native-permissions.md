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

`zirk prepare` audits the boundary; `zirk build` remains strict and noninteractive.

`commit` acknowledges irreversibility; it is not authorization. Filesystem,
network, process, shell, environment, secret, and native scopes are checked
before the effect even when the call occurs inside unsafe code.

---

**Previous:** [← Name Mangling](05-name-mangling.md) · **Next:** [ Intrinsics](07-intrinsics.md)
