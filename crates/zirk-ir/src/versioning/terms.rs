//! What the integers of a loop are, in terms of what is known before it.

use super::*;

/// The most nodes a term may have. Terms are copied and written out as trees,
/// so one that used another twice would double with every step.
pub(super) const TERM_NODES: usize = 16;

/// What an integer computed in the loop is, in terms of what is known before
/// it starts.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Term {
    /// The induction variable.
    Index,
    Constant(i128),
    /// A variable the loop does not write.
    Variable(SlotId),
    /// The length of the array held by a variable the loop does not write.
    Length(SlotId),
    Add(Box<Term>, Box<Term>),
    Sub(Box<Term>, Box<Term>),
    Mul(Box<Term>, Box<Term>),
}

impl Term {
    pub(super) fn nodes(&self) -> usize {
        match self {
            Term::Add(left, right) | Term::Sub(left, right) | Term::Mul(left, right) => {
                1 + left.nodes() + right.nodes()
            }
            _ => 1,
        }
    }

    /// How many times the induction variable is added in: none or once. A
    /// term that moves any other way has no answer, so its ends would not be
    /// enough to bound it.
    pub(super) fn step(&self) -> Option<u8> {
        match self {
            Term::Index => Some(1),
            Term::Constant(_) | Term::Variable(_) | Term::Length(_) => Some(0),
            Term::Add(left, right) => Some(left.step()? + right.step()?).filter(|&s| s <= 1),
            Term::Sub(left, right) => (right.step()? == 0).then(|| left.step()).flatten(),
            Term::Mul(left, right) => (left.step()? == 0 && right.step()? == 0).then_some(0),
        }
    }
}

pub(super) fn combine(op: BinaryOp, left: Term, right: Term) -> Option<Term> {
    // Both are within the limit, so counting them is cheap.
    if 1 + left.nodes() + right.nodes() > TERM_NODES {
        return None;
    }
    let (left, right) = (Box::new(left), Box::new(right));
    match op {
        BinaryOp::Add => Some(Term::Add(left, right)),
        BinaryOp::Sub => Some(Term::Sub(left, right)),
        BinaryOp::Mul => Some(Term::Mul(left, right)),
        _ => None,
    }
}

/// Reads the term each value of a loop stands for.
pub(super) struct Terms<'a> {
    pub(super) shape: &'a Shape<'a>,
    pub(super) dominators: &'a Dominators,
    pub(super) writes: &'a HashMap<SlotId, Vec<(BlockId, usize)>>,
    pub(super) induction: SlotId,
    /// The term of each variable the loop writes once, once known. `None`
    /// while it is being worked out, which also ends a variable defined by
    /// itself.
    pub(super) slots: HashMap<SlotId, Option<Term>>,
}

impl Terms<'_> {
    /// The term of `value`, produced in `block`.
    pub(super) fn of(&mut self, block: BlockId, value: Operand) -> Option<Term> {
        let contents = self.shape.block(block);
        let at = self.shape.position(block, value)?;
        let instruction = &contents.instructions[at];
        match instruction.kind {
            InstKind::ConstInt(value) => Some(Term::Constant(value)),
            InstKind::Load(slot) => self.load(slot, block, at),
            InstKind::ArrayLength(array) => match self.of(block, array)? {
                Term::Variable(slot) => Some(Term::Length(slot)),
                _ => None,
            },
            // Lengths are unsigned and indexes signed; neither direction
            // changes a length. A narrower type would.
            InstKind::IntCast(operand)
                if matches!(instruction.ty, IrType::Int(IntWidth::I64 | IntWidth::U64)) =>
            {
                let term = self.of(block, operand)?;
                matches!(term, Term::Length(_)).then_some(term)
            }
            InstKind::Binary { op, left, right } => {
                if instruction.ty != IrType::Int(IntWidth::I64) {
                    return None;
                }
                let left = self.of(block, left)?;
                let right = self.of(block, right)?;
                combine(op, left, right)
            }
            _ => None,
        }
    }

    pub(super) fn load(&mut self, slot: SlotId, block: BlockId, at: usize) -> Option<Term> {
        if slot == self.induction {
            return Some(Term::Index);
        }
        let Some(writes) = self.writes.get(&slot) else {
            return Some(Term::Variable(slot));
        };
        // The read must see this turn's write.
        let (written_in, written_at) = reads_the_turn(self.dominators, writes, block, at)?;
        if let Some(known) = self.slots.get(&slot) {
            return known.clone();
        }
        self.slots.insert(slot, None);
        let InstKind::Store(_, value) = self.shape.block(written_in).instructions[written_at].kind
        else {
            return None;
        };
        let term = self.of(written_in, value);
        self.slots.insert(slot, term.clone());
        term
    }
}

/// Whether this turn's write of a variable the loop writes once is what a read
/// at `block` and `at` sees.
pub(super) fn reads_the_turn(
    dominators: &Dominators,
    writes: &[(BlockId, usize)],
    block: BlockId,
    at: usize,
) -> Option<(BlockId, usize)> {
    let &[(written_in, written_at)] = writes else {
        return None;
    };
    let after = if written_in == block {
        written_at < at
    } else {
        dominators.dominates(written_in, block)
    };
    after.then_some((written_in, written_at))
}
