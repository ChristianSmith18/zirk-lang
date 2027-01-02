## Manifest

```text
native {
    prices: { sources: ["native/prices.c"]; }
}
```

`sources` is the only field. A path is relative, has no `..`, ends in `.c`, is a regular file, and no part of it is a symbolic link. Its real path is inside the project.

## What belongs to a library

Its sources and every `.h` in the folders of its sources, and below them. Symbolic links there are an error. One function returns that list, as names and bytes read once. The build, the hash of a package and the hash of an application all use it.

## Build

1. The bytes of that list are written to a new private folder with the same layout, and C is compiled there. What is compiled is then what was hashed, even if the project changes meanwhile.
2. The options are fixed: C17, `-O2`, no link-time optimization, no configuration files. `CPATH`, `C_INCLUDE_PATH`, `LIBRARY_PATH`, `CCC_OVERRIDE_OPTIONS` and similar variables are removed.
3. The compiler writes which files it read (`-MD`). Each must be in the private folder or in the folders of the system and of the compiler. This refuses `#include "/home/me/secret"`.
4. Assembly inside C is refused, because `.incbin` reads any file and is not in that list. Clang has `-fno-gnu-inline-asm`. GCC has nothing equal (open point 1).

## What an object may hold

The object is read before it is linked. The list says what is allowed, and the rest is refused:

- Sections of code, constants, data, zeroed data, thread data, unwinding and debug information. Initializers and finalizers are refused by name and by type, on the three systems (`.init_array`, `.preinit_array`, `.ctors`, `.init`, `.fini*`, `__mod_init_func`, `__init_offsets`, `.CRT$*`).
- No indirect functions (`STT_GNU_IFUNC`), whose resolver runs at load.
- No options for the linker (`.drectve` beyond the default libraries, `LC_LINKER_OPTION`).
- No global that the runtime defines or needs, such as `zirk_…`, `main`, `malloc` or `write`. The runtime would call the C one, before any question.
- No global that another library or a package also defines.

## Permission

- The resource is the name of the library. An approval is of one requester and one library.
- The application asks at the start for all its libraries, in the one question of the start. Each library is listed by itself even if `requires` has only `native.call`. The application does not have to write `native.call`; a package does, as today.
- Before a call, the runtime checks the library that defines that function. The build knows it from the objects. A function of no library keeps the resource `native functions`.
- A refusal throws `PermissionDeniedError`, which can be caught. Without a terminal the answer is no.
- `zirk run`: an edit of the project's own C asks nothing again, like an edit of its `.zrk`. A package whose C changes has another hash, and loses its approvals.
- A built program: the hash of each part covers its C. `zirk permissions approve` and `/etc/zirk/permissions` stop counting when it changes, and the changes name the library.
- A hash without `native` stays as it is, so that no existing `zirk.lock` changes.

## What this does not give

Once allowed, C can do all that the process can: read its memory, write the approvals of the person, open files, use the network. One approved library can also call another that was refused. The question and the handbook say so.

## Open points for review

1. GCC and `.incbin`: require Clang for C libraries, or compile to assembly and refuse its directives? The first is proposed.
2. A package is verified against `zirk.lock` before the build reads its files again. Should the build compare the bytes it compiles with the verified hash?
3. Refusing what the runtime needs depends on its list of symbols, which changes between systems. Is hiding every global of the library except those that `extern "C" fn` declares a better base?
4. Is a table of sections by system enough, or is there another way to run code at load?
