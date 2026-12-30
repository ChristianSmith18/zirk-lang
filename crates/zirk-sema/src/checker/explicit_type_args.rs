//! Type arguments written on a built-in constructor, as in `List<Int64>()`.
//!
//! The written type is what the constructor builds, whatever the context
//! expects; a context that expects another one then rejects the value.

use super::*;

impl Checker<'_> {
    /// The type `expr` names with its own type arguments, when it constructs
    /// a built-in type.
    pub(super) fn written_construction_type(&mut self, expr: &CallExpr) -> Option<Type> {
        if expr.type_args.is_empty() {
            return None;
        }
        let name = match &*expr.callee {
            Expr::Path(callee) => self.built_in_constructor(callee)?,
            Expr::Field(field) => match &*field.object {
                Expr::Path(base)
                    if base.name == "Channel"
                        && field.name.name == "unbounded"
                        && self.scopes.lookup(&base.name).is_none() =>
                {
                    base.name.clone()
                }
                _ => return None,
            },
            _ => return None,
        };
        let mut reference = TypeRef::new(name, expr.span);
        reference.arguments = expr.type_args.clone();
        let written = self.resolve_type(&reference);
        (!written.is_unknown()).then_some(written)
    }

    fn built_in_constructor(&mut self, callee: &Ident) -> Option<String> {
        let resolved = self.resolved_name(&callee.name, callee.span);
        if self.scopes.lookup(&callee.name).is_some() || self.functions.contains_key(&resolved) {
            return None;
        }
        if let Some(kind) = self.sync_constructor(&callee.name, callee.span) {
            return Some(kind.name().to_string());
        }
        matches!(
            callee.name.as_str(),
            "Array"
                | "List"
                | "Deque"
                | "Queue"
                | "Stack"
                | "PriorityQueue"
                | "Map"
                | "Set"
                | "Channel"
                | "Atomic"
        )
        .then(|| callee.name.clone())
    }
}
