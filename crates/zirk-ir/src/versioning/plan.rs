//! Which loops can be versioned together, and what each proof needs.
//!
//! The unit of a proof is a counted loop with every loop inside it, when all of
//! what they index can be said before the outermost one starts. A loop that
//! cannot be such a unit leaves each loop inside it to be one of its own.

use super::*;

/// The most loops one inside another that a unit holds.
const DEPTH: usize = 3;
/// The most instructions a unit of more than one loop may have, which bounds
/// what its copy adds to the program.
const NEST_SIZE: usize = 1500;
/// The most instructions the innermost loops of a unit may add to its original
/// with versions of their own.
const FALLBACK_SIZE: usize = 750;

/// One loop of a unit.
pub(super) struct Loop {
    pub(super) header: BlockId,
    /// Its blocks, with those of the loops inside it.
    pub(super) blocks: BTreeSet<BlockId>,
    /// The loop of the unit it is directly inside.
    pub(super) parent: Option<usize>,
    pub(super) induction: SlotId,
    /// The value the induction variable is given before the loop, for an
    /// inner one. The outermost starts with whatever it holds.
    pub(super) start: Option<Term>,
    /// `true` for `<=`, `false` for `<`.
    pub(super) through: bool,
    pub(super) limit: Term,
    /// What each turn adds to the induction variable.
    pub(super) stride: Term,
    /// The most turns it can be seen to make from its constants.
    pub(super) turns: Option<i128>,
    /// Whether its copy keeps its own polls.
    pub(super) polls: bool,
    /// Set when its copy runs in blocks of turns with a poll after each.
    pub(super) strip: Option<Strip>,
    /// Set when its copy runs groups of turns side by side.
    pub(super) jam: Option<Jam>,
    /// Set when its copy takes two turns at a time.
    pub(super) pair: Option<Pair>,
}

/// How a loop is cut into blocks of turns.
pub(super) struct Strip {
    pub(super) turns: i128,
    pub(super) deferred: Option<Deferred>,
    pub(super) ahead: Option<Ahead>,
}

/// The writes of a loop that skip through arrays by a variable stride, which
/// whole blocks of turns ask for ahead of time.
pub(super) struct Ahead {
    pub(super) writes: HashSet<Place>,
    /// The size of each of their elements.
    pub(super) bytes: i128,
}

/// Finds the loops in blocks that may ask for what they write.
fn plan_ahead(shape: &Shape, loops: &mut [Loop], indexes: &HashMap<Place, (SlotId, Term)>) {
    for of in 0..loops.len() {
        let k = &loops[of];
        if k.strip.is_none()
            || k.pair.is_some()
            || matches!(k.stride, Term::Constant(_))
            || loops.iter().any(|inner| inner.parent == Some(of))
        {
            continue;
        }
        let mut sizes = BTreeSet::new();
        let mut writes = HashSet::new();
        for (&(block, at), (_, index)) in indexes {
            if !k.blocks.contains(&block) || !index.follows(of) {
                continue;
            }
            let InstKind::ArrayListStore { value, .. } = shape.block(block).instructions[at].kind
            else {
                continue;
            };
            let bits = match shape.producer(block, value).map(|value| value.ty) {
                Some(IrType::Boolean) => 8,
                Some(IrType::Int(width)) => width.bits(),
                Some(IrType::Float(width)) => width.bits(),
                _ => continue,
            };
            sizes.insert(i128::from(bits / 8));
            writes.insert((block, at));
        }
        if sizes.len() == 1
            && let Some(bytes) = sizes.pop_first()
            && let Some(strip) = &mut loops[of].strip
        {
            strip.ahead = Some(Ahead { writes, bytes });
        }
    }
}

