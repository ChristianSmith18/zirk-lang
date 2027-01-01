## Decisions

**Names are always written.** With `NewItem("lamp", 5)`, moving a field would change what a call means without an error.

**Required means public, not nullable and without a value in the class.** A private field cannot be given from outside, so it keeps the default of its type.

**Fields filled by a decorator are not asked for.** A class whose fields come from `@Env` is still created with `X()`.

**No classes with `extends`.** The fields of the base belong to its constructor, which must run. They need a constructor of their own, and the error says so.

**Rules run once.** The fields are stored first and the rules of all of them are checked after, as in a written constructor.
