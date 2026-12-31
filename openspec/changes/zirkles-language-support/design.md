## Decisions

### Parameters are read on demand
Decorator arguments are evaluated only for a block that mentions both `parameters` and `decorators`. Evaluating them always would reject programs over values nobody reads.

### Families are marker contracts
A decorator is a function, so it cannot extend a class. A family is a contract without methods, properties, or type parameters: a decorator has nowhere to implement them. A contract that extends another brings it along, so `RouteDecorator implements ZirklesDecorator` puts a decorator in both.

A family is reported as `name` and `package_name`, like a decorator, because another package may declare a contract with the same name.

The compiler only checks and reports families. What to do with a foreign or misplaced decorator is the framework's rule, written in its own decorators with `target.error` and warnings.

### `Class<T>`
The name of a class is accepted where `Class<T>` is expected, when the class is `T` or satisfies it. The expected type is what makes the name a value, so existing programs keep their meaning, and a variable with that name still wins.

At run time the value is only the identity of the class: it can be stored, passed, and compared. There is no lookup by text, no list of classes, and no way to create an object from it; generated code writes the constructor call. This keeps startup free of searches.

Classes with type parameters are left out: `Class<Box<Int32>>` would need an identity for each instantiation, and no part of the framework asks for it.

It goes last because it crosses every stage of the compiler.

The identity is the package and declared name of the class, lowered as constant text and compared by content. The numeric index of a class changes between separately compiled packages, so it cannot be the identity. The text itself is not reachable from the program.

### Environment files
`EnvFile.load()` reads `.env`, and `EnvFile.load("production.env")` reads that file and no other. The result is a value the program keeps: the environment of the process stays immutable, so two parts of a program cannot surprise each other.

**The system wins.** Whoever deploys can change a setting without editing a file, and a forgotten `.env` cannot replace the settings of a server. The file is used only when the system says the variable is missing. If the permission is denied, the answer is the denial: falling back to the file would hide that the system may have another value.

**A missing `.env` is not an error**, because servers normally have none. A file requested by name must exist. A file that exists but cannot be read, or is malformed, is always an error.

**Format**: `NAME=value` per line, an optional `export`, blank lines, and `#` comments. Single quotes keep the text as it is; double quotes accept `\n`, `\r`, `\t`, `\"`, and `\\`. The last of two equal names wins. There is no expansion of `$NAME`: the text stays as written. A malformed line is reported by its number, never with its text.

It lives in `std.environment::file`, not in `std.environment`, for the reason `std.json::stream` is apart: it is built on `std.fs`, and a program that only reads variables should not compile the file system library. `std.http` imports `std.environment`, so every web program would pay for it.
