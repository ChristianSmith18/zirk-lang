//! Two turns of an innermost loop that writes arrays, taken together: both
//! read, compute and check before either writes.
//!
//! The arrays are written afterwards in the order of the program, but for
//! writes to elements that are certainly different, so nothing can tell the two
//! from one turn after the other, as long as no read of a
//! turn should have seen one of those writes. A read that certainly reaches a
//! write still held takes its value from it, and one that may or may not reach
//! it keeps the loop as it is. A check that fails leaves for the original with
//! no array written and every variable as the two turns found it.

use super::*;

/// The most instructions a turn may have, which bounds what the pair adds.
const PAIR_SIZE: usize = 400;

/// How a loop takes two turns at a time.
pub(super) struct Pair {
    /// The blocks of a turn, in the order they run.
    body: Vec<BlockId>,
    /// The variables a turn writes that hold no reference.
    saved: Vec<SlotId>,
    /// Arrays that must not be the same: one written and one read after it.
    distinct: Vec<(SlotId, SlotId)>,
    /// The reads that take the value of a write still held: the turn and place
    /// of each, and which write of the two turns it is.
    forwarded: HashMap<(usize, Place), usize>,
    /// The variable with the array of each write.
    written: HashMap<Place, SlotId>,
    /// The order the writes held are made in.
    order: Vec<usize>,
}

/// An integer as a constant and a multiple of each of a few unknown terms.
#[derive(Default)]
struct Linear {
    constant: i128,
    atoms: Vec<(Term, i128)>,
}

impl Linear {
    fn add(&mut self, term: &Term, times: i128) -> Option<()> {
        match term {
            Term::Constant(value) => {
                self.constant = self.constant.checked_add(value.checked_mul(times)?)?;
            }
            Term::Narrow(_, inner) => self.add(inner, times)?,
            Term::Add(left, right) => {
                self.add(left, times)?;
                self.add(right, times)?;
            }
            Term::Sub(left, right) => {
                self.add(left, times)?;
                self.add(right, times.checked_neg()?)?;
            }
            Term::Mul(left, right) => match (&**left, &**right) {
                (Term::Constant(factor), other) | (other, Term::Constant(factor)) => {
                    self.add(other, times.checked_mul(*factor)?)?;
                }
                _ => self.atom(term, times)?,
            },
            _ => self.atom(term, times)?,
        }
        Some(())
    }

    fn atom(&mut self, term: &Term, times: i128) -> Option<()> {
        match self.atoms.iter_mut().find(|(atom, _)| atom == term) {
            Some((_, count)) => *count = count.checked_add(times)?,
            None => self.atoms.push((term.clone(), times)),
        }
        Some(())
    }

    fn take(&mut self, term: &Term) -> i128 {
        match self.atoms.iter().position(|(atom, _)| atom == term) {
            Some(at) => self.atoms.swap_remove(at).1,
            None => 0,
        }
    }

    fn is_constant(&self) -> bool {
        self.atoms.iter().all(|&(_, count)| count == 0)
    }
}

/// Whether two indexes of one array are the same element.
#[derive(PartialEq)]
enum Meet {
    Always,
    Never,
    Unknown,
}

