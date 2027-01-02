# `std.decorators`

`std.decorators` has what a decorator needs to write code: the code itself and a
description of what the program declares. All of it is used while the program is
compiled, and none of it ends up in the program.

[Writing Code For The Program](../06-metaprogramming/10-writing-code.md) explains
how to use it, with an example.

```zirk
import { Code, Program } from std.decorators;
```

## `Code`

`code { .. }` gives a `Code`. These make one in other ways:

| Member | Gives |
|---|---|
| `Code.of(value)` | The `Code` of a text, a number, a `Boolean` or a `List<Code>`, as `$(value)` writes it |
| `Code.list(parts)` | The parts with commas between them |
| `Code.name(text)` | A name |
| `Code.empty()` | Nothing |

## `Program`

What a `program` block receives.

| Member | Does |
|---|---|
| `attached<T>(): List<Attached<T>>` | Gives the values of the class `T` that any decorator attached. Only in the block itself |
| `classes(): List<ClassInfo>` | Gives the classes of the program and of its packages. Only in the block itself |
| `enums(): List<EnumInfo>` | Gives their enums. Only in the block itself |
| `project_name`, `project_version` | What the manifest of the project says |
| `add(declarations: Code): Void` | Adds functions, classes, enums or contracts |
| `write_body(function: String, body: Code): Void` | Writes the body of a function of the package of the decorator |
| `new_name(text: String): Code` | Gives a name that nothing else has |
| `error(at: String, message: String, cause: String = "", help: String = ""): Void` | Reports an error at the thing whose `id` is `at` |

## What describes the program

Two things with the same `id` are the same declaration. An `id`, or a `Code` with
a name, is empty when there is nothing to name.

`Attached<T>` has `id`, `value: T` and `target: Target`.

### `Target`

| Field | Has |
|---|---|
| `id`, `name`, `package_name` | Which declaration it is |
| `kind` | `class`, `attribute`, `function`, `method` or `parameter` |
| `reference` | The code that names it |
| `class_id`, `class_reference` | The class that it is, or the one that has it |
| `callable_id`, `callable: CallableInfo?` | The function or method that it is, or the one that has it |
| `field: FieldInfo?` | The field, if it is one |
| `parameter: ParameterInfo?` | The parameter, if it is one |

### `ClassInfo`

| Field | Has |
|---|---|
| `id`, `name`, `package_name`, `reference` | Which class it is, and the code that names it |
| `parent_id` | The class that it extends |
| `contracts: List<ContractInfo>` | Every contract that it implements, also through another one. Each has `id`, `name`, `package_name`, `arguments`, the types between `<` and `>`, and `methods`, whose ones with a body are given to the class |
| `constructors`, `methods: List<CallableInfo>` | What can be called |
| `fields: List<FieldInfo>` | What it holds |
| `is_abstract`, `is_generic` | How it is declared |
| `is_data` | It is only public fields, so the language can read and write it in a document |
| `is_strict`, `document_methods` | What `std.data::transform` says of its documents: whether another field is refused, and the methods whose result is written |

### `CallableInfo`

| Field | Has |
|---|---|
| `id`, `name` | Which one it is. The name of a constructor is `construct` |
| `reference` | The code that names it: a function, a method after an object and a dot, or the class of a constructor |
| `parameters: List<ParameterInfo>` | What it receives |
| `return_code`, `return_name`, `return_id` | The type that it returns: its code, its text and the `id` of its class |
| `return_arguments: List<TypeInfo>` | The types between `<` and `>` of the type that it returns |
| `errors: List<TypeInfo>` | The errors that it declares. Each has the `id` of its class, `name` and `reference` |
| `is_static`, `is_private`, `is_abstract`, `is_generic` | How it is declared |
| `rules: Code?` | What names, in the same way as `reference`, a function that receives the same and only checks the rules of its parameters, such as `@Min(1)`. It throws the `ParameterError` that the call would throw. `null` when no parameter has rules |

### `ParameterInfo` and `FieldInfo`

| Field | Has |
|---|---|
| `id`, `name` | Which one it is |
| `type_code`, `type_name`, `type_id` | Its type: the code, the text and the `id` of its class |
| `type_arguments: List<TypeInfo>` | The types between `<` and `>`, such as the one of the items of a list |
| `is_nullable` | If it can have `null` |
| `position`, `is_optional`, `is_variadic` | In a parameter |
| `default_value: Code?` | In a parameter, the value that it declares |
| `is_static`, `is_private`, `can_change`, `has_default` | In a field |
| `document: DocumentField` | In a field: its `name` in a document, and whether it `is_read` and `is_written` |

---

**Previous:** [← `std.data`](18a-std-data.md) · **Next:** [Standard Library Indexes →](19-standard-library-indexes.md)
