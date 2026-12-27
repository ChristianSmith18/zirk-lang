# Lexical Rules

The lexer turns source characters into tokens before parsing establishes grammatical structure. Zirk is case-sensitive: `result`, `Result`, and `RESULT` are different identifiers.

Whitespace separates tokens but otherwise does not create blocks. Braces do:

```zirk
if ready {
    start();
}
```

String and character literals preserve their own contents; comments are ignored as executable tokens. Numeric literals may contain `_` separators and scientific notation. Duration literals such as `500ms` and `5s` are typed values, not a number followed by an arbitrary identifier.

## Source text safety

The bidirectional controls U+061C, U+200E, U+200F, U+202A to U+202E and U+2066 to U+2069 are errors anywhere in a source file, comments and literals included: they can make code display in a different order from the one it runs in. A string or character that needs one writes it as an escape, such as `\u{202E}`.

String and character literals accept `\u{…}` with one to six hexadecimal digits naming a Unicode scalar value.

The compiler warns about an identifier that mixes Latin, Greek and Cyrillic letters, and about two names visible in the same scope that differ only by confusable characters when at least one of them is not ASCII. Identifiers written in a single script, such as an all-Cyrillic name, are ordinary.

The lexer must retain source spans so later diagnostics can point to the exact token and generated transformations can map back to original code.

Invalid characters or unterminated literals should fail lexically with a location and repair guidance. Later stages should not guess at a different token sequence merely to continue silently.

---

**Previous:** [← Source Files](01-source-files.md) · **Next:** [ Comments and Documentation](03-comments-and-documentation.md)
