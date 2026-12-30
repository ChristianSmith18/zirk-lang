//! Block scanning: a loop whose turns only compare the next element of an array
//! with a value that does not change, and step by one, goes through several
//! elements at once while it can.
//!
//! The loop is read by following what one turn does, whatever its spelling. A
//! turn that comes back to the header may only pass tests of the index against
//! a bound and one test of the element, move the index by one and poll. Every
//! other way out of the turn, raising included, is left to the loop itself.
//!
//! Only a loop with a bound on the index is taken. It stays, and its first
//! turns are copied ahead of it, leaving by its own exits. After them, blocks
//! look at a block of elements when all of it is inside the array and inside
//! every bound, move the index past the leading ones that pass the test, and
//! poll. At the first that does not, or near an
//! edge, the loop runs as written from there, so what it does, raises and reads
//! afterwards is unchanged. An element is only ever skipped after it was read
//! and passed, and another thread may write it at any time as before.

use std::collections::{HashMap, HashSet};

use zirk_diagnostics::Span;

use crate::dominators::Dominators;
use crate::ir::*;

/// The most ways through one turn that are followed, and the most blocks on
/// one of them: a longer loop is not a scan.
const PATHS: usize = 16;
const LENGTH: usize = 32;

/// The turns copied ahead of the first block of elements. A scan that ends
/// within them does exactly what the loop does, and costs nothing more.
const COPIED_TURNS: i128 = 4;

/// What a value of the loop's body stands for in the turn being followed.
#[derive(Clone, PartialEq)]
enum Sym {
    /// The same in every turn.
    Fixed(Fixed),
    /// What a variable the loop writes held when the turn began.
    Start(SlotId),
    Stepped(SlotId, i64),
    /// The element at the index the turn began with.
    Element(SlotId),
    Test(Test, bool),
    /// A check that cannot fail while the index is inside the array.
    Never,
    /// Whether a value equals itself: false only for a `NaN`.
    SelfEqual(Box<Sym>),
    NotSelfEqual(Box<Sym>),
}

/// A value the loop does not change, as it is computed again outside it.
#[derive(Clone, PartialEq)]
enum Fixed {
    Slot(SlotId, IrType),
    Constant(InstKind, IrType),
    Length(SlotId, IrType),
    Cast(Box<Fixed>, IrType),
}

#[derive(Clone, PartialEq)]
enum Test {
    /// `index op bound`.
    Bound(SlotId, BinaryOp, Fixed),
    /// `array[index] op value`.
    Element(SlotId, SlotId, BinaryOp, Fixed),
}

/// One turn that comes back to the header.
#[derive(Clone)]
struct Turn {
    values: HashMap<ValueId, Sym>,
    slots: HashMap<SlotId, Sym>,
    assumed: Vec<(Test, bool)>,
    /// Variables read before this turn wrote them.
    carried: HashSet<SlotId>,
    /// The index and the array the turn's checks and accesses name.
    indexed: Vec<(SlotId, SlotId)>,
    unequal_nan: Vec<Sym>,
    visited: Vec<BlockId>,
}

struct Scan {
    header: BlockId,
    body: HashSet<BlockId>,
    index: SlotId,
    down: bool,
    array: SlotId,
    array_ty: IrType,
    lanes: u32,
    op: BinaryOp,
    value: Fixed,
    bounds: Vec<(BinaryOp, Fixed, bool)>,
    span: Span,
    /// Whether another loop goes around this one.
    nested: bool,
}

/// Elements one block holds: 32 bytes of them, and no more than 16.
fn lanes(element: IrType) -> Option<u32> {
    match element {
        IrType::Int(width) if width.bits() <= 64 => Some((256 / width.bits()).min(16)),
        IrType::Float(FloatWidth::F32) => Some(8),
        IrType::Float(FloatWidth::F64) => Some(4),
        _ => None,
    }
}

fn flipped(op: BinaryOp) -> BinaryOp {
    use BinaryOp::*;
    match op {
        Lt => Gt,
        LtEq => GtEq,
        Gt => Lt,
        GtEq => LtEq,
        other => other,
    }
}