/// Compares `left`, in the turn `left_turn` of a pair, with `right` in the
/// turn `right_turn`, for the loop of number `of` that counts from `start` by
/// `stride`.
fn meet(
    (left, left_turn): (&Term, usize),
    (right, right_turn): (&Term, usize),
    of: usize,
    start: Option<&Term>,
    stride: i128,
) -> Meet {
    let induction = Term::Induction(of);
    let found = (|| {
        let mut difference = Linear::default();
        difference.add(left, 1)?;
        difference.add(right, -1)?;
        // A product that holds the induction variable cannot be moved along.
        if difference
            .atoms
            .iter()
            .any(|(atom, _)| *atom != induction && atom.mentions(of))
        {
            return (left == right && left_turn == right_turn).then_some(Meet::Always);
        }
        for (term, turn, sign) in [(left, left_turn, 1), (right, right_turn, -1)] {
            let mut own = Linear::default();
            own.add(term, 1)?;
            let ahead = own.take(&induction).checked_mul(stride)?;
            difference.constant += ahead.checked_mul(sign * turn as i128)?;
        }
        if difference.is_constant() {
            return Some(if difference.constant == 0 {
                Meet::Always
            } else {
                Meet::Never
            });
        }
        // The induction variable is never below its start.
        let count = difference.take(&induction);
        difference.add(start?, count)?;
        (difference.is_constant()
            && ((count > 0 && difference.constant > 0) || (count < 0 && difference.constant < 0)))
            .then_some(Meet::Never)
    })();
    found.unwrap_or(Meet::Unknown)
}

