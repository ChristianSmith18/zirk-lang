# Writing Code For The Program

A target block sees one declaration. When several of them have to end up
together, such as the commands of a terminal program or the routes of a server,
a decorator does it in three steps:

1. Each use leaves a value on its target, with `target.attach(value)`.
2. A `program` block runs once, after every decorator, and reads those values.
3. It answers with code, written as `code { .. }`.

```zirk
import { stdout } from std.io;
import { Code } from std.decorators;

class Command {
    construct(inmut name: String) { }
}

fn dec command(name: String) {
    function(target) {
        match target.transform {
            Inspect(context) => { target.attach(Command(name)); }
            _ => { }
        }
    }

    program(program) {
        mut cases = List<Code>();
        for found in program.attached<Command>() {
            cases.add(code {
                if name == $(found.value.name) { $(found.target.reference)(); return true; }
            });
        }
        program.write_body("run", code { $(cases) return false; });
    }
}

// Its body is this one when the program has no commands.
fn run(name: String): Boolean { return false; }

@command("hello")
fn hello(): Void { stdout.println("Hello!"); }

fn main(): Void {
    if !run("hello") { stdout.println("unknown command"); }
}

main();
```

All of this happens while the program is compiled. What runs is the code that
was written, with nothing to look up.

## Values

`target.attach` takes an object of any class. Its fields can be texts, numbers,
`Boolean`, lists, enums and other objects. It is found again by its class, from
any decorator, so the decorators of a package can work together.

`program.attached<Command>()` gives a list in the order of the source. Each
element has:

| Field | Has |
|---|---|
| `value` | The object |
| `target` | What the decorator is on: its name, its class, its parameters and the types of them |
| `id` | The place of the decorator, for `program.error` |

`program.classes()` gives a `ClassInfo` for each class of the program and of its
packages, with its constructors, fields and methods, and `program.enums()` an
`EnumInfo` for each enum. These calls are written
in the `program` block itself: a function that needs what they give receives it
as a parameter.

Two things with the same `id` are the same declaration. That is how to find the
class of a parameter: its `type_id` is the `id` of a `ClassInfo`. A class that
was given to a decorator as `Class<T>` has that `id` too.

## Code

`code { .. }` is a value of the class `Code`. It can have an expression,
statements or declarations, and it can be kept in a list, returned from a
function and put in another `code`. `$(value)` puts a value in it:

| Value | What is written |
|---|---|
| `String`, `Int64`, `Boolean` | A literal. A text never becomes code |
| `Code` | The same code |
| `List<Code>` | Each one after the other |
| `Code.list(parts)` | The parts with commas between them |
| `Code.name(text)` | A name, such as the one of a method |

Each name means what it means in the file where the block is written. A package
can use its own classes in the code although the program does not import them.
Those are only names: what the code does is done by the package of the
decorator, with the permissions of that package. The exception is the
`default_value` of a parameter: who declares it makes the value, and the package
of the decorator answers for what it does with it.

For that reason every `code` block has to be of the package of the decorator. One
that a function of another package returns is an error, because it would act with
permissions that are not its own. Call a function of that package in your code.

## What the block can do

| Call | Does |
|---|---|
| `program.add(code)` | Adds functions, classes, enums or contracts |
| `program.write_body(name, code)` | Writes the body of a function of the same package. In a package, the function has to be `share`. It cannot have rules on its parameters or a decorator that runs around it |
| `program.new_name(text)` | Gives a name that nothing else has, to declare something |
| `program.error(id, message, cause, help)` | Reports an error at a decorator or a declaration |

The block runs if the decorator is used, or if something that it asks for was
attached. It is as limited as the rest of a decorator: it has no files, no
network, no clock and no other programs, and it stops if it does not end.

The code written is checked as any other. If it has an error, the message shows
the code and the block that wrote it. It cannot have decorators, because they
already ran, and one block does not see what another writes.

---

**Previous:** [← Security and Permissions](09-security-and-permissions.md) · **Next:** [Toolchain](../07-toolchain/README.md)
