//! Scopes and name resolution.
//!
//! `ZIRK_LANGUAGE_SPEC.md` section 2 defines block, function, file and module
//! scopes. This phase implements the first two: modules arrive in Phase 2.

use crate::types::{ScopeId, Type};
use zirk_ast::Mutability;
use zirk_diagnostics::Span;

/// A variable binding in a scope.
#[derive(Debug, Clone)]
pub struct Binding {
    pub name: String,
    pub ty: Type,
    pub mutability: Mutability,
    /// Where it was declared, so a diagnostic can point back at it.
    pub span: Span,
    /// Whether the variable holds a value on every path that gets here.
    ///
    /// Flow analysis prevents reading one that is not yet available
    /// (`LANGUAGE_SPEC` section 2).
    pub initialized: bool,
    /// Whether the binding has been invalidated by `transfer(...)`.
    pub moved: bool,
    /// Whether this binding's referent has been pinned by an active `Pin<T>`.
    pub pinned: bool,
}

/// One nesting level.
#[derive(Debug)]
struct Level {
    id: ScopeId,
    bindings: Vec<Binding>,
    /// Whether this level starts a new function body.
    ///
    /// A name found beyond a barrier is not a local of the function being
    /// checked: it is a capture. This is the whole mechanism that tells a
    /// closure what it closes over.
    barrier: bool,
}

/// A stack of nested scopes.
///
/// A `Vec` of levels is used rather than a map with qualified keys because
/// shadowing is resolved by walking outwards from the innermost scope, and
/// leaving a block is just truncating the stack.
#[derive(Debug, Default)]
pub struct Scopes {
    levels: Vec<Level>,
    /// The depth at which each local class body being checked began.
    sealed: Vec<usize>,
}

/// What can have happened to one binding on the paths that get somewhere.
#[derive(Debug, Clone, Copy, Default)]
struct State {
    moved: bool,
    /// Some path gives it no value.
    empty: bool,
}

/// The state of the currently visible bindings, used to conservatively join
/// control-flow branches without rolling back diagnostics or captures.
#[derive(Debug, Clone)]
pub(crate) struct MoveSnapshot(Vec<Vec<State>>);

impl MoveSnapshot {
    fn at(&self, level: usize, binding: usize) -> Option<State> {
        self.0.get(level)?.get(binding).copied()
    }
}

/// The outcome of resolving a name.
#[derive(Debug, Clone)]
pub struct Resolution {
    pub binding: Binding,
    /// Whether the name lives outside the innermost function body.
    pub captured: bool,
}