pub(super) struct Plan {
    /// The loops of the unit, every one after the loop it is inside.
    pub(super) loops: Vec<Loop>,
    /// The array and the index of each access to prove.
    pub(super) accesses: Vec<(SlotId, Term)>,
    /// Checked operations that the proof covers: their block, the value of
    /// its flag and the term to evaluate before the unit.
    pub(super) proven: Vec<(BlockId, ValueId, Term)>,
    /// Accesses to lower without their check, as block and position in it.
    pub(super) unchecked: HashSet<Place>,
    /// Versions of loops inside the unit for its original, which runs when the
    /// proof of the unit fails.
    pub(super) fallback: Vec<Plan>,
    /// The headers of loops the copy holds as they are, to be versioned there.
    pub(super) again: Vec<BlockId>,
    /// The blocks of those loops, which keep their own polls.
    pub(super) held: BTreeSet<BlockId>,
    pub(super) span: Span,
}

impl Plan {
    /// Whether this proof leaves nothing checked that `inner`, the proof of
    /// loops inside it, would not.
    fn covers(&self, inner: &Plan) -> bool {
        inner.unchecked.is_subset(&self.unchecked)
            && inner.proven.iter().all(|(block, flag, _)| {
                self.proven
                    .iter()
                    .any(|(other, value, _)| other == block && value == flag)
            })
            && inner.loops.iter().all(|of| {
                let deferred = |of: &Loop| of.strip.as_ref().is_some_and(|s| s.deferred.is_some());
                !deferred(of)
                    || self
                        .loops
                        .iter()
                        .any(|own| own.header == of.header && deferred(own))
            })
    }
}

/// A natural loop with one latch.
pub(super) struct Natural {
    pub(super) header: BlockId,
    pub(super) latch: BlockId,
    pub(super) blocks: BTreeSet<BlockId>,
    /// The loops directly inside it.
    pub(super) children: Vec<usize>,
}

/// What is known about the loops of a function.
pub(super) struct Forest<'a> {
    pub(super) shape: Shape<'a>,
    pub(super) dominators: Dominators,
    pub(super) predecessors: HashMap<BlockId, Vec<BlockId>>,
    pub(super) loops: Vec<Natural>,
    /// The headers of every loop, those with more than one latch too.
    headers: HashSet<BlockId>,
}

/// The units of `function` that can be versioned.
pub(super) fn plans(function: &Function) -> Vec<Plan> {
    let Some((forest, roots)) = forest(function) else {
        return Vec::new();
    };
    roots.iter().flat_map(|&root| forest.best(root)).collect()
}

/// The units of the loops of `function` that `headers` start.
pub(super) fn plans_at(function: &Function, headers: &[BlockId]) -> Vec<Plan> {
    let Some((forest, _)) = forest(function) else {
        return Vec::new();
    };
    (0..forest.loops.len())
        .filter(|&of| headers.contains(&forest.loops[of].header))
        .flat_map(|of| forest.best(of))
        .collect()
}

/// The loops of `function` and the ones that are inside no other.
fn forest(function: &Function) -> Option<(Forest<'_>, Vec<usize>)> {
    if !function
        .blocks
        .iter()
        .any(|block| block.id == function.entry)
    {
        return None;
    }
    // A pointer to a variable could write it behind the proof's back. A
    // closure cannot: it holds copies.
    if function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .any(|instruction| matches!(instruction.kind, InstKind::PointerFromSlot(_)))
    {
        return None;
    }
    let shape = Shape::new(function);
    let dominators = Dominators::new(function);
    let mut predecessors: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
    let mut latches: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
    for block in &function.blocks {
        if !dominators.is_reachable(block.id) {
            continue;
        }
        for to in shape.successors(block.id) {
            predecessors.entry(to).or_default().push(block.id);
            if dominators.dominates(to, block.id) {
                latches.entry(to).or_default().push(block.id);
            }
        }
    }

    let mut loops = latches
        .iter()
        .filter_map(|(&header, latches)| {
            let &[latch] = latches.as_slice() else {
                return None;
            };
            let mut blocks = BTreeSet::from([header]);
            let mut pending = vec![latch];
            while let Some(block) = pending.pop() {
                if blocks.insert(block) {
                    pending.extend(predecessors.get(&block).into_iter().flatten().copied());
                }
            }
            Some(Natural {
                header,
                latch,
                blocks,
                children: Vec::new(),
            })
        })
        .collect::<Vec<_>>();
    // In the order of the function, so that the result does not depend on the
    // order of a hash table.
    loops.sort_by_key(|of| of.header.0);
    // A loop is directly inside the smallest other one that has its header.
    let mut roots = Vec::new();
    for inner in 0..loops.len() {
        let parent = (0..loops.len())
            .filter(|&outer| outer != inner && loops[outer].blocks.contains(&loops[inner].header))
            .min_by_key(|&outer| loops[outer].blocks.len());
        match parent {
            Some(parent) => loops[parent].children.push(inner),
            None => roots.push(inner),
        }
    }

    let forest = Forest {
        headers: latches.keys().copied().collect(),
        shape,
        dominators,
        predecessors,
        loops,
    };
    Some((forest, roots))
}

