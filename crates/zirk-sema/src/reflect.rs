//! Runtime type identity (`std.reflect`): what the checker records for every
//! place whose value is a `Type`, and what lowering needs to build it.

use std::collections::HashMap;

use zirk_diagnostics::{FileId, Span};

use crate::Type;

/// One expression whose value is the identity of a type.
#[derive(Debug, Clone, Copy)]
pub struct ReflectQuery {
    /// The static type asked about. It may name type parameters.
    pub subject: Type,
    /// Whether the expression is `value.type()`, which evaluates `value` and
    /// answers for what it holds.
    pub from_value: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Reflect {
    /// The class `std.reflect` declares as `Type`.
    pub type_class: Option<u32>,
    /// By the span of the whole expression.
    pub queries: HashMap<Span, ReflectQuery>,
    /// `package::module.path` of each source file.
    pub modules: HashMap<FileId, String>,
}