impl Scopes {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self) {
        self.push_level(false);
    }

    /// Opens a scope that begins a new function body.
    pub fn push_function(&mut self) {
        self.push_level(true);
    }

    fn push_level(&mut self, barrier: bool) {
        let id = ScopeId::fresh();
        self.levels.push(Level {
            id,
            bindings: Vec::new(),
            barrier,
        });
    }

    #[allow(dead_code)] // Used by the first compiler consumer when borrowed views become source-expressible.
    pub(crate) fn current_scope_id(&self) -> Option<ScopeId> {
        self.levels.last().map(|level| level.id)
    }

    /// A view created in an ancestor scope may be used in a nested scope; a
    /// view from a sibling or descendant scope may not flow into this one.
    pub(crate) fn scope_outlives_current(&self, scope: ScopeId) -> bool {
        let Some(origin) = self.levels.iter().position(|level| level.id == scope) else {
            return false;
        };
        origin < self.levels.len()
    }

    pub(crate) fn binding_scope_outlives(&self, name: &str, scope: ScopeId) -> bool {
        let Some(binding_level) = self
            .levels
            .iter()
            .rposition(|level| level.bindings.iter().any(|binding| binding.name == name))
        else {
            return false;
        };
        self.levels
            .iter()
            .position(|level| level.id == scope)
            .is_some_and(|origin| origin <= binding_level)
    }

    pub fn pop(&mut self) {
        self.levels.pop();
    }

    /// Starts a local class body, which captures nothing: until `unseal`,
    /// the locals of the bodies around it cannot be named.
    pub(crate) fn seal(&mut self) {
        self.sealed.push(self.levels.len());
    }

    pub(crate) fn unseal(&mut self) {
        self.sealed.pop();
    }

    /// Whether the level at `depth` can be named from here. The outermost one
    /// always can: it is not the body of anything.
    fn reaches(&self, depth: usize) -> bool {
        depth == 0 || self.sealed.last().is_none_or(|&from| depth >= from)
    }

    /// Whether `name` is a local that a local class cannot reach.
    pub(crate) fn is_sealed_off(&self, name: &str) -> bool {
        self.levels.iter().enumerate().any(|(depth, level)| {
            !self.reaches(depth) && level.bindings.iter().any(|b| b.name == name)
        })
    }

    /// Declares a binding in the innermost scope.
    ///
    /// An inner block may shadow an outer name: `LANGUAGE_SPEC` section 2 allows
    /// it, and the linter reports confusing shadowing as a warning in a later
    /// phase.
    pub fn declare(&mut self, binding: Binding) {
        if let Some(level) = self.levels.last_mut() {
            level.bindings.push(binding);
        }
    }

    /// Looks a name up from the innermost scope outwards.
    pub fn lookup(&self, name: &str) -> Option<&Binding> {
        self.levels
            .iter()
            .enumerate()
            .rev()
            .filter(|(depth, _)| self.reaches(*depth))
            .find_map(|(_, level)| level.bindings.iter().rev().find(|b| b.name == name))
    }

    /// Every binding a name written here could be taken for.
    pub(crate) fn visible(&self) -> impl Iterator<Item = &Binding> {
        (self.levels.iter())
            .flat_map(|level| &level.bindings)
            .filter(|binding| !is_field(&binding.name))
    }

    /// The parameters and locals in scope of the function being checked.
    pub(crate) fn locals(&self) -> impl Iterator<Item = &Binding> {
        let body = self.levels.iter().rposition(|level| level.barrier);
        self.levels[body.unwrap_or(0)..]
            .iter()
            .flat_map(|level| &level.bindings)
            .filter(|binding| !is_field(&binding.name))
    }

    /// Looks a name up, reporting whether reaching it crossed a function body.
    pub fn resolve(&self, name: &str) -> Option<Resolution> {
        let mut crossed = false;

        for (depth, level) in self.levels.iter().enumerate().rev() {
            if self.reaches(depth)
                && let Some(binding) = level.bindings.iter().rev().find(|b| b.name == name)
            {
                return Some(Resolution {
                    binding: binding.clone(),
                    captured: crossed,
                });
            }
            if level.barrier {
                crossed = true;
            }
        }

        None
    }

    /// Marks a variable as holding a value.
    pub fn mark_initialized(&mut self, name: &str) {
        for level in self.levels.iter_mut().rev() {
            if let Some(binding) = level.bindings.iter_mut().rev().find(|b| b.name == name) {
                binding.initialized = true;
                return;
            }
        }
    }

    /// The fields that the constructor being checked can leave without a value
    /// here. One inside a closure is not asked.
    pub(crate) fn empty_fields(&self) -> Vec<String> {
        let body = self.levels.iter().rposition(|level| level.barrier);
        self.levels[body.unwrap_or(0)..]
            .iter()
            .flat_map(|level| &level.bindings)
            .filter(|binding| !binding.initialized)
            .filter_map(|binding| binding.name.strip_prefix("this."))
            .map(str::to_owned)
            .collect()
    }

    /// Marks a binding as moved or restores it after a reassignment.
    pub fn mark_moved(&mut self, name: &str, moved: bool) {
        for level in self.levels.iter_mut().rev() {
            if let Some(binding) = level.bindings.iter_mut().rev().find(|b| b.name == name) {
                binding.moved = moved;
                return;
            }
        }
    }

    pub(crate) fn move_snapshot(&self) -> MoveSnapshot {
        MoveSnapshot(
            self.levels
                .iter()
                .map(|level| {
                    let state = |binding: &Binding| State {
                        moved: binding.moved,
                        empty: !binding.initialized,
                    };
                    level.bindings.iter().map(state).collect()
                })
                .collect(),
        )
    }

    pub(crate) fn restore_moves(&mut self, snapshot: &MoveSnapshot) {
        for (level, states) in self.levels.iter_mut().zip(&snapshot.0) {
            for (binding, state) in level.bindings.iter_mut().zip(states) {
                binding.moved = state.moved;
                binding.initialized = !state.empty;
            }
        }
    }

    /// Goes back to what had a value in `snapshot`; what was moved stays so.
    pub(crate) fn restore_values(&mut self, snapshot: &MoveSnapshot) {
        self.join_values(std::slice::from_ref(snapshot));
    }

    /// A binding has a value where several paths meet if each gives it one.
    pub(crate) fn join_values(&mut self, paths: &[MoveSnapshot]) {
        for (level_index, level) in self.levels.iter_mut().enumerate() {
            for (binding_index, binding) in level.bindings.iter_mut().enumerate() {
                let mut states = (paths.iter())
                    .filter_map(|snapshot| snapshot.at(level_index, binding_index))
                    .peekable();
                if states.peek().is_some() {
                    binding.initialized = !states.any(|state| state.empty);
                }
            }
        }
    }

    /// Whether the binding `name` stands for was moved in `snapshot`.
    pub(crate) fn moved_in(&self, snapshot: &MoveSnapshot, name: &str) -> bool {
        self.levels
            .iter()
            .enumerate()
            .rev()
            .find_map(|(level, scope)| {
                let binding = scope.bindings.iter().rposition(|b| b.name == name)?;
                Some((level, binding))
            })
            .and_then(|(level, binding)| snapshot.at(level, binding))
            .is_some_and(|state| state.moved)
    }

    /// Keeps what was moved in `before`, plus what has been moved since `mid`.
    /// What had a value in `before`, or has got one since, has it.
    pub(crate) fn keep_moves_since(&mut self, before: &MoveSnapshot, mid: &MoveSnapshot) {
        for (level_index, level) in self.levels.iter_mut().enumerate() {
            for (binding_index, binding) in level.bindings.iter_mut().enumerate() {
                let at = |snapshot: &MoveSnapshot| {
                    (snapshot.at(level_index, binding_index)).unwrap_or_default()
                };
                let since = binding.moved && !at(mid).moved;
                binding.moved = since || at(before).moved;
                binding.initialized |= !at(before).empty;
            }
        }
    }

    /// Joins alternative paths conservatively: a binding is moved after the
    /// join if any path may have transferred it, and has a value if every one
    /// gives it one.
    pub(crate) fn join_moves(&mut self, alternatives: &[MoveSnapshot]) {
        self.join_values(alternatives);
        for (level_index, level) in self.levels.iter_mut().enumerate() {
            for (binding_index, binding) in level.bindings.iter_mut().enumerate() {
                binding.moved = alternatives.iter().any(|snapshot| {
                    (snapshot.at(level_index, binding_index))
                        .map_or(binding.moved, |state| state.moved)
                });
            }
        }
    }

    /// Updates a binding's own static type in place, without declaring a
    /// second one (`Self::declare` would report `ORDINARY_SHADOWING`
    /// against the very entry this is meant to finish setting up).
    ///
    /// Exists for a self-recursive lambda's own binding (roadmap Phase 4d,
    /// `Checker::check_let`): it is pre-declared with the written
    /// annotation's type so the lambda body can call itself, then possibly
    /// narrowed afterward to that one literal's own exact id (design D14).
    pub fn retype(&mut self, name: &str, ty: Type) {
        for level in self.levels.iter_mut().rev() {
            if let Some(binding) = level.bindings.iter_mut().rev().find(|b| b.name == name) {
                binding.ty = ty;
                return;
            }
        }
    }

    /// Marks a binding's referent as pinned by an active `Pin<T>`.
    pub fn mark_pinned(&mut self, name: &str) {
        for level in self.levels.iter_mut().rev() {
            if let Some(binding) = level.bindings.iter_mut().rev().find(|b| b.name == name) {
                binding.pinned = true;
                return;
            }
        }
    }

    /// Whether a resolved binding is the referent of an active `Pin<T>`.
    pub fn is_pinned(&self, name: &str) -> bool {
        self.resolve(name).is_some_and(|r| r.binding.pinned)
    }
}

