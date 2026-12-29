//! What an implementation may throw.
//!
//! A method that implements a contract, overrides a base class's or fills an
//! abstract one is reached through that declaration, so it throws only what
//! the declaration says, or subclasses of it.

use std::collections::HashSet;

use super::*;

pub(super) enum ThrowsCheck {
    /// A method against the declaration it fills.
    Method {
        thrown: Vec<Type>,
        allowed: Vec<Type>,
        at: Span,
        method: String,
        owner: String,
    },
    /// A value taken as `Clone`, whose contract declares no errors.
    Clone { ty: Type, at: Span },
}

impl Checker<'_> {
    pub(super) fn require_throws_within(
        &mut self,
        thrown: &[Type],
        allowed: &[Type],
        at: Span,
        method: &str,
        owner: String,
    ) {
        if !thrown.is_empty() {
            self.throws_checks.push(ThrowsCheck::Method {
                thrown: thrown.to_vec(),
                allowed: allowed.to_vec(),
                at,
                method: method.to_string(),
                owner,
            });
        }
    }

    pub(super) fn require_clone_throws_nothing(&mut self, ty: Type, at: Span) {
        self.throws_checks.push(ThrowsCheck::Clone { ty, at });
    }

    pub(super) fn verify_implementation_throws(&mut self) {
        let mut reported = HashSet::new();
        for check in std::mem::take(&mut self.throws_checks) {
            match check {
                ThrowsCheck::Method {
                    thrown,
                    allowed,
                    at,
                    method,
                    owner,
                } => {
                    for error in thrown {
                        if self.anything_may_raise(error)
                            || allowed
                                .iter()
                                .any(|&a| a.base == error.base || self.is_subclass_of(error, a))
                            || !reported.insert((at, error.base))
                        {
                            continue;
                        }
                        let error = self.name(error);
                        self.error(
                            codes::UNDECLARED_IMPLEMENTATION_THROW,
                            at,
                            format!(
                                "`{method}` throws `{error}`, which `{owner}` does not declare"
                            ),
                            format!(
                                "`{method}` fills a declaration of `{owner}`, and may throw only \
                                 what that declaration allows"
                            ),
                            Some(format!(
                                "catch `{error}` inside `{method}`, or add `throws {error}` to \
                                 `{owner}`"
                            )),
                        );
                    }
                }
                ThrowsCheck::Clone { ty, at } => {
                    let mut thrown = Vec::new();
                    self.clone_throws(ty, &mut HashSet::new(), &mut thrown);
                    for (class, error) in thrown {
                        if self.anything_may_raise(error) || !reported.insert((at, error.base)) {
                            continue;
                        }
                        let error = self.name(error);
                        self.error(
                            codes::UNDECLARED_IMPLEMENTATION_THROW,
                            at,
                            format!(
                                "`{class}.clone()` throws `{error}`, which `Clone` does not declare"
                            ),
                            "a value taken as `Clone` is copied by code that cannot know what its \
                             `clone()` throws",
                            Some(format!("catch `{error}` inside `{class}.clone()`")),
                        );
                    }
                }
            }
        }
    }

    /// The errors of the declared `clone()` methods that copying a `ty` calls.
    fn clone_throws(&self, ty: Type, seen: &mut HashSet<Base>, thrown: &mut Vec<(String, Type)>) {
        if !seen.insert(ty.base) {
            return;
        }
        let members: Vec<Type> = match ty.base {
            Base::Class(id) => {
                let class = &self.classes[id as usize];
                if let Some(method) = class.method("clone") {
                    let name = class.name.clone();
                    thrown.extend(method.throws.iter().map(|&e| (name.clone(), e)));
                    return;
                }
                class.fields.iter().map(|field| field.ty).collect()
            }
            Base::Enum(id) => self.enum_members(id),
            Base::EnumInstance(id) => {
                let instance = &self.enum_instances[id as usize];
                let mut members = self.enum_members(instance.enum_id);
                members.extend(instance.args.iter().copied());
                members
            }
            _ => self.parts(ty),
        };
        for member in members {
            self.clone_throws(member, seen, thrown);
        }
    }

    fn enum_members(&self, id: u32) -> Vec<Type> {
        self.enums[id as usize]
            .variants
            .iter()
            .flat_map(|variant| variant.associated.iter().map(|field| field.ty))
            .collect()
    }

    /// Arithmetic, index, cast, allocation, stack and cancellation failures,
    /// which ordinary code may raise and no declaration needs to list.
    fn anything_may_raise(&self, error: Type) -> bool {
        let Some(native) = self.native_exceptions else {
            return false;
        };
        let Base::Class(id) = error.base else {
            return false;
        };
        [
            native.division_by_zero,
            native.invalid_shift,
            native.invalid_repeat,
            native.float_nan,
            native.arithmetic_overflow,
            native.invalid_cast,
            native.overflow_error,
            native.index_out_of_bounds,
            native.allocation_error,
            native.stack_overflow,
            native.cancelled_error,
            native.timeout_error,
        ]
        .contains(&id)
    }
}
