//! What holds at the top of a loop.
//!
//! A body is checked with the narrowings in force where the loop starts. A
//! narrowing that a turn can break (by writing something it does not allow
//! before reaching the next turn) does not hold at the top, so the body is
//! checked again without it, until what holds stops changing.

use std::collections::{BTreeMap, HashMap, HashSet};

use zirk_diagnostics::Span;

use super::{Checker, codes};
use crate::flow::{FlowPath, FlowState};
use crate::scope::MoveSnapshot;
use crate::types::{Base, Type};

/// How many times a body is checked before every narrowing is dropped.
const ROUNDS: usize = 4;

/// Where a checked branch goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Exit {
    Falls,
    /// A `return`, a `throw`, or a value that never completes.
    Returns,
    /// A `break` or a `continue`.
    Jumps,
}

/// How a loop is left without a `break`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Turns {
    /// Before any turn, or after one.
    Any,
    /// After a turn.
    AtLeastOne,
    /// It is not.
    Endless,
}

/// A `wait()` or a `transfer` written inside a loop.
#[derive(Clone)]
struct Consumed {
    name: String,
    declared: Span,
    at: Span,
}

/// The places the enclosing loop relies on, and the ways out of the turn.
#[derive(Default)]
pub(super) struct LoopFrame {
    /// What held where the turn started.
    entry: FlowState,
    facts: Vec<FlowPath>,
    breaks: Vec<FlowState>,
    continues: Vec<FlowState>,
    /// What was moved on the `break`s and `continue`s that a join left out.
    left_moves: Vec<MoveSnapshot>,
    /// The same for every `break`.
    break_moves: Vec<MoveSnapshot>,
    /// What had been moved where another turn follows.
    turn_moves: Vec<MoveSnapshot>,
    /// What the body consumes.
    consumed: Vec<Consumed>,
    /// What can reach the next turn wrote, once the body is checked.
    back_edge: Option<HashMap<FlowPath, Option<Type>>>,
}

/// The narrowings a part of a `try` starts with. It can be left after any
/// write, on a path the states that fall through do not show.
pub(super) struct TryFrame {
    facts: Vec<(FlowPath, Type)>,
    /// The facts that stopped holding somewhere inside.
    broken: Vec<FlowPath>,
    /// The facts whose place was written at all, whatever was written.
    touched: HashSet<FlowPath>,
    /// What was moved on the paths that left and that a join left out; a
    /// `catch` or the `finally` still follows them.
    left_moves: Vec<MoveSnapshot>,
}

impl TryFrame {
    pub(super) fn new(state: &FlowState) -> Self {
        Self {
            facts: state.narrowed(),
            broken: Vec::new(),
            touched: HashSet::new(),
            left_moves: Vec::new(),
        }
    }

    pub(super) fn left_moves(&self) -> &[MoveSnapshot] {
        &self.left_moves
    }

    pub(super) fn broken(&self) -> &[FlowPath] {
        &self.broken
    }

    pub(super) fn touched(&self, path: &FlowPath) -> bool {
        self.touched.contains(path)
    }

    pub(super) fn narrowed(&self) -> &[(FlowPath, Type)] {
        &self.facts
    }
}

/// What checking a body adds to, so that checking it again starts clean.
struct Mark {
    diagnostics: usize,
    references: usize,
    /// A local class is declared again, with the same identifier.
    classes: usize,
    local_classes: usize,
    obligations: usize,
    parallel_calls: usize,
    cleanup_calls: usize,
    thread_runs: usize,
    key_types: usize,
    mutex_callbacks: usize,
    overrides: usize,
    throws: usize,
    type_entries: usize,
    signature_checks: usize,
    captures: Vec<usize>,
    refined_reads: HashSet<Span>,
    literal_reads: HashSet<Span>,
    narrowed_literals: HashMap<Span, Type>,
    moves: MoveSnapshot,
}

