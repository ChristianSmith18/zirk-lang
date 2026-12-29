//! Loop versioning: a counted loop whose indexes can be proved inside their
//! arrays before it starts runs without those checks, in blocks, with one
//! safepoint poll after each block instead of one in every turn.
//!
//! The loop is recognised from the shape of its IR, so `while` and `for` with
//! three clauses come out the same: a header that compares one variable with a
//! limit that the loop does not change, and one step upwards by an amount that
//! the loop does not change either, tested to be positive before it starts. A
//! loop over a
//! range does not have that shape, since its direction is decided when it
//! runs, and keeps its checks.
//!
//! The original loop stays. A block before it tests the range of every index
//! over the whole loop and enters the copy only when all of them hold, so an
//! error, its moment and everything written before it are those of the
//! original loop.
//!
//! A copy that writes no array goes further: a failed overflow or `NaN` check
//! does not leave it at once but marks the block of turns. A marked block
//! restores the variables it began with and runs again, with the rest of the
//! loop, in the original, which raises in the exact turn. Nothing outside the
//! function can tell, as the block only wrote variables.
//!
//! A range loop learns its direction and its stride when it starts. It first
//! gets a second copy for the common case, upwards one at a time, which is an
//! ordinary counted loop and is versioned as one.
//!
//! Only an optimized native build runs this: the interpreter and debug builds
//! keep the program as lowered.

use std::collections::{BTreeSet, HashMap, HashSet};

use zirk_diagnostics::Span;

use crate::dominators::Dominators;
use crate::excluded::without_excluded_checks;
use crate::ir::*;

mod deferred;
mod emit;
mod plan;
mod ranges;
mod shape;
mod terms;

use deferred::*;
use emit::*;
use plan::*;
use ranges::*;
pub use shape::is_float_intrinsic;
use shape::*;
use terms::*;

/// Turns of the copy between two polls.
const BLOCK: i128 = 64;

/// Fewer turns than this are left to the original loop, which the proof and
/// the blocks would only slow down.
const SHORT: i128 = 12;

/// `module` with every loop that admits it versioned, or `None` when no loop
/// does.
pub fn version_loops(module: &Module) -> Option<Module> {
    let found = module
        .functions
        .iter()
        .map(|function| {
            // The checks an access excludes go first: a loop is simpler to
            // version without them.
            let excluded = without_excluded_checks(function);
            let current = excluded.as_ref().unwrap_or(function);
            let changed = with_forward_ranges(current).or(excluded);
            let plans = plans(changed.as_ref().unwrap_or(function));
            (changed, plans)
        })
        .collect::<Vec<_>>();
    if found
        .iter()
        .all(|(changed, plans)| changed.is_none() && plans.is_empty())
    {
        return None;
    }
    let mut module = module.clone();
    for (function, (forward, plans)) in module.functions.iter_mut().zip(found) {
        if let Some(forward) = forward {
            *function = forward;
        }
        let mut next = Next::after(function);
        for plan in plans {
            apply(function, &plan, &mut next);
        }
    }
    Some(module)
}

/// The first value and block identifiers a function does not use yet.
struct Next {
    value: u32,
    block: u32,
}

impl Next {
    fn after(function: &Function) -> Self {
        Self {
            value: function
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .filter_map(|instruction| instruction.result)
                .map(|value| value.0 + 1)
                .max()
                .unwrap_or(0),
            block: function
                .blocks
                .iter()
                .map(|block| block.id.0 + 1)
                .max()
                .unwrap_or(0),
        }
    }
}
