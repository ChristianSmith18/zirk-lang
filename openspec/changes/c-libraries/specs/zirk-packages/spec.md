## ADDED Requirements

### Requirement: A project can have C libraries of its own
The `native` block of `.zkinit` SHALL name C libraries, each with the `.c` files of the project in `sources`. `zirk build` and `zirk run` SHALL compile them on macOS and Linux, and an `extern "C" fn` SHALL reach the function of the library of whoever declares it. `zirk check` MUST NOT compile C. A build for another system, a build on Windows, and a precompiled package with C libraries MUST be refused with the reason.

#### Scenario: A C function of the project
- **WHEN** `native { prices: { sources: ["native/prices.c"]; } }` defines `with_tax` and the program declares and calls it
- **THEN** the call runs the C function

#### Scenario: A function of the system with the same name
- **WHEN** a C library defines `malloc` or `write`
- **THEN** only the C of that library uses it, and the program and the system use theirs

#### Scenario: The library of another
- **WHEN** the application declares a function that only the C library of a package defines
- **THEN** the build fails and says who can declare it

### Requirement: The hash of a package covers its C
The hash of a package with C libraries SHALL cover each source and each header in the folders of its sources. The build MUST compile the bytes that have that hash. A package without C libraries SHALL keep the hash it had.

#### Scenario: A header changes
- **WHEN** a header of the C library of a locked package changes
- **THEN** the build fails until the package is installed again

### Requirement: C neither runs by itself nor reads other files
The build SHALL refuse C that runs before the program calls it, that tells the linker what to do, that has assembly, or that includes a file outside the folders of the library and of the system. It MUST NOT show the content of such a file.

#### Scenario: A constructor
- **WHEN** a C file has a function with `__attribute__((constructor))`
- **THEN** the build fails

#### Scenario: A file of elsewhere
- **WHEN** a C file includes the absolute path of a file of the person
- **THEN** the build fails without showing what the file says
