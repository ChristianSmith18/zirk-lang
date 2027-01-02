## Manifest

```text
native {
    prices: { sources: ["native/prices.c"]; }
}
```

`sources` is the only field. A path is relative, has no `..`, ends in `.c`, is a regular file, and no part of it is a symbolic link. Its real path is inside the project.

## What belongs to a library

Its sources and every `.h` in the folders of its sources, and below them. A source must be in a folder, since the headers of the project root would be those of everything. Symbolic links there are an error, and so are names that are not ASCII or that differ only in capital letters. There is a limit of files and bytes. One function returns that list, read once. The build, the hash of a package and the hash of an application all use those bytes. `.zkinit` is in both hashes, so they also cover which file is in which library.

The build reads a package again after `zirk.lock` was verified, so it computes the hash again from the bytes that it compiles, and compares it.

## Build

1. The list is written to a new private folder with the same layout, and C is compiled there.
2. The environment starts empty. The options are fixed: C17, `-O2`, no link-time optimization, no configuration files, no tables to unwind, no assembly. Clang is found by an absolute path outside the project, and must refuse assembly in two small files before it is used. GCC cannot refuse it, so it is not accepted.
3. The compiler first tells which files it would read (`-M`), without text of them in its errors. Each must be in the private folder or in the folders of the system. `/usr/local` and what is installed by hand are not part of the system.
4. `zirk check` and the editor never compile C.

## What an object may hold

The object is read before it is linked. An exact list says which sections are allowed, by name, type and flags, and the rest is refused. That leaves out initializers and finalizers, tables to unwind, sections for the linker, memory that is both writable and code, and functions that the system chooses at load.

Everything that a library defines gets a name of its own, `zirkc$owner$library$name`, in the table of the object, and only the program sees it. The call from Zirk uses that name. So a `write` or a `getenv` written in C never takes the place of the one of the system, and two libraries can have the same helper.

## Permission

- The resource is `C library` and its name, and an approval is of one requester. A saved approval of `native functions` covers no library.
- The application asks at the start for all its libraries, in the one question of the start, without writing `native.call`. A package must write it, as today.
- Before a call, the runtime checks the library that defines that function. A function that only another part of the program defines is an error of the build.
- A refusal throws `PermissionDeniedError`, which can be caught. Without a terminal the answer is no.
- `zirk run`: an edit of the project's own C asks nothing again, like an edit of its `.zrk`. Christian chose that. A package whose C changes has another hash, and loses its approvals.
- A built program: the hash of each part covers its C.
- A hash without `native` stays as it is, so that no existing `zirk.lock` changes.

## What this does not give

Once allowed, C can do all that the process can: read its memory, write the approvals of the person, open files, use the network. One approved library can also do what a refused one would. The question and the handbook say so. The compiler and the headers of the system are not in the hash.

## Systems

macOS and Linux. The tests of whole programs pass on both, and one compares what starts by itself and what is loaded, with C and without it. On Windows Clang accepts `__asm { }` even with those options, and objects need tables to unwind, so C libraries are refused there until both are solved.
