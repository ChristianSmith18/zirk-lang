//! Flow-sensitive types are overlays on declarations, never replacements for
//! the types recorded on bindings and properties.

use std::collections::HashMap;

use crate::types::Type;
use zirk_diagnostics::Span;

/// A local or property path rooted at one binding declaration.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct FlowPath {
    declaration: Span,
    members: Vec<String>,
    /// Whether this is what `a?.b` answers, which is absent with `a` and so is
    /// narrowed apart from the member itself. Writing to either forgets both.
    safe_result: bool,
}

impl FlowPath {
    pub(crate) fn local(declaration: Span) -> Self {
        Self {
            declaration,
            members: Vec::new(),
            safe_result: false,
        }
    }

    pub(crate) fn as_safe_result(&self) -> Self {
        Self {
            safe_result: true,
            ..self.clone()
        }
    }

    pub(crate) fn project(&self, member: impl Into<String>) -> Self {
        let mut path = self.clone();
        path.members.push(member.into());
        path.safe_result = false;
        path
    }

    pub(crate) fn root(&self) -> Self {
        Self {
            declaration: self.declaration,
            members: Vec::new(),
            safe_result: false,
        }
    }

    pub(crate) fn last_member(&self) -> Option<&str> {
        self.members.last().map(String::as_str)
    }

    /// Whether the place is reached through a binding, not the binding itself.
    pub(crate) fn is_projection(&self) -> bool {
        !self.members.is_empty()
    }

    fn contains(&self, other: &Self) -> bool {
        self.declaration == other.declaration && other.members.starts_with(&self.members)
    }
}

/// Declared types remain stable while branch-local refinements come and go.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FlowState {
    declared: HashMap<FlowPath, Type>,
    refined: HashMap<FlowPath, Type>,
    /// What the current turn of a loop wrote to each place a loop relies on:
    /// the type written, or `None` when nothing is known about it.
    written: HashMap<FlowPath, Option<Type>>,
    /// Set after `break` or `continue`: nothing falls through to here.
    dead: bool,
}

impl FlowState {
    pub(crate) fn declare(&mut self, path: FlowPath, ty: Type) {
        self.declared.insert(path, ty);
    }

    pub(crate) fn declared(&self, path: &FlowPath) -> Option<Type> {
        self.declared.get(path).copied()
    }

    pub(crate) fn declare_if_absent(&mut self, path: FlowPath, ty: Type) {
        self.declared.entry(path).or_insert(ty);
    }

    pub(crate) fn current(&self, path: &FlowPath) -> Option<Type> {
        self.refined
            .get(path)
            .or_else(|| self.declared.get(path))
            .copied()
    }

    #[allow(dead_code)] // Consumed by the following narrowing implementation tasks.
    pub(crate) fn refine(&mut self, path: FlowPath, ty: Type) {
        if let Some(written) = self.written.get_mut(&path) {
            *written = Some(ty);
        }
        self.refined.insert(path, ty);
    }

    /// Puts back a narrowing that still holds, without noting a write.
    pub(crate) fn restore_fact(&mut self, path: FlowPath, ty: Type) {
        self.refined.insert(path, ty);
    }

    /// A write to a place invalidates facts about that place and anything
    /// projected from it. Facts about siblings and enclosing bindings remain
    /// valid.
    pub(crate) fn invalidate(&mut self, path: &FlowPath) {
        self.refined
            .retain(|candidate, _| !path.contains(candidate));
    }

    pub(crate) fn invalidate_preserving(&mut self, path: &FlowPath, preserved: &[FlowPath]) {
        self.refined.retain(|candidate, _| {
            !path.contains(candidate) || preserved.iter().any(|stable| stable == candidate)
        });
    }

    pub(crate) fn clear_projections(&mut self) {
        self.refined.retain(|path, _| !path.is_projection());
    }

    pub(crate) fn clear_refinements(&mut self) {
        self.refined.clear();
    }

    pub(crate) fn read(&self, path: &FlowPath, declared: Type) -> Type {
        self.refined
            .get(path)
            .copied()
            .or_else(|| self.declared(path))
            .unwrap_or(declared)
    }

    /// Whether `self` is a proper prefix of `other`.
    pub(crate) fn replaces(written: &FlowPath, place: &FlowPath) -> bool {
        written != place && written.contains(place)
    }

    pub(crate) fn record_write(&mut self, path: FlowPath, ty: Option<Type>) {
        self.written.insert(path, ty);
    }

    pub(crate) fn written(&self) -> &HashMap<FlowPath, Option<Type>> {
        &self.written
    }

    pub(crate) fn take_written(&mut self) -> HashMap<FlowPath, Option<Type>> {
        std::mem::take(&mut self.written)
    }

    pub(crate) fn set_written(&mut self, written: HashMap<FlowPath, Option<Type>>) {
        self.written = written;
    }

    pub(crate) fn is_dead(&self) -> bool {
        self.dead
    }