impl Checker<'_> {
    /// Checks one loop. `turn` checks what a turn runs, calling
    /// [`Self::end_loop_body`] after the body, and is run again while a
    /// narrowing in force at the start turns out not to survive a turn. Also
    /// answers what held at each `break`.
    pub(super) fn check_turns<R>(
        &mut self,
        span: Span,
        turns: Turns,
        mut turn: impl FnMut(&mut Self) -> R,
    ) -> (R, Vec<FlowState>) {
        let mut header = self.flow_state.checkpoint();
        let outer_written = self.flow_state.take_written();
        let outer_dead = self.flow_state.is_dead();
        let entry = self.scopes.move_snapshot();
        let mut round = 1;
        let (result, frame) = loop {
            let facts = header.narrowed();
            let mark = (!facts.is_empty()).then(|| self.speculation_mark());
            self.flow_state.restore(header.clone());
            self.flow_state.set_dead(false);
            self.loops.push(LoopFrame {
                entry: self.flow_state.checkpoint(),
                facts: facts.iter().map(|(path, _)| path.clone()).collect(),
                ..LoopFrame::default()
            });
            let result = turn(self);
            let frame = self.loops.pop().expect("the frame pushed above");

            let lost: Vec<FlowPath> = match &frame.back_edge {
                Some(written) => facts
                    .into_iter()
                    .filter(|(path, fact)| match written.get(path) {
                        None => false,
                        Some(None) => true,
                        Some(Some(ty)) => !self.assignable_relation(*fact, *ty).unwrap_or(false),
                    })
                    .map(|(path, _)| path)
                    .collect(),
                None => Vec::new(),
            };
            // A body already rejected is not checked again.
            let Some(mark) = mark else {
                break (result, frame);
            };
            if lost.is_empty() || self.sink.has_errors_since(mark.diagnostics) {
                break (result, frame);
            }
            self.rewind(mark);
            if round < ROUNDS {
                for path in lost {
                    header.invalidate(&path);
                }
            } else {
                header.clear_refinements();
            }
            round += 1;
        };

        self.report_repeated_consumption(&entry, &frame);

        let mut moves = vec![self.scopes.move_snapshot()];
        moves.extend(frame.left_moves);
        self.scopes.join_moves(&moves);
        let mut ends = frame.break_moves;
        match turns {
            Turns::Any => ends.push(entry),
            Turns::AtLeastOne => ends.extend(frame.turn_moves),
            Turns::Endless => {}
        }
        // Nothing follows a loop without an end.
        if ends.is_empty() {
            ends.extend(moves);
        }
        self.scopes.join_values(&ends);

        // The ways out of the loop carry what was written to the loops
        // around it. A loop may run no turn at all.
        let mut exits = vec![outer_written];
        exits.extend(frame.back_edge);
        exits.extend(frame.breaks.iter().map(|state| state.written().clone()));
        let joined = self.join_written(&exits, span);
        self.flow_state.set_written(joined);
        self.flow_state.set_dead(outer_dead);
        (result, frame.breaks)
    }

    pub(super) fn record_consumption(&mut self, name: &str, at: Span) {
        let Some(declared) = self.scopes.lookup(name).map(|binding| binding.span) else {
            return;
        };
        for frame in &mut self.loops {
            frame.consumed.push(Consumed {
                name: name.to_owned(),
                declared,
                at,
            });
        }
    }

    /// A turn that follows another starts from what that one moved, so what
    /// was declared outside and is still moved there is consumed again.
    fn report_repeated_consumption(&mut self, entry: &MoveSnapshot, frame: &LoopFrame) {
        for consumed in &frame.consumed {
            let Some(binding) = self.scopes.lookup(&consumed.name) else {
                continue;
            };
            // Declared inside the loop, or already consumed before it.
            if binding.span != consumed.declared || self.scopes.moved_in(entry, &consumed.name) {
                continue;
            }
            let is_job = matches!(binding.ty.base, Base::Job(_));
            if !frame
                .turn_moves
                .iter()
                .any(|moves| self.scopes.moved_in(moves, &consumed.name))
            {
                continue;
            }
            // The loops around this one hold the same site.
            for outer in &mut self.loops {
                outer.consumed.retain(|other| other.at != consumed.at);
            }
            let name = &consumed.name;
            let cause = "a turn of this loop that runs again reaches this a second time";
            if is_job {
                self.error(
                    codes::SECOND_WAIT,
                    consumed.at,
                    format!("Job `{name}` was already consumed"),
                    cause,
                    Some("wait once outside the loop and use the result, or leave the loop after waiting".into()),
                );
            } else {
                self.error(
                    codes::USE_OF_TRANSFERRED_RESOURCE,
                    consumed.at,
                    format!("use of transferred resource `{name}`"),
                    cause,
                    Some(
                        "transfer it outside the loop, or leave the loop after transferring it"
                            .into(),
                    ),
                );
            }
        }
    }

    /// Records what reaches the next turn once the body is checked: its end,
    /// unless it never gets there, and every `continue`.
    pub(super) fn end_loop_body(&mut self, body_returns: bool, span: Span) {
        let Some(frame) = self.loops.last() else {
            return;
        };
        let mut edges: Vec<_> = frame
            .continues
            .iter()
            .map(|state| state.written().clone())
            .collect();
        if !body_returns && !self.flow_state.is_dead() {
            edges.push(self.flow_state.written().clone());
            let moves = self.scopes.move_snapshot();
            if let Some(frame) = self.loops.last_mut() {
                frame.turn_moves.push(moves);
            }
        }
        // The step, or the next turn, follows every one of them.
        let ends = &self.loops.last().expect("checked above").turn_moves;
        self.scopes.join_values(ends);
        let back_edge = (!edges.is_empty()).then(|| self.join_written(&edges, span));
        // What holds there is what holds on each of those paths.
        let frame = self.loops.last().expect("checked above");
        let (entry, mut ends) = (frame.entry.clone(), frame.continues.clone());
        if !ends.is_empty() {
            if !body_returns {
                ends.push(self.flow_state.checkpoint());
            }
            self.join_flow_states(&entry, &ends, span);
        }
        // What runs next, the step, is checked on top of it.
        self.flow_state
            .set_written(back_edge.clone().unwrap_or_default());
        let reaches = back_edge.is_some();
        self.loops.last_mut().expect("checked above").back_edge = back_edge;
        self.flow_state.set_dead(!reaches);
    }

    /// Takes the step's writes into the back edge.
    pub(super) fn end_loop_step(&mut self) {
        let written = self.flow_state.written().clone();
        if let Some(frame) = self.loops.last_mut()
            && let Some(back_edge) = &mut frame.back_edge
        {
            *back_edge = written;
        }
    }

    pub(super) fn record_jump(&mut self, leaves_loop: bool) {
        if self.loop_depth == 0 {
            return;
        }
        let state = self.flow_state.checkpoint();
        let moves = self.scopes.move_snapshot();
        if let Some(frame) = self.loops.last_mut() {
            if leaves_loop {
                frame.breaks.push(state);
                frame.break_moves.push(moves);
            } else {
                frame.continues.push(state);
                frame.turn_moves.push(moves);
            }
        }
        self.flow_state.set_dead(true);
    }

    /// Notes a write to `path` for the loops that rely on it or on a place
    /// reached through it.
    pub(super) fn record_loop_write(&mut self, path: &FlowPath, value: Option<Type>) {
        let mut writes = Vec::new();
        for frame in &self.loops {
            for fact in &frame.facts {
                if fact == path {
                    writes.push((fact.clone(), value));
                } else if FlowState::replaces(path, fact) {
                    writes.push((fact.clone(), None));
                }
            }
        }
        for (fact, value) in writes {
            self.flow_state.record_write(fact, value);
        }
        self.record_try_write(path, value);
    }

    fn record_try_write(&mut self, path: &FlowPath, value: Option<Type>) {
        let mut writes = Vec::new();
        for (frame, try_frame) in self.tries.iter().enumerate() {
            for (fact, narrowed) in &try_frame.facts {
                if fact == path {
                    writes.push((frame, fact.clone(), value.map(|ty| (*narrowed, ty))));
                } else if FlowState::replaces(path, fact) {
                    writes.push((frame, fact.clone(), None));
                }
            }
        }
        for (frame, fact, types) in writes {
            let keeps = types.is_some_and(|(narrowed, written)| {
                self.assignable_relation(narrowed, written).unwrap_or(false)
            });
            self.tries[frame].touched.insert(fact.clone());
            if !keeps {
                self.tries[frame].broken.push(fact);
            }
        }
    }

    /// Drops what is known about `path` and the places reached through it,
    /// except `preserved`, after something that may have changed them.
    pub(super) fn invalidate_facts(&mut self, path: &FlowPath, preserved: &[FlowPath]) {
        self.flow_state.invalidate_preserving(path, preserved);
        // The place itself cannot be rebound from elsewhere, so only what is
        // reached through it is lost to the loops and handlers around.
        self.record_loss(|fact| FlowState::replaces(path, fact) && !preserved.contains(fact));
    }

    /// [`Self::invalidate_facts`] for a value handed to a call. The call can
    /// change what the value reaches, but cannot rebind the local that holds
    /// it, so a local known not to be null stays so.
    pub(super) fn invalidate_passed_to_call(&mut self, path: &FlowPath, preserved: &[FlowPath]) {
        let not_null = self.flow_state.declared(path).filter(|declared| {
            declared.nullable
                && !path.is_projection()
                && self
                    .flow_state
                    .current(path)
                    .is_some_and(|current| !current.nullable)
        });
        self.invalidate_facts(path, preserved);
        if let Some(declared) = not_null {
            self.flow_state
                .restore_fact(path.clone(), declared.without_null());
        }
    }

    /// Drops what is known of every place reached through an object, after
    /// other code ran. It cannot rebind a local, so those stay.
    pub(super) fn forget_projected_facts(&mut self) {
        self.flow_state.clear_projections();
        self.record_loss(FlowPath::is_projection);
    }

    /// Drops every narrowing, after something that may have changed any.
    pub(super) fn forget_facts(&mut self) {
        self.flow_state.clear_refinements();
        self.record_loss(FlowPath::is_projection);
    }

    fn record_loss(&mut self, lost: impl Fn(&FlowPath) -> bool) {
        for frame in &self.loops {
            for fact in frame.facts.iter().filter(|fact| lost(fact)) {
                self.flow_state.record_write(fact.clone(), None);
            }
        }
        for frame in &mut self.tries {
            for (fact, _) in frame.facts.iter().filter(|(fact, _)| lost(fact)) {
                frame.touched.insert(fact.clone());
                frame.broken.push(fact.clone());
            }
        }
    }

    /// Joins the moves of alternative branches. One that never reaches what
    /// follows is left out, and remembered for where its path does lead.
    pub(super) fn join_branch_moves(&mut self, branches: &[(MoveSnapshot, Exit)]) {
        let mut reaching = Vec::new();
        for (moves, exit) in branches {
            match exit {
                Exit::Falls => reaching.push(moves.clone()),
                Exit::Returns => self.leave_moves(moves),
                Exit::Jumps => {
                    self.leave_moves(moves);
                    if let Some(frame) = self.loops.last_mut() {
                        frame.left_moves.push(moves.clone());
                    }
                }
            }
        }
        // Nothing follows: what comes next is unreachable, and stays strict.
        if reaching.is_empty() {
            reaching.extend(branches.iter().map(|(moves, _)| moves.clone()));
        }
        self.scopes.join_moves(&reaching);
    }

    fn leave_moves(&mut self, moves: &MoveSnapshot) {
        for frame in &mut self.tries {
            frame.left_moves.push(moves.clone());
        }
    }

    /// How the branch just checked was left.
    pub(super) fn branch_exit(&self, returns: bool) -> Exit {
        if returns {
            Exit::Returns
        } else if self.flow_state.is_dead() {
            Exit::Jumps
        } else {
            Exit::Falls
        }
    }

    pub(super) fn loop_jumps(&self) -> (usize, usize) {
        self.loops
            .last()
            .map_or((0, 0), |frame| (frame.breaks.len(), frame.continues.len()))
    }

    /// Adds what a `finally` wrote to the jumps that ran it on their way out,
    /// and takes from them what it may have changed. `ran` followed it.
    pub(super) fn apply_finally_writes(
        &mut self,
        since: (usize, usize),
        written: &HashMap<FlowPath, Option<Type>>,
        ran: &TryFrame,
    ) {
        if let Some(frame) = self.loops.last_mut() {
            let facts = &frame.facts;
            let kept = |path: &FlowPath| {
                facts.contains(path) && !written.contains_key(path)
                    || !ran.touched(path) && ran.facts.iter().any(|(fact, _)| fact == path)
            };
            for state in frame
                .breaks
                .iter_mut()
                .skip(since.0)
                .chain(frame.continues.iter_mut().skip(since.1))
            {
                for (path, _) in state.narrowed() {
                    if !kept(&path) {
                        state.invalidate(&path);
                    }
                }
                for (path, ty) in written {
                    state.record_write(path.clone(), *ty);
                }
            }
        }
    }

    /// What was written along any of several paths. A place one of them did
    /// not write keeps what the others wrote to it.
    pub(super) fn join_written(
        &mut self,
        paths: &[HashMap<FlowPath, Option<Type>>],
        span: Span,
    ) -> HashMap<FlowPath, Option<Type>> {
        let mut all: BTreeMap<&FlowPath, Vec<Option<Type>>> = BTreeMap::new();
        for written in paths {
            for (path, ty) in written {
                all.entry(path).or_default().push(*ty);
            }
        }
        all.into_iter()
            .map(|(path, types)| {
                let types: Option<Vec<Type>> = types.into_iter().collect();
                let joined = types.map(|mut types| {
                    // `join_types` keeps one `null` apart from the value it
                    // may replace.
                    types.dedup();
                    match types[..] {
                        [one] => one,
                        _ => self.join_types(types, span),
                    }
                });
                let joined = joined.filter(|ty| ty.base != Base::Unknown);
                (path.clone(), joined)
            })
            .collect()
    }

    fn speculation_mark(&self) -> Mark {
        Mark {
            diagnostics: self.sink.len(),
            references: self.resolved_semantic_references.len(),
            classes: self.classes.len(),
            local_classes: self.local_class_names.len(),
            obligations: self.obligations.len(),
            parallel_calls: self.parallel_calls.len(),
            cleanup_calls: self.protected_cleanup_calls.len(),
            thread_runs: self.thread_run_callables.len(),
            key_types: self.pending_key_types.len(),
            mutex_callbacks: self.mutex_callbacks.len(),
            overrides: self.override_pending.len(),
            throws: self.pending_throws.len(),
            type_entries: self.decl_type_entries.len(),
            signature_checks: self.pending_signature_checks.len(),
            captures: self.capture_stack.iter().map(Vec::len).collect(),
            refined_reads: self.refined_reads.clone(),
            literal_reads: self.literal_declared_reads.clone(),
            narrowed_literals: self.narrowed_literals.clone(),
            moves: self.scopes.move_snapshot(),
        }
    }

    /// Forgets what a check added since `mark`. Diagnostics stay: there are
    /// no errors among them, and a warning repeated is reported once.
    fn rewind(&mut self, mark: Mark) {
        for reference in self.resolved_semantic_references.drain(mark.references..) {
            self.semantic_reference_at.remove(&reference.span);
        }
        self.classes.truncate(mark.classes);
        self.local_class_names.truncate(mark.local_classes);
        self.obligations.truncate(mark.obligations);
        self.parallel_calls.truncate(mark.parallel_calls);
        self.protected_cleanup_calls.truncate(mark.cleanup_calls);
        self.thread_run_callables.truncate(mark.thread_runs);
        self.pending_key_types.truncate(mark.key_types);
        self.mutex_callbacks.truncate(mark.mutex_callbacks);
        self.override_pending.truncate(mark.overrides);
        self.pending_throws.truncate(mark.throws);
        self.decl_type_entries.truncate(mark.type_entries);
        self.pending_signature_checks
            .truncate(mark.signature_checks);
        for (captures, len) in self.capture_stack.iter_mut().zip(mark.captures) {
            captures.truncate(len);
        }
        self.refined_reads = mark.refined_reads;
        self.literal_declared_reads = mark.literal_reads;
        self.narrowed_literals = mark.narrowed_literals;
        self.scopes.restore_moves(&mark.moves);
    }
}