/// How the loop `of` of a unit can take two turns at a time, if it can.
fn pair_of(
    shape: &Shape,
    loops: &[Loop],
    of: usize,
    indexes: &HashMap<Place, (SlotId, Term)>,
    proven: &[(BlockId, ValueId, Term)],
) -> Option<Pair> {
    let k = &loops[of];
    let Term::Constant(stride) = k.stride else {
        return None;
    };
    if loops.iter().any(|other| other.parent == Some(of))
        || k.strip
            .as_ref()
            .is_some_and(|strip| strip.deferred.is_some())
        || k.turns.is_some_and(|turns| turns < 2)
    {
        return None;
    }
    let (turn, _) = ways(shape, k.header)?;
    let body = straight(shape, turn, k.header)?;
    if body.len() + 1 != k.blocks.len() {
        return None;
    }
    let instructions = || {
        body.iter().flat_map(|&id| {
            shape
                .block(id)
                .instructions
                .iter()
                .enumerate()
                .map(move |(at, i)| ((id, at), i))
        })
    };
    if body.iter().map(|&id| shape.size(id)).sum::<usize>() > PAIR_SIZE {
        return None;
    }
    // Without a check to test once, two turns together save nothing.
    let checked = body.iter().any(|&id| {
        shape.is_check(id)
            && matches!(
                shape.block(id).terminator,
                Some(Terminator::Branch { condition, .. })
                    if !proven.iter().any(|(_, value, _)| *value == condition.0)
            )
    });
    if !checked {
        return None;
    }

    let scalar = |ty: IrType| matches!(ty, IrType::Int(_) | IrType::Float(_) | IrType::Boolean);
    let mut saved = BTreeSet::new();
    for (_, instruction) in instructions() {
        if let InstKind::Store(slot, _) = instruction.kind {
            let held = &shape.function.slots[slot.0 as usize];
            if scalar(held.ty) {
                saved.insert(slot);
                continue;
            }
            // A reference cannot be put back, so it has to be a temporary of
            // the lowering that no turn reads before it writes it.
            let read_first = instructions()
                .find_map(|(_, i)| match i.kind {
                    InstKind::Load(from) if from == slot => Some(true),
                    InstKind::Store(to, _) if to == slot => Some(false),
                    _ => None,
                })
                .unwrap_or(false);
            if !held.name.starts_with('<') || read_first {
                return None;
            }
        }
    }

    // The writes of the two turns in order, and what each read finds.
    let mut writes: Vec<(SlotId, &Term, usize)> = Vec::new();
    let mut forwarded = HashMap::new();
    let mut distinct = BTreeSet::new();
    let mut written_to = HashMap::new();
    for turn in 0..2 {
        for (place, instruction) in instructions() {
            match instruction.kind {
                InstKind::ArrayListStore { value, .. } => {
                    let (array, index) = indexes.get(&place)?;
                    if !scalar(shape.producer(place.0, value)?.ty) {
                        return None;
                    }
                    written_to.insert(place, *array);
                    writes.push((*array, index, turn));
                }
                InstKind::ArrayListLoad { .. } => {
                    let (array, index) = indexes.get(&place)?;
                    for (number, &(to, at, written)) in writes.iter().enumerate().rev() {
                        if to != *array {
                            distinct.insert((to, *array));
                            continue;
                        }
                        let start = k.start.as_ref();
                        match meet((index, turn), (at, written), of, start, stride) {
                            Meet::Never => {}
                            Meet::Always => {
                                forwarded.insert((turn, place), number);
                                break;
                            }
                            Meet::Unknown => return None,
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // A write of the second turn is made next to the same one of the first,
    // where the processor can make both at once, when its element is none of
    // those written in between, whatever arrays they are in.
    let mut order = (0..writes.len()).collect::<Vec<_>>();
    let turn = writes.len() / 2;
    for second in turn..writes.len() {
        let at = |number: usize| {
            order
                .iter()
                .position(|&n| n == number)
                .expect("every write is in the order")
        };
        let (after, from) = (at(second - turn) + 1, at(second));
        let (_, index, taken) = writes[second];
        let commutes = order[after..from].iter().all(|&other| {
            let (_, at, written) = writes[other];
            let start = k.start.as_ref();
            meet((index, taken), (at, written), of, start, stride) == Meet::Never
        });
        if commutes {
            order.remove(from);
            order.insert(after, second);
        }
    }
    (!writes.is_empty()).then(|| Pair {
        order,
        written: written_to,
        body,
        saved: saved.into_iter().collect(),
        distinct: distinct.into_iter().collect(),
        forwarded,
    })
}

/// Marks every loop of a unit that can take two turns at a time.
pub(super) fn plan_pairs(
    shape: &Shape,
    loops: &mut [Loop],
    indexes: &HashMap<Place, (SlotId, Term)>,
    proven: &[(BlockId, ValueId, Term)],
) {
    for of in 0..loops.len() {
        loops[of].pair = pair_of(shape, loops, of, indexes, proven);
    }
}

/// A write to an array that waits for the checks of both turns.
struct Held {
    /// The variable with the array.
    array: SlotId,
    index: SlotId,
    value: SlotId,
    ty: IrType,
    span: Span,
}

/// Follows the values of the two turns of a pair to find the checks that need
/// no test of their own: what would make one fail leaves a `NaN` that another
/// one tests, since arithmetic on a `NaN` gives a `NaN`.
#[derive(Default)]
struct Flow {
    /// The value each variable was last given in the pair.
    held: HashMap<SlotId, ValueId>,
    /// The value that each value read from a variable is.
    same: HashMap<ValueId, ValueId>,
    /// The arithmetic each value goes into.
    into: HashMap<ValueId, Vec<ValueId>>,
    /// What each comparison compares.
    compared: HashMap<ValueId, (BinaryOp, ValueId, ValueId)>,
    negated: HashMap<ValueId, ValueId>,
    zeros: HashSet<ValueId>,
    /// The type of each value.
    types: HashMap<ValueId, IrType>,
    /// The square root taken of each value.
    roots: HashMap<ValueId, ValueId>,
    /// The flag of each check, with the value that holds a `NaN` when it
    /// fails, if there is one.
    checks: Vec<(ValueId, Option<ValueId>)>,
}

impl Flow {
    fn origin(&self, value: ValueId) -> ValueId {
        self.same.get(&value).copied().unwrap_or(value)
    }

    fn kept(&mut self, slot: SlotId, value: ValueId) {
        let value = self.origin(value);
        self.held.insert(slot, value);
    }

    fn pass(&mut self, slot: SlotId, read: ValueId) {
        if let Some(&value) = self.held.get(&slot) {
            self.same.insert(read, value);
        }
    }

    fn follow(&mut self, instruction: &Instruction) {
        let result = instruction.result;
        self.types
            .extend(result.map(|result| (result, instruction.ty)));
        let float = matches!(instruction.ty, IrType::Float(_));
        match &instruction.kind {
            InstKind::Load(slot) => self.pass(*slot, result.expect("a read has a value")),
            InstKind::Store(slot, value) => self.kept(*slot, value.0),
            InstKind::ConstFloat(_, text) if text == "0.0" => {
                self.zeros.extend(result);
            }
            InstKind::Binary { op, left, right } => {
                let result = result.expect("an operation has a value");
                let (left, right) = (self.origin(left.0), self.origin(right.0));
                match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div if float => {
                        self.into.entry(left).or_default().push(result);
                        self.into.entry(right).or_default().push(result);
                    }
                    _ => {
                        self.compared.insert(result, (*op, left, right));
                    }
                }
            }
            InstKind::Unary {
                op: UnaryOp::Not,
                operand,
            } => {
                let operand = self.origin(operand.0);
                self.negated.extend(result.map(|result| (result, operand)));
            }
            InstKind::Call { callee, args } if callee == "zirk_float_sqrt" => {
                let result = result.expect("a root has a value");
                let of = self.origin(args[0].0);
                self.into.entry(of).or_default().push(result);
                self.roots.insert(of, result);
            }
            _ => {}
        }
    }

    /// Notes the check that leaves when `flag` holds. The guard of a square
    /// root is met before the root is taken, so what it tests is found when
    /// all of the pair has been followed.
    fn check(&mut self, flag: ValueId) {
        let nan = self
            .negated
            .get(&flag)
            .and_then(|equal| self.compared.get(equal))
            .and_then(|&(op, left, right)| (op == BinaryOp::Eq && left == right).then_some(left));
        self.checks.push((flag, nan));
    }

    /// The checks of the pair that need a test: the flags of those that are
    /// not about a `NaN`, and the values the others look for one in.
    fn needed(&self) -> (Vec<ValueId>, Vec<ValueId>) {
        // What each check needs to find a `NaN` in, the guards of square roots
        // included.
        let tests = self
            .checks
            .iter()
            .map(|&(flag, nan)| {
                let root = || match self.compared.get(&flag)? {
                    &(BinaryOp::Lt, left, right) if self.zeros.contains(&right) => {
                        self.roots.get(&left).copied()
                    }
                    _ => None,
                };
                (flag, nan, nan.or_else(root))
            })
            .collect::<Vec<_>>();
        let tested = tests
            .iter()
            .filter_map(|&(_, nan, _)| nan)
            .collect::<HashSet<_>>();
        let (mut flags, mut values) = (Vec::new(), Vec::new());
        for &(flag, nan, value) in &tests {
            // A guard is covered by the test of its root, too.
            let covered = value.is_some_and(|value| {
                (nan.is_none() && tested.contains(&value)) || self.reaches(value, &tested)
            });
            if covered {
                continue;
            }
            match nan {
                Some(value) if matches!(self.types.get(&value), Some(IrType::Float(_))) => {
                    values.push(value);
                }
                _ => flags.push(flag),
            }
        }
        (flags, values)
    }

    /// Writes the test of the pair, which goes to `undo` when a check fails
    /// and to `write` otherwise.
    ///
    /// The values that must not be a `NaN` are added up and the sum is tested
    /// once. A sum is also a `NaN` when infinities of both signs meet, so one
    /// that is does not decide: each value is then tested by itself, and a
    /// program that holds infinities and never fails stays in the pair.
    fn branch(&self, writer: &mut Writer, undo: BlockId, write: BlockId) {
        let (flags, values) = self.needed();
        let mut failed = writer.value(InstKind::ConstBool(false), IrType::Boolean);
        for flag in flags {
            failed = writer.either(failed, Operand(flag));
        }
        if values.len() < 2 {
            for value in values {
                let nan = writer.is_nan(Operand(value));
                failed = writer.either(failed, nan);
            }
            writer.finish(
                Terminator::Branch {
                    condition: failed,
                    then_block: undo,
                    else_block: write,
                },
                undo,
            );
            return;
        }
        let other = writer.slot("<other>", IrType::Boolean);
        writer.effect(InstKind::Store(other, failed));
        let kept = values
            .iter()
            .map(|&value| {
                let slot = writer.slot("<tested>", self.types[&value]);
                writer.effect(InstKind::Store(slot, Operand(value)));
                slot
            })
            .collect::<Vec<_>>();
        let mut suspicious = failed;
        for ty in [FloatWidth::F32, FloatWidth::F64] {
            let mut terms = values
                .iter()
                .filter(|value| self.types[value] == IrType::Float(ty))
                .map(|&value| Operand(value))
                .collect::<Vec<_>>();
            // Added by pairs, so that no sum waits for all the others.
            while terms.len() > 1 {
                terms = terms
                    .chunks(2)
                    .map(|two| match *two {
                        [left, right] => writer.value(
                            InstKind::Binary {
                                op: BinaryOp::Add,
                                left,
                                right,
                            },
                            IrType::Float(ty),
                        ),
                        _ => two[0],
                    })
                    .collect();
            }
            if let Some(&sum) = terms.first() {
                let nan = writer.is_nan(sum);
                suspicious = writer.either(suspicious, nan);
            }
        }
        let confirm = writer.block_id();
        writer.finish(
            Terminator::Branch {
                condition: suspicious,
                then_block: confirm,
                else_block: write,
            },
            confirm,
        );
        let mut failed = writer.load(other);
        for slot in kept {
            let value = writer.load(slot);
            let nan = writer.is_nan(value);
            failed = writer.either(failed, nan);
        }
        writer.finish(
            Terminator::Branch {
                condition: failed,
                then_block: undo,
                else_block: write,
            },
            undo,
        );
    }

    /// Whether arithmetic takes `value` to one of `tested`.
    fn reaches(&self, value: ValueId, tested: &HashSet<ValueId>) -> bool {
        let mut pending = vec![value];
        let mut seen = HashSet::new();
        while let Some(value) = pending.pop() {
            for &next in self.into.get(&value).into_iter().flatten() {
                if tested.contains(&next) {
                    return true;
                }
                if seen.insert(next) {
                    pending.push(next);
                }
            }
        }
        false
    }
}

/// Writes the pairs of the loop `of` of a unit. Control enters at `entry` and
/// goes on to `rest`, the copy of its header, for what is not a pair. `bound`
/// holds where the block of turns ends, for a loop that runs in blocks.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_pair(
    writer: &mut Writer,
    plan: &Plan,
    of: usize,
    original: &[Block],
    inductions: &[SlotId],
    bound: Option<SlotId>,
    entry: BlockId,
    rest: BlockId,
) {
    let k = &plan.loops[of];
    let Some(pair) = &k.pair else {
        return;
    };
    let block = |id: BlockId| {
        original
            .iter()
            .find(|block| block.id == id)
            .expect("a block of the unit")
    };
    let saved = pair
        .saved
        .iter()
        .map(|&slot| {
            let ty = writer.function.slots[slot.0 as usize].ty;
            (slot, writer.slot("<saved>", ty))
        })
        .collect::<Vec<_>>();

    writer.current = entry;
    for &(written, read) in &pair.distinct {
        let left = writer.load(written);
        let right = writer.load(read);
        let same = writer.value(
            InstKind::Binary {
                op: BinaryOp::Identical,
                left,
                right,
            },
            IrType::Boolean,
        );
        writer.leave_if(same, rest);
    }
    let head = writer.block_id();
    writer.finish(Terminator::Jump(head), head);

    // Two turns are left, or the copy takes what there is. The difference of
    // two numbers in order is only negative when it wraps, which the second
    // test sends to the copy too.
    let turn = writer.widened(k.induction);
    let limit = match bound {
        Some(bound) => writer.widened(bound),
        None => writer.evaluate(&k.limit, inductions, None),
    };
    let within = if k.through {
        BinaryOp::LtEq
    } else {
        BinaryOp::Lt
    };
    let more = writer.compare(within, turn, limit);
    let done = writer.value(
        InstKind::Unary {
            op: UnaryOp::Not,
            operand: more,
        },
        IrType::Boolean,
    );
    writer.leave_if(done, rest);
    let Term::Constant(stride) = k.stride else {
        unreachable!("a pair has a constant stride");
    };
    let left = writer.known(BinaryOp::Sub, limit, turn);
    let needed = writer.constant(stride + i128::from(!k.through));
    let few = writer.compare(BinaryOp::Lt, left, needed);
    writer.leave_if(few, rest);

    for &(slot, copy) in &saved {
        let value = writer.load(slot);
        writer.effect(InstKind::Store(copy, value));
    }
    let mut flow = Flow::default();
    let mut held: Vec<Held> = Vec::new();
    for turn in 0..2 {
        for &id in &pair.body {
            let source = block(id);
            let mut values: HashMap<ValueId, ValueId> = HashMap::new();
            for (at, instruction) in source.instructions.iter().enumerate() {
                if instruction.kind == InstKind::SafepointPoll {
                    continue;
                }
                if let Some(&number) = pair.forwarded.get(&(turn, (id, at))) {
                    let value = writer.load(held[number].value);
                    flow.pass(held[number].value, value.0);
                    values.insert(instruction.result.expect("a read has a value"), value.0);
                    continue;
                }
                let mut copy = instruction.clone();
                if plan.unchecked.contains(&(id, at)) {
                    copy.kind = without_check(copy.kind);
                }
                for operand in copy.kind.operands_mut() {
                    operand.0 = values[&operand.0];
                }
                if let InstKind::ArrayStoreInBounds { index, value, .. } = copy.kind {
                    let InstKind::ArrayListStore { value: stored, .. } = instruction.kind else {
                        unreachable!("a held write was a checked one");
                    };
                    let ty = source
                        .instructions
                        .iter()
                        .find(|i| i.result == Some(stored.0))
                        .expect("a closed block")
                        .ty;
                    let index_slot = writer.slot("<held>", IrType::Int(IntWidth::I64));
                    let value_slot = writer.slot("<held>", ty);
                    writer.effect(InstKind::Store(index_slot, index));
                    writer.effect(InstKind::Store(value_slot, value));
                    flow.kept(value_slot, value.0);
                    held.push(Held {
                        array: pair.written[&(id, at)],
                        index: index_slot,
                        value: value_slot,
                        ty: copy.ty,
                        span: copy.span,
                    });
                    continue;
                }
                if let Some(result) = copy.result {
                    let new = writer.value_id();
                    values.insert(result, new);
                    copy.result = Some(new);
                }
                flow.follow(&copy);
                writer.instructions.push(copy);
            }
            if let Some(Terminator::Branch { condition, .. }) = source.terminator
                && !plan
                    .proven
                    .iter()
                    .any(|(_, value, _)| *value == condition.0)
            {
                flow.check(values[&condition.0]);
            }
        }
    }
    let [undo, write] = [(); 2].map(|()| writer.block_id());
    flow.branch(writer, undo, write);
    for &(slot, copy) in &saved {
        let value = writer.load(copy);
        writer.effect(InstKind::Store(slot, value));
    }
    writer.finish(Terminator::Jump(k.header), write);
    for write in pair.order.iter().map(|&number| &held[number]) {
        let receiver = writer.load(write.array);
        let index = writer.load(write.index);
        let value = writer.load(write.value);
        writer.instructions.push(Instruction {
            result: None,
            kind: InstKind::ArrayStoreInBounds {
                receiver,
                index,
                value,
            },
            ty: write.ty,
            span: write.span,
        });
    }
    if k.polls {
        writer.effect(InstKind::SafepointPoll);
    }
    let next = writer.block_id();
    writer.finish(Terminator::Jump(head), next);
}
