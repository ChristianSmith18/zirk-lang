# Instantiation

Call the class name to construct an instance:

```zirk
mut user = User(1, "Cristian");
mut named_user = User(name: "Cristian", id: 1);
```

Named arguments may appear in a different order because their labels select the
matching constructor parameters. They are especially useful when a class has
multiple constructors; the selected signature must still be unambiguous.

A class without a constructor receives its public fields by name:

```zirk
class NewItem {
    name: String;
    price: Int32;
    tag: String = "none";
    note: String?;
}

mut item = NewItem(name: "lamp", price: 5);
```

A field that has no value in the class and cannot be `null` is required.
`NewItem(name: "lamp")` does not compile, and the error names `price`. The
names are always written: `NewItem("lamp", 5)` is an error too.

When no field is required, the class can be created with no arguments:

```zirk
class Marker { }
mut marker = Marker()
```

A class that extends another has to write its own constructor to receive
values. If the constructor of the base requires arguments, it also needs the
`super(...)` call.

Arguments are checked against the chosen `construct`. This is invalid:

```zirk
mut user = new User(1, "Cristian");
```

The compiler should explain that Zirk construction has no `new`. Allocation strategy remains internal; class-call syntax does not promise heap allocation.

---

**Previous:** [← Constructors](03-constructors.md) · **Next:** [ this](05-this.md)