/// The comparison that holds when `op` does not, for values that are ordered.
fn negated(op: BinaryOp) -> BinaryOp {
    use BinaryOp::*;
    match op {
        Eq => NotEq,
        NotEq => Eq,
        Lt => GtEq,
        LtEq => Gt,
        Gt => LtEq,
        GtEq => Lt,
        other => other,
    }
}

/// The blocks of the loop that `latches` close at `header`.
fn body_of(
    header: BlockId,
    latches: &[BlockId],
    predecessors: &HashMap<BlockId, Vec<BlockId>>,
) -> HashSet<BlockId> {
    let mut body = HashSet::from([header]);
    let mut pending = latches.to_vec();
    while let Some(block) = pending.pop() {
        if body.insert(block) {
            pending.extend(predecessors.get(&block).into_iter().flatten());
        }
    }
    body
}

struct Reader<'a> {
    function: &'a Function,
    at: HashMap<BlockId, &'a Block>,
    header: BlockId,
    body: &'a HashSet<BlockId>,
    written: HashSet<SlotId>,
    /// Variables some way through a turn reads before writing them.
    carried: HashSet<SlotId>,
    found: Vec<Turn>,
    paths: usize,
}

impl Reader<'_> {
    /// Follows `turn` from `block` to every way the turn can end. `None` when
    /// the loop does something a scan does not.
    fn follow(&mut self, block: BlockId, mut turn: Turn) -> Option<()> {
        if block == self.header && !turn.visited.is_empty() {
            self.found.push(turn);
            return Some(());
        }
        if !self.body.contains(&block) {
            return Some(());
        }
        if turn.visited.contains(&block) || turn.visited.len() >= LENGTH {
            return None;
        }
        turn.visited.push(block);
        let block = *self.at.get(&block)?;
        for instruction in &block.instructions {
            let value = self.step(instruction, &mut turn)?;
            if let Some(result) = instruction.result {
                turn.values.insert(result, value?);
            }
        }
        match block.terminator.as_ref()? {
            Terminator::Jump(target) => self.follow(*target, turn),
            Terminator::Branch {
                condition,
                then_block,
                else_block,
            } => match turn.values.get(&condition.0)?.clone() {
                Sym::Never => self.follow(*else_block, turn),
                Sym::NotSelfEqual(value) => {
                    turn.unequal_nan.push(*value);
                    self.follow(*else_block, turn)
                }
                Sym::Fixed(Fixed::Constant(InstKind::ConstBool(holds), _)) => {
                    self.follow(if holds { *then_block } else { *else_block }, turn)
                }
                Sym::Test(test, negate) => {
                    if let Some((_, holds)) = turn.assumed.iter().find(|(known, _)| *known == test)
                    {
                        let next = if *holds != negate {
                            *then_block
                        } else {
                            *else_block
                        };
                        return self.follow(next, turn);
                    }
                    self.paths += 1;
                    if self.paths > PATHS {
                        return None;
                    }
                    let mut other = turn.clone();
                    turn.assumed.push((test.clone(), !negate));
                    other.assumed.push((test, negate));
                    self.follow(*then_block, turn)?;
                    self.follow(*else_block, other)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// What `instruction` produces in `turn`; the outer `None` refuses the loop.
    fn step(&mut self, instruction: &Instruction, turn: &mut Turn) -> Option<Option<Sym>> {
        let ty = instruction.ty;
        let value_of = |turn: &Turn, operand: Operand| turn.values.get(&operand.0).cloned();
        let produced = match &instruction.kind {
            InstKind::SafepointPoll => None,
            InstKind::Load(slot) => Some(match turn.slots.get(slot) {
                Some(value) => value.clone(),
                None if self.written.contains(slot) => {
                    self.carried.insert(*slot);
                    turn.carried.insert(*slot);
                    Sym::Start(*slot)
                }
                None => Sym::Fixed(Fixed::Slot(*slot, ty)),
            }),
            InstKind::Store(slot, value) => {
                let value = value_of(turn, *value)?;
                turn.slots.insert(*slot, value);
                None
            }
            kind @ (InstKind::ConstInt(_) | InstKind::ConstBool(_) | InstKind::ConstFloat(..)) => {
                Some(Sym::Fixed(Fixed::Constant(kind.clone(), ty)))
            }
            InstKind::IntCast(operand) => match value_of(turn, *operand)? {
                Sym::Fixed(value) => Some(Sym::Fixed(Fixed::Cast(Box::new(value), ty))),
                _ => return None,
            },
            InstKind::ArrayLength(array) => match value_of(turn, *array)? {
                Sym::Fixed(Fixed::Slot(slot, _)) => Some(Sym::Fixed(Fixed::Length(slot, ty))),
                _ => return None,
            },
            InstKind::IndexOutside { receiver, index } => {
                self.element_of(turn, *receiver, *index)?;
                Some(Sym::Never)
            }
            InstKind::ArrayListLoad { receiver, index }
            | InstKind::ArrayLoadInBounds { receiver, index } => {
                Some(Sym::Element(self.element_of(turn, *receiver, *index)?))
            }
            InstKind::CheckedArithmetic {
                op: BinaryOp::Add | BinaryOp::Sub,
                left,
                right,
                ..
            } => match (value_of(turn, *left)?, value_of(turn, *right)?) {
                (Sym::Start(_), other) | (other, Sym::Start(_)) if one(&other).is_some() => {
                    Some(Sym::Never)
                }
                _ => return None,
            },
            InstKind::Unary {
                op: UnaryOp::Not,
                operand,
            } => Some(match value_of(turn, *operand)? {
                Sym::Test(test, negate) => Sym::Test(test, !negate),
                Sym::SelfEqual(value) => Sym::NotSelfEqual(value),
                _ => return None,
            }),
            InstKind::Binary { op, left, right } => {
                let (op, left, right) = (*op, value_of(turn, *left)?, value_of(turn, *right)?);
                use BinaryOp::*;
                Some(match (op, left, right) {
                    (Add, Sym::Start(slot), other) | (Add, other, Sym::Start(slot))
                        if one(&other).is_some() =>
                    {
                        Sym::Stepped(slot, one(&other)?)
                    }
                    (Sub, Sym::Start(slot), other) if one(&other).is_some() => {
                        Sym::Stepped(slot, -one(&other)?)
                    }
                    (Eq, left, right)
                        if left == right && matches!(left, Sym::Element(_) | Sym::Fixed(_)) =>
                    {
                        Sym::SelfEqual(Box::new(left))
                    }
                    (
                        Eq | NotEq | Lt | LtEq | Gt | GtEq,
                        Sym::Element(array),
                        Sym::Fixed(value),
                    ) => {
                        let index = turn.indexed.last()?.0;
                        Sym::Test(Test::Element(index, array, op, value), false)
                    }
                    (
                        Eq | NotEq | Lt | LtEq | Gt | GtEq,
                        Sym::Fixed(value),
                        Sym::Element(array),
                    ) => {
                        let index = turn.indexed.last()?.0;
                        Sym::Test(Test::Element(index, array, flipped(op), value), false)
                    }
                    (Lt | LtEq | Gt | GtEq, Sym::Start(index), Sym::Fixed(bound)) => {
                        Sym::Test(Test::Bound(index, op, bound), false)
                    }
                    (Lt | LtEq | Gt | GtEq, Sym::Fixed(bound), Sym::Start(index)) => {
                        Sym::Test(Test::Bound(index, flipped(op), bound), false)
                    }
                    _ => return None,
                })
            }
            _ => return None,
        };
        Some(produced)
    }

    /// The array of an access at the index the turn began with.
    fn element_of(&self, turn: &mut Turn, receiver: Operand, index: Operand) -> Option<SlotId> {
        match (turn.values.get(&receiver.0)?, turn.values.get(&index.0)?) {
            (Sym::Fixed(Fixed::Slot(array, IrType::Array(_))), Sym::Start(index)) => {
                let (array, index) = (*array, *index);
                turn.indexed.push((index, array));
                Some(array)
            }
            _ => None,
        }
    }

    /// The scan the loop is, when it is one.
    fn scan(&mut self, array_types: &[IrType], span: Span) -> Option<Scan> {
        let empty = Turn {
            values: HashMap::new(),
            slots: HashMap::new(),
            assumed: Vec::new(),
            carried: HashSet::new(),
            indexed: Vec::new(),
            unequal_nan: Vec::new(),
            visited: Vec::new(),
        };
        self.follow(self.header, empty)?;
        let [turn] = self.found.as_slice() else {
            return None;
        };
        let mut element = None;
        let mut bounds = Vec::new();
        let mut indexes = HashSet::new();
        for (test, holds) in &turn.assumed {
            match test {
                Test::Element(index, array, op, value) => {
                    let op = if *holds { *op } else { negated(*op) };
                    indexes.insert(*index);
                    if element.replace((*array, op, value.clone())).is_some() {
                        return None;
                    }
                }
                Test::Bound(index, op, bound) => {
                    indexes.insert(*index);
                    bounds.push((*op, bound.clone(), *holds));
                }
            }
        }
        let (array, op, value) = element?;
        let mut indexes = indexes.into_iter();
        let (index, None) = (indexes.next()?, indexes.next()) else {
            return None;
        };
        let down = match turn.slots.get(&index)? {
            Sym::Stepped(from, step) if *from == index => *step < 0,
            _ => return None,
        };
        if self.function.slot(index)?.ty != IrType::Int(IntWidth::I64)
            || turn.indexed.iter().any(|&at| at != (index, array))
            || self.carried.iter().any(|&slot| slot != index)
        {
            return None;
        }
        // Only the value the element is compared with may be tested for a
        // `NaN`: a block stops at any element or value that is one.
        if turn
            .unequal_nan
            .iter()
            .any(|tested| *tested != Sym::Element(array) && *tested != Sym::Fixed(value.clone()))
        {
            return None;
        }
        // What the turns skipped would have written must not be read anywhere
        // else.
        let read_outside = self
            .function
            .blocks
            .iter()
            .filter(|block| !self.body.contains(&block.id))
            .flat_map(|block| &block.instructions)
            .any(|instruction| {
                matches!(instruction.kind, InstKind::Load(slot)
                    if slot != index && self.written.contains(&slot))
            });
        if read_outside {
            return None;
        }
        // The turns are copied, so nothing outside them may use their values.
        let produced = self
            .function
            .blocks
            .iter()
            .filter(|block| self.body.contains(&block.id))
            .flat_map(|block| &block.instructions)
            .filter_map(|instruction| instruction.result)
            .collect::<HashSet<_>>();
        let used_outside = self
            .function
            .blocks
            .iter()
            .filter(|block| !self.body.contains(&block.id))
            .any(|block| {
                let condition = matches!(
                    &block.terminator,
                    Some(Terminator::Branch { condition, .. }) if produced.contains(&condition.0)
                );
                condition
                    || block.instructions.iter().any(|instruction| {
                        instruction
                            .kind
                            .clone()
                            .operands_mut()
                            .iter()
                            .any(|operand| produced.contains(&operand.0))
                    })
            });
        if used_outside {
            return None;
        }
        let array_ty = self.function.slot(array)?.ty;
        let IrType::Array(id) = array_ty else {
            return None;
        };
        let element = *array_types.get(id as usize)?;
        // A bound is only known to hold up to the far end of a block when the
        // index moves towards it.
        let towards = |&(op, _, holds): &(BinaryOp, Fixed, bool)| {
            let op = if holds { op } else { negated(op) };
            matches!(op, BinaryOp::Lt | BinaryOp::LtEq) != down
        };
        if !bounds.iter().all(towards) {
            return None;
        }
        Some(Scan {
            header: self.header,
            body: self.body.clone(),
            index,
            down,
            array,
            array_ty,
            lanes: lanes(element)?,
            op,
            value,
            bounds,
            span,
            nested: false,
        })
    }
}

/// The step of one a constant is.
fn one(value: &Sym) -> Option<i64> {
    match value {
        Sym::Fixed(Fixed::Constant(InstKind::ConstInt(by @ (1 | -1)), _)) => Some(*by as i64),
        _ => None,
    }
}

/// The loops of `function` that are scans.
fn scans(function: &Function, array_types: &[IrType]) -> Vec<Scan> {
    let compares = function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .any(|instruction| {
            matches!(
                instruction.kind,
                InstKind::ArrayListLoad { .. } | InstKind::ArrayLoadInBounds { .. }
            )
        });
    if !compares {
        return Vec::new();
    }
    let dominators = Dominators::new(function);
    let mut predecessors: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
    let mut latches: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
    for block in &function.blocks {
        if !dominators.is_reachable(block.id) {
            continue;
        }
        let targets = block.terminator.iter().flat_map(Terminator::successors);
        for target in targets {
            predecessors.entry(target).or_default().push(block.id);
            if dominators.dominates(target, block.id) {
                latches.entry(target).or_default().push(block.id);
            }
        }
    }
    let at = function
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect::<HashMap<_, _>>();
    let bodies = latches
        .iter()
        .map(|(&header, latches)| (header, body_of(header, latches, &predecessors)))
        .collect::<HashMap<_, _>>();
    function
        .blocks
        .iter()
        .filter(|block| block.id != function.entry)
        .filter_map(|header| {
            let body = body_of(header.id, latches.get(&header.id)?, &predecessors);
            let written = body
                .iter()
                .flat_map(|id| &at[id].instructions)
                .filter_map(|instruction| match instruction.kind {
                    InstKind::Store(slot, _) => Some(slot),
                    _ => None,
                })
                .collect();
            let span = body
                .iter()
                .flat_map(|id| &at[id].instructions)
                .find(|instruction| {
                    matches!(
                        instruction.kind,
                        InstKind::ArrayListLoad { .. } | InstKind::ArrayLoadInBounds { .. }
                    )
                })?
                .span;
            Reader {
                function,
                at: at.clone(),
                header: header.id,
                body: &body,
                written,
                carried: HashSet::new(),
                found: Vec::new(),
                paths: 1,
            }
            .scan(array_types, span)
            .map(|mut scan| {
                scan.nested = bodies
                    .iter()
                    .any(|(&other, body)| other != header.id && body.contains(&header.id));
                scan
            })
        })
        .collect()
}

/// Writes the blocks of one scan.
struct Writer<'a> {
    function: &'a mut Function,
    next_value: u32,
    next_block: u32,
    instructions: Vec<Instruction>,
    span: Span,
}

impl Writer<'_> {
    fn block(&mut self) -> BlockId {
        self.next_block += 1;
        BlockId(self.next_block - 1)
    }

    fn emit(&mut self, kind: InstKind, ty: IrType) -> Operand {
        let value = ValueId(self.next_value);
        self.next_value += 1;
        self.instructions.push(Instruction {
            result: Some(value),
            kind,
            ty,
            span: self.span,
        });
        Operand(value)
    }

    fn effect(&mut self, kind: InstKind) {
        self.instructions.push(Instruction {
            result: None,
            kind,
            ty: IrType::Void,
            span: self.span,
        });
    }

    fn end(&mut self, id: BlockId, terminator: Terminator) {
        self.function.blocks.push(Block {
            id,
            instructions: std::mem::take(&mut self.instructions),
            terminator: Some(terminator),
        });
    }

    fn integer(&mut self, value: i128) -> Operand {
        self.emit(InstKind::ConstInt(value), IrType::Int(IntWidth::I64))
    }

    fn binary(&mut self, op: BinaryOp, left: Operand, right: Operand, ty: IrType) -> Operand {
        self.emit(InstKind::Binary { op, left, right }, ty)
    }

    fn fixed(&mut self, value: &Fixed) -> (Operand, IrType) {
        match value {
            Fixed::Slot(slot, ty) => (self.emit(InstKind::Load(*slot), *ty), *ty),
            Fixed::Constant(kind, ty) => (self.emit(kind.clone(), *ty), *ty),
            Fixed::Length(slot, ty) => {
                let array_ty = self.function.slots[slot.0 as usize].ty;
                let array = self.emit(InstKind::Load(*slot), array_ty);
                (self.emit(InstKind::ArrayLength(array), *ty), *ty)
            }
            Fixed::Cast(value, ty) => {
                let (value, _) = self.fixed(value);
                (self.emit(InstKind::IntCast(value), *ty), *ty)
            }
        }
    }

    /// Goes on to a new block when `condition` is `holds`, and to the loop
    /// otherwise; returns the new block.
    fn test(&mut self, id: BlockId, condition: Operand, holds: bool, header: BlockId) -> BlockId {
        let next = self.block();
        let (then_block, else_block) = if holds {
            (next, header)
        } else {
            (header, next)
        };
        self.end(
            id,
            Terminator::Branch {
                condition,
                then_block,
                else_block,
            },
        );
        next
    }

    fn write(&mut self, scan: &Scan) -> BlockId {
        const I64: IrType = IrType::Int(IntWidth::I64);
        self.span = scan.span;
        let lanes = i128::from(scan.lanes);
        let start = self.block();

        // The whole block is inside the array, and the index is not negative.
        let index = self.emit(InstKind::Load(scan.index), I64);
        let least = self.integer(if scan.down { lanes - 1 } else { 0 });
        let from = self.binary(BinaryOp::GtEq, index, least, IrType::Boolean);
        let mut current = self.test(start, from, true, scan.header);

        let index = self.emit(InstKind::Load(scan.index), I64);
        let array = self.emit(InstKind::Load(scan.array), scan.array_ty);
        let length = self.emit(InstKind::ArrayLength(array), IrType::Int(IntWidth::U64));
        let length = self.emit(InstKind::IntCast(length), I64);
        let within = if scan.down {
            self.binary(BinaryOp::Lt, index, length, IrType::Boolean)
        } else {
            let width = self.integer(lanes);
            let last = self.binary(BinaryOp::Sub, length, width, I64);
            self.binary(BinaryOp::LtEq, index, last, IrType::Boolean)
        };
        current = self.test(current, within, true, scan.header);

        // A bound that holds at the far end of the block holds before it.
        for (op, bound, holds) in &scan.bounds {
            let index = self.emit(InstKind::Load(scan.index), I64);
            let reach = self.integer(lanes - 1);
            let toward = if scan.down {
                BinaryOp::Sub
            } else {
                BinaryOp::Add
            };
            let far = self.binary(toward, index, reach, I64);
            let (bound, _) = self.fixed(bound);
            let condition = self.binary(*op, far, bound, IrType::Boolean);
            current = self.test(current, condition, *holds, scan.header);
        }

        let array = self.emit(InstKind::Load(scan.array), scan.array_ty);
        let index = self.emit(InstKind::Load(scan.index), I64);
        let (value, _) = self.fixed(&scan.value);
        let passed = self.emit(
            InstKind::ScanBlock {
                receiver: array,
                index,
                value,
                op: scan.op,
                down: scan.down,
                lanes: scan.lanes,
            },
            I64,
        );
        let kept = self.slot("<scan>", I64);
        self.effect(InstKind::Store(kept, passed));
        let width = self.integer(lanes);
        let whole = self.binary(BinaryOp::Eq, passed, width, IrType::Boolean);
        let full = self.block();
        let part = self.block();
        self.end(
            current,
            Terminator::Branch {
                condition: whole,
                then_block: full,
                else_block: part,
            },
        );
        // A whole block moves the index by a constant, so that the next one
        // does not wait for the elements of this one to be counted.
        let width = self.integer(lanes);
        self.advance(scan, width);
        self.effect(InstKind::SafepointPoll);
        self.end(full, Terminator::Jump(start));
        let passed = self.emit(InstKind::Load(kept), I64);
        self.advance(scan, passed);
        self.end(part, Terminator::Jump(scan.header));
        start
    }

    fn advance(&mut self, scan: &Scan, by: Operand) {
        const I64: IrType = IrType::Int(IntWidth::I64);
        let index = self.emit(InstKind::Load(scan.index), I64);
        let toward = if scan.down {
            BinaryOp::Sub
        } else {
            BinaryOp::Add
        };
        let moved = self.binary(toward, index, by, I64);
        self.effect(InstKind::Store(scan.index, moved));
    }

    fn slot(&mut self, name: &str, ty: IrType) -> SlotId {
        let id = SlotId(self.function.slots.len() as u32);
        self.function.slots.push(Slot {
            name: name.to_string(),
            ty,
            span: self.span,
        });
        id
    }

    /// `turns` copies of the loop, each going on to the next where the loop
    /// would start a turn over and the last to the blocks of elements. They
    /// leave by the loop's own exits. Returns where the first one starts.
    fn peel(&mut self, scan: &Scan, start: BlockId, turns: i128) -> BlockId {
        let body = self
            .function
            .blocks
            .iter()
            .filter(|block| scan.body.contains(&block.id))
            .cloned()
            .collect::<Vec<_>>();
        let mut next = start;
        for _ in 0..turns {
            let blocks = body
                .iter()
                .map(|block| (block.id, self.block()))
                .collect::<HashMap<_, _>>();
            let mut values = HashMap::new();
            for value in body
                .iter()
                .flat_map(|block| &block.instructions)
                .filter_map(|instruction| instruction.result)
            {
                values.insert(value, ValueId(self.next_value));
                self.next_value += 1;
            }
            for block in &body {
                let mut copy = block.clone();
                copy.id = blocks[&block.id];
                for instruction in &mut copy.instructions {
                    instruction.result = instruction.result.map(|value| values[&value]);
                    for operand in instruction.kind.operands_mut() {
                        if let Some(&value) = values.get(&operand.0) {
                            *operand = Operand(value);
                        }
                    }
                }
                if let Some(Terminator::Branch { condition, .. }) = &mut copy.terminator
                    && let Some(&value) = values.get(&condition.0)
                {
                    *condition = Operand(value);
                }
                for target in copy
                    .terminator
                    .iter_mut()
                    .flat_map(Terminator::successors_mut)
                {
                    if *target == scan.header {
                        *target = next;
                    } else if let Some(&copied) = blocks.get(target) {
                        *target = copied;
                    }
                }
                self.function.blocks.push(copy);
            }
            next = blocks[&scan.header];
        }
        next
    }
}

mod select;
pub(crate) use select::with_selected_scans;

/// `function` with each of its scans preceded by the blocks that go through
/// it several elements at a time, or `None` when it has none.
pub(crate) fn with_block_scans(function: &Function, array_types: &[IrType]) -> Option<Function> {
    // A scan with no bound is left as it is: its turns cost so little that
    // where it ends early, and predictably, a block costs several times what it
    // replaces. See [`select`] for where the data decides instead.
    let mut bounded = scans(function, array_types);
    bounded.retain(|scan| !scan.bounds.is_empty());
    with_scans(function, bounded)
}

fn with_scans(function: &Function, scans: Vec<Scan>) -> Option<Function> {
    if scans.is_empty() {
        return None;
    }
    let mut function = function.clone();
    let next_value = function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| instruction.result)
        .map(|value| value.0 + 1)
        .max()
        .unwrap_or(0);
    let next_block = function
        .blocks
        .iter()
        .map(|block| block.id.0 + 1)
        .max()
        .unwrap_or(0);
    let mut writer = Writer {
        function: &mut function,
        next_value,
        next_block,
        instructions: Vec::new(),
        span: scans[0].span,
    };
    for scan in &scans {
        let first_new = writer.function.blocks.len();
        let start = writer.write(scan);
        // Blocks from the first element where there is no bound: they are only
        // taken for data that asks for it.
        let turns = if scan.bounds.is_empty() {
            0
        } else {
            COPIED_TURNS
        };
        let entry = writer.peel(scan, start, turns);
        // Every way into the loop from outside it goes through the copies.
        for block in &mut writer.function.blocks[..first_new] {
            if scan.body.contains(&block.id) {
                continue;
            }
            for target in block
                .terminator
                .iter_mut()
                .flat_map(Terminator::successors_mut)
            {
                if *target == scan.header {
                    *target = entry;
                }
            }
        }
    }
    Some(function)
}