    pub(crate) fn set_dead(&mut self, dead: bool) {
        self.dead = dead;
    }

    /// The places narrowed to something other than their declared type.
    pub(crate) fn narrowed(&self) -> Vec<(FlowPath, Type)> {
        let mut narrowed: Vec<_> = self
            .refined
            .iter()
            .filter(|(path, ty)| self.declared.get(path) != Some(ty))
            .map(|(path, ty)| (path.clone(), *ty))
            .collect();
        narrowed.sort_by(|a, b| a.0.cmp(&b.0));
        narrowed
    }

    pub(crate) fn checkpoint(&self) -> Self {
        #[cfg(test)]
        COPIED_ENTRIES.with(|count| count.set(count.get() + self.declared.len()));
        self.clone()
    }

    pub(crate) fn restore(&mut self, checkpoint: Self) {
        *self = checkpoint;
    }

    pub(crate) fn paths(&self) -> Vec<FlowPath> {
        let mut paths = self
            .declared
            .keys()
            .chain(self.refined.keys())
            .cloned()
            .collect::<Vec<_>>();
        paths.sort();
        paths.dedup();
        paths
    }
}

#[cfg(test)]
thread_local! {
    /// Work done by [`FlowState::checkpoint`], so scaling can be asserted
    /// without timing anything.
    static COPIED_ENTRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use zirk_diagnostics::{FileId, Span};

    #[test]
    fn refinement_overlays_but_never_replaces_declared_local_or_property_types() {
        let root = FlowPath::local(Span {
            file: FileId::ENTRY,
            start: 10,
            end: 15,
        });
        let property = root.project("kind");
        let mut state = FlowState::default();
        state.declare(root.clone(), Type::BOOLEAN);
        state.declare(property.clone(), Type::STRING);

        let before_branch = state.checkpoint();
        state.refine(root.clone(), Type::of(crate::types::Base::Singleton(1)));
        state.refine(property.clone(), Type::of(crate::types::Base::Singleton(2)));
        assert_eq!(
            state.read(&root, Type::UNKNOWN),
            Type::of(crate::types::Base::Singleton(1))
        );
        assert_eq!(state.declared(&root), Some(Type::BOOLEAN));
        assert_eq!(state.declared(&property), Some(Type::STRING));

        state.restore(before_branch);
        assert_eq!(state.read(&root, Type::UNKNOWN), Type::BOOLEAN);
        assert_eq!(state.read(&property, Type::UNKNOWN), Type::STRING);
    }

    #[test]
    fn writes_invalidate_the_path_and_descendants_but_can_preserve_stable_facts() {
        let root = FlowPath::local(Span {
            file: FileId::ENTRY,
            start: 20,
            end: 25,
        });
        let stable = root.project("kind");
        let mutable = root.project("payload");
        let nested = mutable.project("value");
        let mut state = FlowState::default();
        for path in [&root, &stable, &mutable, &nested] {
            state.refine(path.clone(), Type::BOOLEAN);
        }

        state.invalidate_preserving(&root, std::slice::from_ref(&stable));
        assert_eq!(state.current(&root), None);
        assert_eq!(state.current(&stable), Some(Type::BOOLEAN));
        assert_eq!(state.current(&mutable), None);
        assert_eq!(state.current(&nested), None);
    }

    /// Checks `count` functions, methods and classes with constructors, and
    /// returns how many declarations the checkpoints copied.
    fn copied_entries(count: usize) -> usize {
        let body = "mut x: Int = a; if x > 0 { x = x + 1; }";
        let mut source = String::new();
        let mut methods = String::new();
        for i in 0..count {
            source.push_str(&format!("fn f{i}(a: Int): Int {{ {body} return x; }}\n"));
            methods.push_str(&format!("m{i}(a: Int): Int {{ {body} return x; }}\n"));
            source.push_str(&format!(
                "class C{i} {{ construct(a: Int) {{ {body} }} }}\n"
            ));
        }
        source.push_str(&format!("class Holder {{ construct() {{ }} {methods} }}\n"));

        let mut sources = zirk_diagnostics::SourceMap::new();
        sources.add(zirk_diagnostics::SourceFile::new("test.zrk", source));
        let mut sink = zirk_diagnostics::DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(sources.entry(), &mut sink);
        let program = zirk_parser::parse(sources.entry(), &tokens, &mut sink);
        COPIED_ENTRIES.with(|copied| copied.set(0));
        crate::check(&mut sources, &program, &mut sink);
        assert!(!sink.has_errors());
        COPIED_ENTRIES.with(std::cell::Cell::get)
    }

    #[test]
    fn flow_state_does_not_accumulate_across_bodies() {
        let small = copied_entries(100);
        let large = copied_entries(200);
        assert!(small > 0);
        assert!(
            large < small * 3,
            "{small} entries for 100, {large} for 200"
        );
    }
}