/// The name that follows whether a constructor gave `field` a value. No source
/// can write it.
pub(crate) fn field_name(field: &str) -> String {
    format!("this.{field}")
}

fn is_field(name: &str) -> bool {
    name.starts_with("this.")
}

/// A function signature, for checking calls.
///
/// Carries the whole parameter shape, not just the types: matching a named or
/// omitted argument to its position needs the names and the defaults.
#[derive(Debug, Clone)]
pub struct Signature {
    pub name: String,
    pub params: Vec<ParamInfo>,
    pub returns: Type,
    /// Marked `share`, so files that import it may name it.
    pub shared: bool,
    pub span: Span,
    /// Its own `<T>`, empty when the callable is not generic.
    ///
    /// Only a plain function carries these today: a method's or a
    /// constructor's own type parameter is not tracked here yet, so a call to
    /// one is never inferred (roadmap task 7.6 covers functions only so far).
    pub type_params: Vec<u32>,
    /// Its own `throws Type (| Type)*`, empty when it declares none (roadmap
    /// Phase 4b) — each a resolved `Base::Class` that is (transitively)
    /// `Throwable`.
    pub throws: Vec<Type>,
}

impl Signature {
    /// The types of the parameters, in declaration order.
    pub fn param_types(&self) -> Vec<Type> {
        self.params.iter().map(|p| p.ty).collect()
    }

