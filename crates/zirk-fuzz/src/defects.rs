//! Compiler defects that are already reported.
//!
//! The checker or a later stage refuses each of these valid constructs. The generator
//! writes another form while a defect is listed in [`KNOWN_DEFECTS`], so that
//! findings show new problems. When one is fixed, remove its line from the
//! list: the generator then emits the construct again.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Defect {
    ChannelSendArithmetic,
    GenericElementReturn,
    ListSlice,
    StringListSort,
    FractionToStringConcat,
    NarrowedLiteralType,
    LessThanReadAsGeneric,
    ComputedArgumentAcrossBlocks,
    EmptyListReverse,
}

impl Defect {
    pub const ALL: [Defect; 9] = [
        Defect::ChannelSendArithmetic,
        Defect::GenericElementReturn,
        Defect::ListSlice,
        Defect::StringListSort,
        Defect::FractionToStringConcat,
        Defect::NarrowedLiteralType,
        Defect::LessThanReadAsGeneric,
        Defect::ComputedArgumentAcrossBlocks,
        Defect::EmptyListReverse,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Defect::ChannelSendArithmetic => "channel-send-arithmetic",
            Defect::GenericElementReturn => "generic-element-return",
            Defect::ListSlice => "list-slice",
            Defect::StringListSort => "string-list-sort",
            Defect::FractionToStringConcat => "fraction-to-string-concat",
            Defect::NarrowedLiteralType => "narrowed-literal-type",
            Defect::LessThanReadAsGeneric => "less-than-read-as-generic",
            Defect::ComputedArgumentAcrossBlocks => "computed-argument-across-blocks",
            Defect::EmptyListReverse => "empty-list-reverse",
        }
    }
}

/// The one list to edit: a defect listed here is not generated.
pub const KNOWN_DEFECTS: &[Defect] = &[
    // `channel.send(n * n)`: E0508, a value crosses blocks. No channels are
    // generated while this is listed, as the interpreter does not have them.
    Defect::ChannelSendArithmetic,
    // `fn first<T>(items: List<T>): T`: panic in lowering, type `Param`.
    Defect::GenericElementReturn,
    // `xs[1:3]` on a `List`: E0508, ArraySlice receiver is not an Array.
    Defect::ListSlice,
    // `List<String>.sort()`: panic in emission, `Gt` over `String`.
    Defect::StringListSort,
    // `inmut t = String(3.5); t + "?"`, `"{t}?"`, or `inmut t: String =
    // String(3.5)`: E0508, the value keeps the type `Float`.
    Defect::FractionToStringConcat,
    // `x && x`, `if x { if x {} }`, or `s.contains(..)` inside
    // `if s == "a"`: E0403 or E0426, the narrowed type `Boolean(true)` or
    // `String("a")` cannot be used as a `Boolean` or `String`. Integers have it
    // too (`if n == 1 { n + 1 }`) and are still generated, as they rarely hit
    // it (one program in 300).
    Defect::NarrowedLiteralType,
    // `a < b;` with a later `> (`: E0301, read as type arguments.
    Defect::LessThanReadAsGeneric,
    // A computed later argument, such as `Enum.Variant("a", n + 1)` or
    // `list.insert(0, n + 1)`: E0508, a value crosses blocks.
    Defect::ComputedArgumentAcrossBlocks,
    // `reverse()` on an empty list ends the program, and the interpreter and
    // the builds name the failure differently.
    Defect::EmptyListReverse,
];
