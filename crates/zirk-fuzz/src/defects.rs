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
    // `channel.send(n * n)` compiles now. It stays listed because the
    // interpreter has no channels, so the engines cannot be compared.
    Defect::ChannelSendArithmetic,
    // `inmut t = String(3.5); t + "?"`, `"{t}?"`, or `inmut t: String =
    // String(3.5)`: E0508, the value keeps the type `Float`.
    Defect::FractionToStringConcat,
    // `a < b;` with a later `> (`: E0301, read as type arguments.
    Defect::LessThanReadAsGeneric,
    // `reverse()` on an empty list ends the program, and the interpreter and
    // the builds name the failure differently.
    Defect::EmptyListReverse,
];