    /// The number of leading parameters that must receive an argument.
    pub fn required_count(&self) -> usize {
        self.params
            .iter()
            .filter(|p| !p.optional && !p.variadic && !p.has_default)
            .count()
    }

    pub fn variadic(&self) -> Option<&ParamInfo> {
        self.params.last().filter(|p| p.variadic)
    }
}

/// One parameter of a signature.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamInfo {
    pub name: String,
    pub ty: Type,
    /// A single open string-template hole associated with this argument.
    /// It exists only during generic call inference; the value's runtime type
    /// remains `String`.
    pub open_template_pattern: Option<OpenTemplatePattern>,
    pub optional: bool,
    pub has_default: bool,
    /// The default expression is retained so lowering can materialize it for
    /// every callable form, not only free functions with an AST declaration
    /// lookup.
    pub default: Option<zirk_ast::Expr>,
    pub variadic: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenTemplatePattern {
    pub type_param: u32,
    pub prefix: String,
    pub suffix: String,
    pub span: Span,
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Span = Span::new(0, 1);

    fn binding(name: &str, ty: Type) -> Binding {
        Binding {
            name: name.into(),
            ty,
            mutability: Mutability::Mutable,
            span: S,
            initialized: true,
            moved: false,
            pinned: false,
        }
    }

    #[test]
    fn a_declared_name_resolves() {
        let mut scopes = Scopes::new();
        scopes.push();
        scopes.declare(binding("x", Type::INT32));

        assert_eq!(scopes.lookup("x").map(|b| b.ty), Some(Type::INT32));
    }

    #[test]
    fn an_undeclared_name_does_not_resolve() {
        let mut scopes = Scopes::new();
        scopes.push();

        assert!(scopes.lookup("x").is_none());
    }

    #[test]
    fn an_inner_block_sees_the_outer_scope() {
        let mut scopes = Scopes::new();
        scopes.push();
        scopes.declare(binding("outer", Type::INT32));
        scopes.push();

        assert!(scopes.lookup("outer").is_some());
    }

    #[test]
    fn leaving_a_block_removes_its_names() {
        let mut scopes = Scopes::new();
        scopes.push();
        scopes.push();
        scopes.declare(binding("inner", Type::INT32));
        scopes.pop();

        assert!(scopes.lookup("inner").is_none());
    }

    #[test]
    fn an_inner_block_shadows_the_outer_name() {
        let mut scopes = Scopes::new();
        scopes.push();
        scopes.declare(binding("x", Type::INT32));
        scopes.push();
        scopes.declare(binding("x", Type::STRING));

        assert_eq!(scopes.lookup("x").map(|b| b.ty), Some(Type::STRING));

        scopes.pop();
        assert_eq!(scopes.lookup("x").map(|b| b.ty), Some(Type::INT32));
    }

    #[test]
    fn a_variable_can_be_marked_as_initialized() {
        let mut scopes = Scopes::new();
        scopes.push();
        scopes.declare(Binding {
            initialized: false,
            ..binding("x", Type::INT32)
        });

        assert_eq!(scopes.lookup("x").map(|b| b.initialized), Some(false));
        scopes.mark_initialized("x");
        assert_eq!(scopes.lookup("x").map(|b| b.initialized), Some(true));
    }

    #[test]
    fn borrowed_view_scope_must_be_an_active_ancestor_of_its_use() {
        let mut scopes = Scopes::new();
        scopes.push();
        let origin = scopes.current_scope_id().unwrap();
        assert!(scopes.scope_outlives_current(origin));

        scopes.push();
        assert!(scopes.scope_outlives_current(origin));
        let sibling_candidate = scopes.current_scope_id().unwrap();
        scopes.pop();
        scopes.push();
        assert!(!scopes.scope_outlives_current(sibling_candidate));
        assert!(scopes.scope_outlives_current(origin));
    }

    #[test]
    fn borrowed_view_cannot_be_assigned_to_an_outer_binding() {
        let mut scopes = Scopes::new();
        scopes.push();
        let outer = scopes.current_scope_id().unwrap();
        scopes.declare(binding("slot", Type::INT32));
        scopes.push();
        let inner = scopes.current_scope_id().unwrap();

        assert!(scopes.binding_scope_outlives("slot", outer));
        assert!(!scopes.binding_scope_outlives("slot", inner));
    }

    #[test]
    fn popped_scope_identity_is_never_reused() {
        let mut scopes = Scopes::new();
        scopes.push();
        let old = scopes.current_scope_id().unwrap();
        scopes.pop();
        scopes.push();
        let new = scopes.current_scope_id().unwrap();
        assert_ne!(old, new);
        assert!(!scopes.scope_outlives_current(old));
    }
}
