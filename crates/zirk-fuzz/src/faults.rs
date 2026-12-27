//! Known faults planted in the intermediate form (design decision D9).
//!
//! A fault changes the lowered program that the interpreter runs; the compiler
//! itself is not touched. Only functions written in the program's own file are
//! changed, not the standard library.

use zirk_diagnostics::FileId;
use zirk_ir::{BinaryOp, InstKind, Module, Terminator};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    AddToSub,
    SubToAdd,
    MulToAdd,
    RemToAdd,
    LessToLessEqual,
    GreaterToGreaterEqual,
    EqualToNotEqual,
    SwapBranch,
    AndToOr,
    ConstantPlusOne,
    DropStore,
}

impl FaultKind {
    pub const ALL: [FaultKind; 11] = [
        FaultKind::AddToSub,
        FaultKind::SubToAdd,
        FaultKind::MulToAdd,
        FaultKind::RemToAdd,
        FaultKind::LessToLessEqual,
        FaultKind::GreaterToGreaterEqual,
        FaultKind::EqualToNotEqual,
        FaultKind::SwapBranch,
        FaultKind::AndToOr,
        FaultKind::ConstantPlusOne,
        FaultKind::DropStore,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FaultKind::AddToSub => "add-to-sub",
            FaultKind::SubToAdd => "sub-to-add",
            FaultKind::MulToAdd => "mul-to-add",
            FaultKind::RemToAdd => "rem-to-add",
            FaultKind::LessToLessEqual => "lt-to-le",
            FaultKind::GreaterToGreaterEqual => "gt-to-ge",
            FaultKind::EqualToNotEqual => "eq-to-ne",
            FaultKind::SwapBranch => "swap-branch",
            FaultKind::AndToOr => "and-to-or",
            FaultKind::ConstantPlusOne => "constant-plus-one",
            FaultKind::DropStore => "drop-store",
        }
    }

    fn replacement(self, op: BinaryOp) -> Option<BinaryOp> {
        Some(match (self, op) {
            (FaultKind::AddToSub, BinaryOp::Add) => BinaryOp::Sub,
            (FaultKind::SubToAdd, BinaryOp::Sub) => BinaryOp::Add,
            (FaultKind::MulToAdd, BinaryOp::Mul) => BinaryOp::Add,
            (FaultKind::RemToAdd, BinaryOp::Rem) => BinaryOp::Add,
            (FaultKind::LessToLessEqual, BinaryOp::Lt) => BinaryOp::LtEq,
            (FaultKind::GreaterToGreaterEqual, BinaryOp::Gt) => BinaryOp::GtEq,
            (FaultKind::EqualToNotEqual, BinaryOp::Eq) => BinaryOp::NotEq,
            (FaultKind::AndToOr, BinaryOp::And) => BinaryOp::Or,
            _ => return None,
        })
    }
}

/// One kind of fault at one site, or at every site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault {
    pub kind: FaultKind,
    pub site: Option<usize>,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.kind.name())?;
        match self.site {
            Some(site) => write!(f, ":{site}"),
            None => Ok(()),
        }
    }
}

impl std::str::FromStr for Fault {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (name, site) = match text.split_once(':') {
            Some((name, site)) => (name, Some(site.parse().map_err(|_| "bad fault site")?)),
            None => (text, None),
        };
        let kind = FaultKind::ALL
            .into_iter()
            .find(|kind| kind.name() == name)
            .ok_or_else(|| format!("unknown fault `{name}`"))?;
        Ok(Fault { kind, site })
    }
}

/// Plants `fault` and returns how many sites of its kind the program has.
pub fn plant(module: &mut Module, fault: Fault) -> usize {
    let mut sites = 0;
    let mut selected = || {
        let chosen = fault.site.is_none_or(|site| site == sites);
        sites += 1;
        chosen
    };
    for function in &mut module.functions {
        if function.span.file != FileId::ENTRY {
            continue;
        }
        for block in &mut function.blocks {
            block.instructions.retain_mut(|instruction| {
                match &mut instruction.kind {
                    InstKind::Binary { op, .. } => {
                        if let Some(new) = fault.kind.replacement(*op)
                            && selected()
                        {
                            *op = new;
                        }
                    }
                    InstKind::ConstInt(value) if fault.kind == FaultKind::ConstantPlusOne => {
                        if selected() {
                            *value = value.saturating_add(1);
                        }
                    }
                    InstKind::Store(..) if fault.kind == FaultKind::DropStore => {
                        return !selected();
                    }
                    _ => {}
                }
                true
            });
            if fault.kind == FaultKind::SwapBranch
                && let Some(Terminator::Branch {
                    then_block,
                    else_block,
                    ..
                }) = &mut block.terminator
                && selected()
            {
                std::mem::swap(then_block, else_block);
            }
        }
    }
    sites
}
