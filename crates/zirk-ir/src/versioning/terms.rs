//! What the integers of a loop are, in terms of what is known before it.

use super::*;

/// The most nodes a term may have. Terms are copied and written out as trees,
/// so one that used another twice would double with every step.
pub(super) const TERM_NODES: usize = 16;

/// What an integer computed in a unit of loops is, in terms of what is known
/// before it starts and of the induction variables of its loops.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Term {
    /// The induction variable of the loop of that number in the unit.
    Induction(usize),
    Constant(i128),
    /// A variable the unit does not write.
    Variable(SlotId),
    /// The length of the array held by a variable the unit does not write.
    Length(SlotId),
    Add(Box<Term>, Box<Term>),
    Sub(Box<Term>, Box<Term>),
    Mul(Box<Term>, Box<Term>),
    /// A value of a narrower type than `Int64`, which must fit it.
    Narrow(IntWidth, Box<Term>),
}

/// The least and the greatest value of an integer type the proof can follow:
/// every one of its values, and every sum, difference and product of two of a
/// narrower one, can be told apart in `Int64`.
pub(super) fn limits(ty: IrType) -> Option<(i128, i128)> {
    let IrType::Int(width) = ty else {
        return None;
    };
    let bits = width.bits();
    if width.signed() && bits <= 64 {
        Some((-(1 << (bits - 1)), (1 << (bits - 1)) - 1))
    } else if !width.signed() && bits <= 32 {
        Some((0, (1 << bits) - 1))
    } else {
        None
    }
}

impl Term {
    pub(super) fn nodes(&self) -> usize {
        match self {
            Term::Add(left, right) | Term::Sub(left, right) | Term::Mul(left, right) => {
                1 + left.nodes() + right.nodes()
            }
            Term::Narrow(_, term) => term.nodes(),
            _ => 1,
        }
    }

    /// Whether the term changes with an induction variable, or `None` when it
    /// may go down as one of them goes up. A term that only goes up takes its
    /// least value where every variable is least, and its greatest where
    /// every one is greatest, as does everything computed on the way to it.
    /// A factor of a moving term is tested not to be negative when the proof
    /// runs.
    pub(super) fn moves(&self) -> Option<bool> {
        match self {
            Term::Induction(_) => Some(true),
            Term::Constant(_) | Term::Variable(_) | Term::Length(_) => Some(false),
            Term::Add(left, right) => Some(left.moves()? | right.moves()?),
            Term::Sub(left, right) => (!right.moves()?).then(|| left.moves()).flatten(),
            Term::Mul(left, right) => match (left.moves()?, right.moves()?) {
                (false, false) => Some(false),
                (true, false) => (!right.is_negative()).then_some(true),
                (false, true) => (!left.is_negative()).then_some(true),
                (true, true) => None,
            },
            Term::Narrow(_, term) => term.moves(),
        }
    }

    fn is_negative(&self) -> bool {
        matches!(self, Term::Constant(value) if *value < 0)
    }

    /// Whether the induction variable of the loop `of` is part of the term.
    pub(super) fn mentions(&self, of: usize) -> bool {
        match self {
            Term::Induction(k) => *k == of,
            Term::Constant(_) | Term::Variable(_) | Term::Length(_) => false,
            Term::Add(left, right) | Term::Sub(left, right) | Term::Mul(left, right) => {
                left.mentions(of) || right.mentions(of)
            }
            Term::Narrow(_, term) => term.mentions(of),
        }
    }

    /// Whether the term goes up by as much as the induction variable of the
    /// loop `of` does.
    pub(super) fn follows(&self, of: usize) -> bool {
        match self {
            Term::Induction(k) => *k == of,
            Term::Add(left, right) => {
                left.follows(of) && !right.mentions(of) || right.follows(of) && !left.mentions(of)
            }
            Term::Sub(left, right) => left.follows(of) && !right.mentions(of),
            Term::Narrow(_, term) => term.follows(of),
            _ => false,
        }
    }

