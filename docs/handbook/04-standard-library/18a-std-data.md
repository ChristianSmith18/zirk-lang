# `std.data`

`std.data` checks that objects follow the rules of their class and says
everything that is wrong at once. It works in any program.

> **Implementation status:** the errors and the reading of JSON described here
> are available. The rules of the library and the `transform` module are not
> ready yet, so a program writes its own rules with decorators.

## Classes that are only data

A class with public fields needs no constructor and no `JSONCodec` to be read
from JSON:

```zirk
import { JSON, JsonConversionError } from std.json;
import { stdout } from std.io;

class Address {
    city: String;
}

class User {
    name: String;
    address: Address;
    level: Int32 = 1;
    note: String?;
}

fn main(): Void {
    try {
        inmut user = User.decode_json(JSON.parse("\{\"name\":\"Ana\",\"address\":\{\"city\":\"Lota\"\}\}"));
        stdout.println(user.name + " " + user.address.city);
    }
    catch JsonConversionError(error) { stdout.println(error.message()); }
}

main();
```

A field without a default that cannot be `null` is required: without it, reading
throws `JsonConversionError`. Fields that the class does not define are ignored.

## Every failure in one error

When the program imports `std.data`, an object that does not follow its rules
throws one `ValidationError` with all its failures. `issues()` returns them in
the order of the fields. Each `ValidationIssue` has:

| Field | Meaning |
|---|---|
| `path` | Where the value is, such as `address.city` or `cities[1].name` |
| `rule` | The decorator that asks for it |
| `message` | What the value has to be |

An issue never has the value, which may be a password. In a map, the path has
the position of the entry and not its key.

Rules are checked:

- when the object is created, all of them;
- when a field is assigned, before saving; if one fails, the field keeps its
  value;
- when the object is read from JSON, for the whole document. The error is then
  `JsonValidationError`, which has the same `issues()` and is also a
  `JsonConversionError`.

`ValidationError` is also an `InvalidArgumentError`, so a `catch` that was
written for the earlier error still receives it. A program that does not import
`std.data` keeps the earlier error, with the first failure only.

If a constructor does more than declare its fields, its object cannot exist
without following the rules. Reading a document stops there, and the error has
what was found up to that object.

---

**Previous:** [← `std.environment`](18-std-environment.md) · **Next:** [Standard Library Indexes →](19-standard-library-indexes.md)
