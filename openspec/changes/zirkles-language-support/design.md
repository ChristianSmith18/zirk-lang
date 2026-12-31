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