    /// The least and greatest value the term can be seen to have from its
    /// constants alone, given those of the induction variables.
    pub(super) fn range(&self, inductions: &[Option<(i128, i128)>]) -> Option<(i128, i128)> {
        match self {
            Term::Induction(k) => inductions.get(*k).copied().flatten(),
            Term::Constant(value) => Some((*value, *value)),
            Term::Variable(_) | Term::Length(_) => None,
            Term::Add(left, right) => {
                let (a, b) = left.range(inductions)?;
                let (c, d) = right.range(inductions)?;
                Some((a.checked_add(c)?, b.checked_add(d)?))
            }
            Term::Sub(left, right) => {
                let (a, b) = left.range(inductions)?;
                let (c, d) = right.range(inductions)?;
                Some((a.checked_sub(d)?, b.checked_sub(c)?))
            }
            Term::Mul(left, right) => {
                let (a, b) = left.range(inductions)?;
                let (c, d) = right.range(inductions)?;
                let ends = [
                    a.checked_mul(c)?,
                    a.checked_mul(d)?,
                    b.checked_mul(c)?,
                    b.checked_mul(d)?,
                ];
                Some((*ends.iter().min()?, *ends.iter().max()?))
            }
            Term::Narrow(_, term) => term.range(inductions),
        }
    }
}

/// `left op right` computed in the type `ty`.
pub(super) fn combine(op: BinaryOp, left: Term, right: Term, ty: IrType) -> Option<Term> {
    // Both are within the limit, so counting them is cheap.
    if 1 + left.nodes() + right.nodes() > TERM_NODES {
        return None;
    }
    limits(ty)?;
    let (left, right) = (Box::new(left), Box::new(right));
    let term = match op {
        BinaryOp::Add => Term::Add(left, right),
        BinaryOp::Sub => Term::Sub(left, right),
        BinaryOp::Mul => Term::Mul(left, right),
        _ => return None,
    };
    Some(match ty {
        IrType::Int(IntWidth::I64) => term,
        IrType::Int(width) => Term::Narrow(width, Box::new(term)),
        _ => return None,
    })
}

/// Reads the term each value of a unit stands for.
pub(super) struct Terms<'a> {
    pub(super) shape: &'a Shape<'a>,
    pub(super) dominators: &'a Dominators,
    /// Every write of each variable in the unit.
    pub(super) writes: &'a HashMap<SlotId, Vec<Place>>,
    /// The induction variable and the blocks of each loop of the unit.
    pub(super) inductions: Vec<(SlotId, &'a BTreeSet<BlockId>)>,
    /// The term of each variable the unit writes once, once known. `None`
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
            InstKind::ConstInt(value) => {
                limits(instruction.ty)?;
                Some(Term::Constant(value))
            }
            InstKind::Load(slot) => self.load(slot, block, at),
            InstKind::ArrayLength(array) => match self.of(block, array)? {
                Term::Variable(slot) => Some(Term::Length(slot)),
                _ => None,
            },
            InstKind::IntCast(operand) => {
                let from = self.shape.producer(block, operand)?.ty;
                let to = instruction.ty;
                let term = self.of(block, operand)?;
                // Lengths are unsigned and indexes signed; neither direction
                // changes a length. A narrower type would.
                if matches!(term, Term::Length(_))
                    && matches!(to, IrType::Int(IntWidth::I64 | IntWidth::U64))
                {
                    return Some(term);
                }
                // Any other value must be one the new type also has.
                let (low, high) = limits(from)?;
                let (least, greatest) = limits(to)?;
                (least <= low && high <= greatest).then_some(term)
            }
            InstKind::Binary { op, left, right } => {
                limits(instruction.ty)?;
                let left = self.of(block, left)?;
                let right = self.of(block, right)?;
                combine(op, left, right, instruction.ty)
            }
            _ => None,
        }
    }

    fn load(&mut self, slot: SlotId, block: BlockId, at: usize) -> Option<Term> {
        // An induction variable has a term only inside its own loop: before
        // and after it, it holds what no proof covers.
        if let Some(k) = self.inductions.iter().position(|&(own, _)| own == slot) {
            return self.inductions[k]
                .1
                .contains(&block)
                .then_some(Term::Induction(k));
        }
        let Some(writes) = self.writes.get(&slot) else {
            let ty = self.shape.function.slots[slot.0 as usize].ty;
            let held = !matches!(ty, IrType::Int(_)) || limits(ty).is_some();
            return held.then_some(Term::Variable(slot));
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
    writes: &[Place],
    block: BlockId,
    at: usize,
) -> Option<Place> {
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
