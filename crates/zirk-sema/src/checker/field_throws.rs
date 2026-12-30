//! What a field's initializer throws has to be caught or declared like any
//! other explicit throw, and the only declaration around it is a `construct`.

use super::*;

/// One field whose initializer throws, with what it throws.
pub(super) type ThrowingField<'d> = (&'d FieldDecl, Vec<Type>);

impl Checker<'_> {
    /// An initializer runs in every construction, also one whose constructor
    /// assigns the field afterwards, so each `construct` has to declare what
    /// it throws.
    pub(super) fn require_field_throws(
        &mut self,
        class: usize,
        decl: &ClassDecl,
        fields: &[ThrowingField<'_>],
    ) {
        for (field, thrown) in fields {
            let Some(default) = &field.default else {
                continue;
            };
            let name = &field.name.name;
            let mut reported = Vec::new();
            for &ty in thrown {
                if reported.contains(&ty) {
                    continue;
                }
                reported.push(ty);
                let type_name = self.name(ty);
                if field.is_static {
                    self.error(
                        codes::UNCAUGHT_THROW,
                        default.span(),
                        format!("`{type_name}` escapes the initializer of `{name}` uncaught"),
                        "a static field runs its initializer at each read, and has nowhere to declare what it throws",
                        Some("use a static method that declares `throws`".into()),
                    );
                    continue;
                }
                if decl.constructors.is_empty() {
                    self.error(
                        codes::UNCAUGHT_THROW,
                        default.span(),
                        format!("`{type_name}` escapes the initializer of `{name}` uncaught"),
                        "the initializer runs in the constructor, and this class declares none",
                        Some(format!("add `construct() throws {type_name} {{}}`")),
                    );
                    continue;
                }
                for (index, constructor) in decl.constructors.iter().enumerate() {
                    let declared = self.classes[class]
                        .constructor_throws
                        .get(index)
                        .cloned()
                        .unwrap_or_default();
                    if self.throw_is_covered(ty, &declared) {
                        continue;
                    }
                    self.error(
                        codes::UNCAUGHT_THROW,
                        constructor.span,
                        format!("`{type_name}` escapes `construct` uncaught"),
                        format!("the initializer of `{name}` runs in it and throws `{type_name}`"),
                        Some(format!("add `throws {type_name}` to `construct`")),
                    );
                }
            }
        }
    }
}
