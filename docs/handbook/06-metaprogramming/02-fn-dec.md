# `fn dec`

A non-repeatable decorator begins with `fn dec`:

```zirk
class RouteDescriptor {
    construct(public path: String) { }
}

fn dec Route(path: String) {
    class(target) {
        match target.transform {
            Inspect(context) => {
                if path == "" {
                    target.error("route path cannot be empty");
                }
            }
            Augment(builder) => {
                builder.add_registry_entry("routes", RouteDescriptor(path));
            }
            _ => { }
        }
    }
}
```

External parameters type-check each use. Target blocks introduce `target`; compiler services such as `context` and `builder` exist only when bound by a matched payload.

`repeatable fn dec` groups contiguous applications once:

```zirk
class MiddlewareDescriptor {
    construct(public name: String) { }
}

repeatable fn dec Middleware(name: String) {
    class(target) {
        match target.transform {
            Augment(builder, applications) => {
                for application in applications {
                    builder.add_registry_entry(
                        "middlewares",
                        MiddlewareDescriptor(application.arguments.name),
                    );
                }
            }
            _ => { }
        }
    }
}
```

`MiddlewareDescriptor` is a declared field-only record, just like
`RouteDescriptor` above; its constructor may initialize fields only by direct
`this.field = parameter` assignments.

`applications` is explicit, immutable, typed, and source-ordered. The `for` introduces `application`; concrete configuration is read through `application.arguments`. The decorator decides duplicate and cardinality policy. Separated applications are invalid.

Optional `requires decorators [...]`, `before decorators [...]`, and `after decorators [...]` clauses validate dependencies between different decorators. They never reorder source. Self-reference and direct or indirect cycles are compile-time errors.

A parameter of type `Class<T>` takes the name of a class that is `T`, extends it, or implements it, so a misspelled or unsuitable class is an error where it is written:

```zirk
contract Guard {
    allows(user: String): Boolean;
}

class LoginGuard implements Guard {
    allows(user: String): Boolean { return user != ""; }
}

fn dec Guards(...guards: Class<Guard>) {
    method(target) { }
}

class Items {
    @Guards(LoginGuard)
    list(): String { return "all"; }
}
```

Inside a decorator, `guard.name` and `guard.package_name` tell which class it is. In a running program a `Class<T>` can only be passed, stored, and compared with `==` and `!=`: it does not create objects, and no function finds a class from text.

A class given to a decorator must declare the contract with `implements`: one that another decorator adds does not count.

An optional `implements` clause names the families of the decorator: contracts without members, such as `fn dec Get(path: String) implements RouteDecorator { ... }`. A class decorator reads them in `applied.families` to tell the decorators of its framework from others.

---

**Previous:** [← Decorators](01-decorators.md) · **Next:** [ Decorator Targets](03-decorator-targets.md)
