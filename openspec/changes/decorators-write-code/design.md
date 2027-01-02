## Context

A `target` block sees one declaration and can only wrap or add to it. What needs several of them, such as the table of routes of a server, is written by the compiler, which has to know each framework.

## Decisions

**Three parts, each with one job.** A `target` block says what it found, with `target.attach(value)`. The `program` block reads all of it and decides. `code` is how it writes the answer. None of them knows what a route is.

**Values, not text.** What is attached is an object of a class that the author declares. It is found again by that class, in any decorator, so two decorators of a framework can work together. A value can have texts, numbers, lists, enums and other objects.

**`target.note` was taken.** It is a diagnostic, so the operation is called `attach`.

**The `program` block is ordinary Zirk.** It is checked as a function and runs in the interpreter that decorators already use, with its own limits: 20,000,000 instructions and 64 MB. It has no files, network, clock or processes. `program.attached<T>()`, `program.classes()` and `program.enums()` are the only calls that the compiler answers itself, and only in the block, because their answer depends on `T` and on the program.

**Code keeps the names of its file.** Each part of the code remembers the file where it was written, and its names mean what they mean there. So a framework can name its own types without the program importing them, and a handler can be called even if it is not exported. A text or a number put in the code is always a literal: what a program writes in a decorator cannot become code.

**The body of a function of the package.** `program.write_body("name", code)` is how code reaches the program without the person calling something generated. The function exists, has a type, and has a body for when nothing writes it. Only the package of the decorator can do it, and only once for each function.

**Errors in the place of the cause.** `program.error(id, message, cause, help)` points to a decorator or a declaration. An error in the code itself points to the `program` block that wrote it.

**Facts, not meanings.** The base says what the program declares, and nothing of a framework. What a document has of a field is there because `std.data` decides it, and who describes an API has to follow it.

**Order.** The blocks run after the last round of decorators, one time for each decorator declaration, in the order of their files. They do not see what another block writes, so the order cannot change the result. Code that they write cannot have decorators.

## Security

The code of a package already runs in the program. What is new is that it can write code with the names of other files. Four rules keep that from giving it anything else:

- **Names are not authority.** Each part of the code has the names of its file, but what it does is done by the package of the decorator that wrote it. Its permissions are the ones that are asked, and they are the ones of that package.
- **Nobody writes in the name of another.** A `code` block of another package is refused, since the package of the decorator would answer for what it does. The references that the compiler gives are only names, and keep working.
- **A body keeps its rules.** `write_body` refuses a function whose body has rules of its parameters or a wrapper, which a new body would leave out without a word.
- **A default value is made by who declares it.** The code calls a function that has the value and belongs to its file. A name of the code cannot replace one of the value, and the authority of that file ends where the value does.
- **The origin cannot be forged.** Only a `code` block says which file its names come from, and the compiler fills it in. The names that it uses inside are reserved: writing one is an error.
- **The standard library is closed.** Code with the names of a file of the standard library cannot be written from outside of it, because the library can call the host.
- **Copies are bounded.** Values that share an object are small in memory and huge once copied, so what a block gives and what a decorator attaches are copied with a limit.

The checker reads the code written as any other code.
