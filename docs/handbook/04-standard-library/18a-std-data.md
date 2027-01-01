# `std.data`

`std.data` checks that objects follow the rules of their class and says
everything that is wrong at once. It works in any program.

It has two modules:

- `validate` checks that an object follows its rules.
- `transform` converts between JSON and objects, and decides what is read and
  what is written.

```zirk
import { stdout } from std.io;
import { transform } from std.data;
import { Email, Length, ValidationError } from std.data::validate;
import { InputOnly, OutputOnly, Trim } from std.data::transform;

class User {
    @OutputOnly
    id: Int64 = 0;

    @Trim
    @Length(2, 40)
    name: String;

    @Email(message: "write a valid email")
    email: String;

    @InputOnly
    @Length(12)
    password: String;
}

fn main(): Void {
    try {
        inmut user = transform.from_json<User>("\{\"name\":\" Ana \",\"email\":\"ana@example.com\",\"password\":\"a long password\"\}");
        stdout.println(transform.to_json(user));
    }
    catch ValidationError(error) {
        for issue in error.issues() { stdout.println(issue.path + ": " + issue.message); }
    }
}

main();
```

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

`validate.check(object)` returns the failures that an object has now, also in
the objects that it holds. Creating it and assigning its fields check the rules
already, so it is for changes that do neither, such as adding to a list. It
accepts objects whose class has rules, or holds one that does.

## Rules

| Rule | For |
|---|---|
| `@Length(2, 40)`, `@Length(12)` | Text, lists, sets and maps. With one number, it is the minimum |
| `@NotEmpty` | Text, lists, sets and maps |
| `@Min(1)`, `@Max(9)` | Numbers |
| `@Positive`, `@Negative` | Numbers |
| `@MultipleOf(5)` | Integers and `Decimal` |
| `@Past`, `@Future` | `Date`, `DateTime` and `Instant` |
| `@OneOf("a", "b")`, `@NoneOf("a", "b")` | Text and numbers |
| `@Contains("a")`, `@NotContains("a")` | Text and lists |
| `@Unique` | Lists |
| `@Matches("[a-z]+")` | Text. The whole text has to match |
| `@Alpha`, `@Alphanumeric`, `@Ascii` | Text. The first two accept letters of any language |
| `@Email`, `@Url`, `@Uuid`, `@Ip`, `@Domain` | Text |
| `@Base64`, `@Hex`, `@SemVer` | Text |
| `@Validate(ValidSku)` | A field of any type, or the whole class |

Every rule accepts `message: "..."`, which replaces its message, and
`each: true`, which applies it to each element of a list. Then the path has the
position, such as `tags[2]`. A null value follows every rule. Using a rule on a
type that it does not accept is a compile error.

On a parameter of a function, a rule throws a `ParameterError`, which is a
`ValidationError` with every rule that the parameter does not follow. When the function is the handler of a route declared with
decorators, the request is rejected with status 400 and never runs the handler.

A decorator of your own can have a rule too, with `builder.require_that` or
`builder.validate_with`. Its file has to import `ValidationError` from
`std.data::validate`.

### Your own rules

A rule is a class that implements `Validator`. `check` returns what is wrong,
or `null`. On a class, it can compare its fields, and it runs when each field
follows its own rules:

```zirk
import { stdout } from std.io;
import { Length, Validate, ValidationError, Validator } from std.data::validate;

class SamePassword implements Validator<NewAccount> {
    construct() { }

    check(value: NewAccount): String? {
        return value.password == value.repeated ? null : "the passwords are different";
    }
}

@Validate(SamePassword)
class NewAccount {
    @Length(3)
    password: String;
    repeated: String;
}

fn main(): Void {
    try { _ = NewAccount(password: "secret", repeated: "other"); }
    catch ValidationError(error) { stdout.println(error.message()); }
}

main();
```

Assigning one field does not run the rules of the class, because the others may
change next. `validate.check` runs them.

## Transform

| Function | Does |
|---|---|
| `transform.from_json<User>(text)` | Reads, transforms and validates |
| `transform.list_from_json<User>(text)` | The same with a list |
| `transform.to_json(user)` | Writes the JSON |
| `transform.from_object<User>(data)` | Reads from an object that is already in memory |
| `transform.to_object(user)` | Turns it into an ordinary object |

They work with any class of public fields that are themselves values of JSON.
Every problem is a `ValidationError`, also a document that is not valid JSON or
does not have the fields of the class. That failure has the rule `Json`.

| Decorator | Does |
|---|---|
| `@Name("user_id")` | The field has another name in the JSON, also in the path of a failure |
| `@InputOnly` | It is read and never written: a password |
| `@OutputOnly` | It is written and never read. On a method, its result is written |
| `@Ignore` | It is not read and not written |
| `@Strict` | On the class: a field that it does not define is a failure |
| `@Trim`, `@Lowercase`, `@Uppercase` | Change the text that is read |
| `@Transform(Slug)` | Uses a class that implements `Transformer<T>` |

A field that is not read needs a default value. Values are changed first and
validated after, so `" Ana "` with `@Trim` and `@Length(3, 40)` is accepted as
`"Ana"`. Creating an object in the program does not change its values. A text
does not become a number by itself: `"5"` for an `Int32` is an error.

An `@InputOnly` field is also left out when the object is shown as text, so
printing a user does not print the password. `to_string` of your own is used as
you wrote it.

The decorators apply to `decode_json`, `encode_json` and `JSONCodec` too.
They also apply to the body that a route declared with decorators reads, and to
the class that it returns. `JSON.stringify`, and so `HTTPResponse.from_json`,
follow `@Name`, `@InputOnly` and `@Ignore`, but do not write the result of a
method: use `transform.to_json` for that.

---

**Previous:** [← `std.environment`](18-std-environment.md) · **Next:** [Standard Library Indexes →](19-standard-library-indexes.md)