impl Forest<'_> {
    /// The largest units of the loop `of` and the loops inside it.
    fn best(&self, of: usize) -> Vec<Plan> {
        let inner = self.loops[of]
            .children
            .iter()
            .flat_map(|&child| self.best(child))
            .collect::<Vec<_>>();
        match self.unit(of, false) {
            Some(mut plan) if inner.iter().all(|own| plan.covers(own)) => {
                plan.fallback = self.fallback(&plan);
                vec![plan]
            }
            _ => match self.around_conditional(of) {
                Some(plan) => vec![plan],
                None => inner,
            },
        }
    }

    /// A unit of the loop `of` alone, when a loop inside it runs only in some
    /// turns: what that one reads cannot be tested before them. The copy holds
    /// the inner loops as they are, to be versioned there.
    fn around_conditional(&self, of: usize) -> Option<Plan> {
        let natural = &self.loops[of];
        let conditional = natural.children.iter().any(|&child| {
            !self
                .dominators
                .dominates(self.loops[child].header, natural.latch)
        });
        // The inner loops are written out twice more.
        let size = natural
            .blocks
            .iter()
            .map(|&id| self.shape.size(id))
            .sum::<usize>();
        if !conditional || size > FALLBACK_SIZE {
            return None;
        }
        let mut plan = self.unit(of, true)?;
        plan.again = natural
            .children
            .iter()
            .map(|&child| self.loops[child].header)
            .collect();
        plan.held = natural
            .children
            .iter()
            .flat_map(|&child| self.loops[child].blocks.iter().copied())
            .collect();
        // The original keeps the versions of the innermost loops.
        plan.fallback = (0..self.loops.len())
            .filter(|&inner| {
                let inner = &self.loops[inner];
                inner.children.is_empty() && natural.blocks.contains(&inner.header)
            })
            .filter_map(|inner| self.unit(inner, false))
            .collect();
        Some(plan)
    }

    /// The versions the innermost loops of a unit have on their own. A proof
    /// that fails for the unit, maybe only for turns an inner loop never makes,
    /// then costs those loops nothing.
    fn fallback(&self, unit: &Plan) -> Vec<Plan> {
        if unit.loops.len() == 1 {
            return Vec::new();
        }
        let mut room = FALLBACK_SIZE;
        unit.loops
            .iter()
            .enumerate()
            .filter(|&(of, _)| unit.loops.iter().all(|other| other.parent != Some(of)))
            // One known to be this short would never run a version.
            .filter(|(_, of)| of.turns.is_none_or(|turns| turns >= SHORT))
            .filter_map(|(_, of)| {
                let size = of.blocks.iter().map(|&id| self.shape.size(id)).sum();
                room = room.checked_sub(size)?;
                let own = self
                    .loops
                    .iter()
                    .position(|natural| natural.header == of.header)?;
                self.unit(own, false)
            })
            .collect()
    }

    /// The loop `of` and every loop inside it, each after the one it is in,
    /// with the number of that one.
    fn members(&self, of: usize) -> Option<Vec<(&Natural, Option<usize>)>> {
        let mut members = vec![(of, None, 1)];
        let mut at = 0;
        while at < members.len() {
            let (own, _, depth) = members[at];
            for &child in &self.loops[own].children {
                if depth == DEPTH {
                    return None;
                }
                members.push((child, Some(at), depth + 1));
            }
            at += 1;
        }
        Some(
            members
                .into_iter()
                .map(|(own, parent, _)| (&self.loops[own], parent))
                .collect(),
        )
    }

    /// The proof of the loop `of` with every loop inside it, or, when `alone`,
    /// of the loop by itself with those inside it left as they are.
    fn unit(&self, of: usize, alone: bool) -> Option<Plan> {
        let shape = &self.shape;
        let members = if alone {
            vec![(&self.loops[of], None)]
        } else {
            self.members(of)?
        };
        let outer = members[0].0;
        if members.len() > 1 {
            let size = outer.blocks.iter().map(|&id| shape.size(id)).sum::<usize>();
            if size > NEST_SIZE {
                return None;
            }
        }
        // A loop with more than one latch is not one the unit knows.
        let inside = outer.blocks.iter().filter(|id| self.headers.contains(id));
        if !alone && inside.count() != members.len() {
            return None;
        }

        // What each variable is written by in the unit. An instruction that
        // names a variable other than to read it counts as writing it.
        let mut writes: HashMap<SlotId, Vec<Place>> = HashMap::new();
        for &id in &outer.blocks {
            if !shape.is_closed(id) {
                return None;
            }
            for (at, instruction) in shape.block(id).instructions.iter().enumerate() {
                if !is_plain(&instruction.kind) {
                    return None;
                }
                match instruction.kind {
                    InstKind::Load(_) => {}
                    InstKind::Store(slot, _) => writes.entry(slot).or_default().push((id, at)),
                    _ => {
                        for slot in instruction.kind.slots() {
                            writes.entry(slot).or_default().push((id, at));
                        }
                    }
                }
            }
        }

        let mut counted = Vec::new();
        for &(natural, parent) in &members {
            let parent_of = parent.map(|parent| members[parent].0);
            // Every turn of the loop around it enters an inner loop, so what
            // is read for its proof is read by the program too.
            if parent_of
                .is_some_and(|around| !self.dominators.dominates(natural.header, around.latch))
            {
                return None;
            }
            counted.push(self.counted(natural, parent_of, &writes)?);
        }
        let inductions = counted
            .iter()
            .zip(&members)
            .map(|(own, (natural, _))| (own.induction, &natural.blocks))
            .collect::<Vec<_>>();
        if (1..inductions.len()).any(|k| {
            inductions[..k]
                .iter()
                .any(|&(slot, _)| slot == inductions[k].0)
        }) {
            return None;
        }
        let mut terms = Terms {
            shape,
            dominators: &self.dominators,
            writes: &writes,
            inductions,
            slots: HashMap::new(),
        };

        let mut loops: Vec<Loop> = Vec::new();
        // The values each induction variable can be seen to take.
        let mut ranges: Vec<Option<(i128, i128)>> = Vec::new();
        for (position, (own, &(natural, parent))) in counted.iter().zip(&members).enumerate() {
            let in_scope = |term: &Term| !term.mentions(position) && term.moves().is_some();
            let limit = terms
                .of(natural.header, own.bound)
                .filter(|term| in_scope(term))?;
            let InstKind::Store(_, next) = shape.block(own.step.0).instructions[own.step.1].kind
            else {
                return None;
            };
            let mut step = terms.of(own.step.0, next)?;
            if let Term::Narrow(_, narrow) = step {
                step = *narrow;
            }
            let own_value = Term::Induction(position);
            let stride = match step {
                Term::Add(left, right) if *left == own_value => *right,
                Term::Add(left, right) if *right == own_value => *left,
                _ => return None,
            };
            if stride.moves() != Some(false) || matches!(stride, Term::Constant(value) if value < 1)
            {
                return None;
            }
            let (start, begins) = match own.init {
                Some((block, at)) => {
                    let InstKind::Store(_, value) = shape.block(block).instructions[at].kind else {
                        return None;
                    };
                    let start = terms.of(block, value).filter(|term| in_scope(term))?;
                    let begins = start.range(&ranges);
                    (Some(start), begins)
                }
                None => (
                    None,
                    self.constant_on_entry(natural, own.induction)
                        .map(|value| (value, value)),
                ),
            };
            let turns = (|| {
                let (first, _) = begins?;
                let (_, end) = limit.range(&ranges)?;
                let &Term::Constant(stride) = &stride else {
                    return None;
                };
                let span = end
                    .checked_sub(first)?
                    .checked_add(i128::from(own.through))?;
                Some(span.max(0).checked_add(stride - 1)? / stride)
            })();
            ranges.push((|| {
                let (first, _) = begins?;
                let (_, end) = limit.range(&ranges)?;
                Some((first, end - i128::from(!own.through)))
            })());
            loops.push(Loop {
                header: natural.header,
                blocks: natural.blocks.clone(),
                parent,
                induction: own.induction,
                start,
                through: own.through,
                limit,
                stride,
                turns,
                polls: true,
                strip: None,
                jam: None,
                pair: None,
            });
        }

        let mut accesses = Vec::new();
        let mut unchecked = HashSet::new();
        // The variable that holds the array of each of those, which an access
        // may reach through variables that only pass it along.
        let mut arrays = HashMap::new();
        let mut indexes = HashMap::new();
        let mut proven = Vec::new();
        let wide = IrType::Int(IntWidth::I64);
        for &id in &outer.blocks {
            // Only what runs in every turn of its loop: a proof for an access
            // under a condition would read variables the loop might never
            // have touched.
            let innermost = members
                .iter()
                .filter(|(natural, _)| natural.blocks.contains(&id))
                .map(|&(natural, _)| natural)
                .min_by_key(|natural| natural.blocks.len())?;
            // Alone, the loop proves nothing of those inside it.
            let held = alone
                && self.loops[of]
                    .children
                    .iter()
                    .any(|&child| self.loops[child].blocks.contains(&id));
            if held || !self.dominators.dominates(id, innermost.latch) {
                continue;
            }
            for (at, instruction) in shape.block(id).instructions.iter().enumerate() {
                match instruction.kind {
                    InstKind::ArrayListLoad { receiver, index }
                    | InstKind::ArrayListStore {
                        receiver, index, ..
                    } => {
                        if !matches!(shape.producer(id, receiver)?.ty, IrType::Array(_))
                            || shape.producer(id, index)?.ty != wide
                        {
                            continue;
                        }
                        let array = terms.of(id, receiver);
                        let index = terms.of(id, index).filter(|t| t.moves().is_some());
                        if let (Some(Term::Variable(array)), Some(index)) = (array, index) {
                            indexes.insert((id, at), (array, index.clone()));
                            accesses.push((array, index));
                            unchecked.insert((id, at));
                            arrays.insert((id, at), array);
                        }
                    }
                    // The proof that covers the access behind this check
                    // answers it too.
                    InstKind::IndexOutside { receiver, index } => {
                        if !matches!(shape.producer(id, receiver)?.ty, IrType::Array(_))
                            || shape.producer(id, index)?.ty != wide
                        {
                            continue;
                        }
                        let array = terms.of(id, receiver);
                        let index = terms.of(id, index).filter(|t| t.moves().is_some());
                        if let (Some(Term::Variable(_)), Some(index)) = (array, index) {
                            proven.push((id, instruction.result?, index));
                        }
                    }
                    InstKind::CheckedArithmetic {
                        op,
                        left,
                        right,
                        signed,
                    } => {
                        let ty = shape.producer(id, left)?.ty;
                        if !matches!(ty, IrType::Int(width) if width.signed() == signed) {
                            continue;
                        }
                        let (Some(left), Some(right)) = (terms.of(id, left), terms.of(id, right))
                        else {
                            continue;
                        };
                        if let Some(term) =
                            combine(op, left, right, ty).filter(|t| t.moves().is_some())
                        {
                            proven.push((id, instruction.result?, term));
                        }
                    }
                    _ => {}
                }
            }
        }
        if accesses.is_empty() {
            return None;
        }

        if alone {
            // The loops inside keep their polls, so each time one of them runs
            // it polls too, and only the turns around them are counted.
            loops[0].polls = false;
            loops[0].strip = Some(Strip {
                turns: BLOCK,
                deferred: None,
                ahead: None,
            });
        } else {
            self.cut(&mut loops, &members, &writes, &unchecked, &proven);
            plan_jams(shape, &mut loops, &arrays);
            plan_pairs(shape, &mut loops, &indexes, &proven);
        }
        plan_ahead(shape, &mut loops, &indexes);
        let span = shape.block(outer.header).instructions.first()?.span;
        Some(Plan {
            loops,
            accesses,
            proven,
            unchecked,
            fallback: Vec::new(),
            again: Vec::new(),
            held: BTreeSet::new(),
            span,
        })
    }

    /// Decides where the copy of a unit polls. No more than a block of turns
    /// goes by between two polls.
    fn cut(
        &self,
        loops: &mut [Loop],
        members: &[(&Natural, Option<usize>)],
        writes: &HashMap<SlotId, Vec<Place>>,
        unchecked: &HashSet<Place>,
        proven: &[(BlockId, ValueId, Term)],
    ) {
        let children = |of: usize| {
            (of + 1..members.len())
                .filter(|&child| members[child].1 == Some(of))
                .collect::<Vec<_>>()
        };
        // How each innermost loop would test its checks by the block.
        let mut deferred = (0..loops.len())
            .map(|of| {
                if !children(of).is_empty() {
                    return None;
                }
                let natural = members[of].0;
                let own = writes
                    .iter()
                    .filter_map(|(&slot, places)| {
                        let places = places
                            .iter()
                            .copied()
                            .filter(|(block, _)| natural.blocks.contains(block))
                            .collect::<Vec<_>>();
                        (!places.is_empty()).then_some((slot, places))
                    })
                    .collect::<HashMap<_, _>>();
                Flow {
                    shape: &self.shape,
                    dominators: &self.dominators,
                    writes: &own,
                    header: natural.header,
                    latch: natural.latch,
                    users: HashMap::new(),
                    carried: HashMap::new(),
                    accumulators: BTreeSet::new(),
                }
                .deferred(&natural.blocks, unchecked, proven)
            })
            .collect::<Vec<_>>();
        if loops.len() == 1 {
            loops[0].polls = false;
            loops[0].strip = Some(Strip {
                turns: BLOCK,
                deferred: deferred.remove(0),
                ahead: None,
            });
            return;
        }

        // The turns that one run of each loop makes, its inner ones included,
        // when a block of turns can hold them all. A loop long enough to test
        // its checks by the block does that instead.
        let mut whole = vec![None; loops.len()];
        for of in (0..loops.len()).rev() {
            let inner = children(of)
                .into_iter()
                .try_fold(0, |sum, child| Some(sum + whole[child]?));
            let long = deferred[of].is_some() && loops[of].turns.is_some_and(|t| t >= SHORT);
            whole[of] = (|| {
                let total = loops[of].turns?.checked_mul(inner?.max(1))?;
                (total <= BLOCK && !long).then_some(total)
            })();
        }
        let inner = children(0)
            .into_iter()
            .try_fold(0, |sum, child| Some(sum + whole[child]?));
        if let Some(inner) = inner.filter(|&inner| inner <= BLOCK) {
            for of in loops.iter_mut() {
                of.polls = false;
            }
            loops[0].strip = Some(Strip {
                turns: BLOCK / inner.max(1),
                deferred: None,
                ahead: None,
            });
            return;
        }
        let mut pending = vec![0];
        while let Some(of) = pending.pop() {
            let mut room = BLOCK;
            for child in children(of) {
                if let Some(total) = whole[child].filter(|&total| total <= room) {
                    room -= total;
                    let blocks = loops[child].blocks.clone();
                    for inner in loops.iter_mut() {
                        if blocks.contains(&inner.header) {
                            inner.polls = false;
                        }
                    }
                } else if children(child).is_empty() {
                    loops[child].polls = false;
                    loops[child].strip = Some(Strip {
                        turns: BLOCK,
                        deferred: deferred[child].take(),
                        ahead: None,
                    });
                } else {
                    pending.push(child);
                }
            }
        }
    }
}
