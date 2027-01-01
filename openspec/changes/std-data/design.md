## Decisions

**Two modules.** `validate` and `transform` are imported separately, like `stdin` and `stdout` in `std.io`.

**`ValidationError` extends `InvalidArgumentError`.** A program that already catches the error of a rule keeps working. The rules throw it only when the program imports `std.data`; otherwise they throw what they did, with the same text.

**`JsonValidationError` extends `JsonConversionError`.** `decode_json` declares `JsonConversionError`, and its callers must not miss a failed rule. It has the same issues.

**All the failures of a document together.** The codec makes each object, checks it and adds what it finds to one list; only the first call throws. An object that does not follow its rules never leaves the codec. A class whose constructor does something else cannot be made without its rules: the error then has what was found up to it.

**The path is added when something fails.** Each level puts its field before the paths of the issues that appeared while it was read, so a valid document pays only for comparing a length.

**No values.** An issue has the path, the rule and the message. The place in a map is a number, because the key comes from the document.

**Rows.** Classes with rules are not read as rows of cells, which have no place for the failures.

## Order

Classes without a constructor, then `validate`, then `transform`.
