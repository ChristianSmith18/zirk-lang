# `std.path`

`Path` is an immutable value for platform paths. The current package is
`std.path::path`.

```zirk
import { Path } from std.path::path;

inmut base = Path.of("project");
inmut source = base.join("src").join("main.zrk");
inmut parent = source.parent();
```

`Path` is not an open resource and does not prove that its target exists.
Construction with `Path.of` and `as_string` are value conversions. The API
deliberately keeps lexical operations separate from host queries that need
filesystem authority.

## Lexical operations

`join`, `components`, `parent`, `name`, `stem`, `extension`, `with_name`,
`with_stem`, `with_extension`, `normalize`, and `equals` operate on path
spelling only. They do not inspect files, resolve links, or request permission.
`normalize` removes redundant `.` segments and resolves `..` lexically where
possible. `equals` compares normalized lexical paths, case-sensitively; it does
not establish that two values identify the same file.

Only the final extension counts, and a leading dot does not start one. A path
that ends in a root or in `..` has no name, so it has neither stem nor
extension. Trailing separators are ignored.

| Path | `name` | `stem` | `extension` |
| --- | --- | --- | --- |
| `a/archive.tar.gz` | `archive.tar.gz` | `archive.tar` | `gz` |
| `.gitignore` | `.gitignore` | `.gitignore` | `null` |
| `dir/name/` | `name` | `name` | `null` |
| `foo.` | `foo.` | `foo` | empty text |
| `/` | `null` | `null` | `null` |

The `with_` operations return `Result<Path, PathError>`. They fail with
`PathError.InvalidPath` when the path has no name, or when the new name is
empty, `.`, `..`, contains a separator or NUL, or, under the Windows style,
contains `:`. A replacement can therefore never move the result to another
directory. An empty extension removes the current one.

Every lexical operation accepts an optional `style: PathStyle`, either
`PathStyle.Posix` or `PathStyle.Windows`, and follows the target's rules when
it is omitted. The Windows style treats `\` and `/` as separators and knows
drive and UNC prefixes, on any host.

```zirk
import { Path, PathStyle } from std.path::path;

inmut report = Path.of("C:\\data\\x.txt");
inmut stem = report.stem(PathStyle.Windows);
inmut renamed = report.with_extension("md", PathStyle.Windows);
```

Joining an absolute segment replaces the base. When user input must stay under
a trusted directory, validate the resolved path at the privileged filesystem
operation; string checks and lexical normalization alone are not a security
boundary.

## Filesystem-aware queries

`absolute()` resolves a relative path against the process working directory
and returns an absolute normalized spelling. `canonicalize()` consults the
filesystem, resolves existing links, and returns the canonical location. Both
return `Result<Path, PathError>`. `absolute()` requests exact `filesystem.read`
authorization for the resulting path; `canonicalize()` uses
`filesystem.metadata`, which can resolve the physical path without authorizing
content reads. A full read grant also satisfies metadata inspection. Empty,
NUL-containing, missing, denied, unsupported, and other host failures are
represented by `PathError`.

`same_file(other)` returns `Result<Boolean, PathError>` and compares the
identity of the two objects, following links, so two hard links or a link and
its target are the same file while two files with equal content are not. It
requires `filesystem.metadata` for both paths; if either is denied, the result
is `PathError.PermissionDenied` and nothing is learned about the other. On
Windows it compares the volume and file index of the open objects; this is
type-checked but has not been run yet.

`absolute_async`, `canonicalize_async`, and `same_file_async` suspend the
current task and otherwise behave like their blocking forms.

```zirk
match source.canonicalize() {
    Ok(real_path) => open(real_path);
    Error(error) => report(error);
}
```

## Names that are not Unicode

A file name on Unix is a sequence of bytes and need not be valid text.
Directory iteration, walking, watching, and link targets keep those bytes.

- `as_string()` returns readable text with U+FFFD in place of invalid bytes.
  That text does not name the same file.
- `to_text()` returns `null` when the path is not valid text.
- `native_bytes()` returns the exact bytes, and `Path.from_native_bytes` builds
  the same path again. NUL and, on Windows, invalid UTF-8 are rejected.
- `native_spelling()` returns the stored spelling, which `Path.of` accepts
  back. For valid text it is the text itself. Otherwise it starts with a NUL
  character and is only meaningful to `Path`.

A program-made string that starts with NUL and is not a spelling the runtime
could have produced is rejected with an invalid-path error before any
authorization or host access.

Permission grants cannot name these paths yet. An operation that needs
authorization for one of them is denied, even when its directory can be listed
and walked. macOS file systems do not accept such names.

---

**Previous:** [← std.fs](03-std-fs.md) · **Next:** [std.process →](05-std-process.md)
