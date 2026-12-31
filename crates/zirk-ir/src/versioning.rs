//! Loop versioning: counted loops whose indexes can be proved inside their
//! arrays before they start run without those checks, with fewer safepoint
//! polls.
//!
//! A loop is recognised from the shape of its IR, so `while` and `for` with
//! three clauses come out the same: a header that compares one variable with a
//! limit, and one step upwards at the end of each turn, by an amount that does
//! not change and is tested to be positive before it starts. A loop over a
//! range does not have that shape, since its direction is decided when it
//! runs, and keeps its checks.
//!
//! What is proved together is a unit: a loop with every loop inside it, up to
//! three deep, when each start, limit, stride and index is made of constants,
//! variables the unit does not write, lengths of such arrays and the induction
//! variables of the loops around, and only goes up when they do. Each
//! induction variable then has a least and a greatest value, and a term is
//! tested at both. A loop that cannot be such a unit leaves each loop inside
//! it to be one of its own. A loop with an inner loop that runs only in some
//! turns is proved by itself, and the inner loop is versioned in its copy and
//! in its original. The copy polls once per block of its own turns, and the
//! inner loop whenever it runs.
//!
//! The original loops stay. Blocks before them test the range of every index
//! and enter the copy only when all of them hold, so an error, its moment and
//! everything written before it are those of the original. A check the proof
//! does not cover stays in the copy. In the original of a unit, its innermost
//! loops long enough to gain from it are versioned on their own.
//!
//! Short inner loops let a unit poll once per block of turns of its outermost
//! loop; otherwise each innermost loop runs in blocks with a poll after each,
//! and the loops around it keep their own polls.
//!
//! An innermost loop that runs in blocks and writes no array goes further: a
//! failed overflow or `NaN` check does not leave it at once but marks the
//! block of turns. A marked block restores the variables it began with and
//! runs again, with the rest of the unit, in the original, which raises in the
//! exact turn. Nothing outside the function can tell, as the block only wrote
//! variables.
//!
//! A loop around one such loop may run several of its turns side by side,
//! sharing the inner induction variable: what comes before the inner loop and
//! the loop itself write only variables of their own turn, and what comes
//! after runs turn by turn.
//!
//! An innermost loop that writes arrays may take two turns at a time: both
//! read, compute and check before either writes, and a check that fails
//! leaves for the original with nothing written.
//!
//! A loop that writes an array at a variable stride may skip further than the
//! processor follows by itself, so whole blocks of turns ask for each
//! element some turns before they get there. Reads gain nothing from it: the processor starts later
//! ones while it waits.
//!
//! A range loop learns its direction and its stride when it starts. It first
//! gets a second copy for the common case, upwards one at a time, which is an
//! ordinary counted loop and is versioned as one.
//!
//! Loops that search an array by one comparison a turn are handled apart, by
//! [`crate::scan`].
//!
//! Only an optimized native build runs this: the interpreter and debug builds
//! keep the program as lowered.

use std::collections::{BTreeSet, HashMap, HashSet};

use zirk_diagnostics::Span;

use crate::dominators::Dominators;
use crate::excluded::without_excluded_checks;
use crate::ir::*;
use crate::scan::{with_block_scans, with_selected_scans};

mod counted;
mod deferred;
mod emit;
mod jam;
mod pair;
mod plan;
mod ranges;
mod shape;
mod terms;

use deferred::*;
use emit::*;
use jam::*;
use pair::*;
use plan::*;
use ranges::*;
pub use shape::is_float_intrinsic;
use shape::*;
use terms::*;

/// The most turns a copy goes through between two polls.
const BLOCK: i128 = 256;

/// How many turns ahead a loop that skips through an array asks for the
/// elements it writes. Fewer would come too late.
const AHEAD: i128 = 8;

/// The bytes a loop must skip for that to pay: the processor keeps up with
/// shorter strides by itself, and the lines of longer ones push each other out
/// of the cache.
const SKIPS: std::ops::Range<i128> = 64..512;

/// A stride of whole ones of these the processor does follow by itself.
const LINE: i128 = 128;

/// A loop alone with fewer turns than this is left to the original, which the
/// proof and the blocks would only slow down, unless it is known to be short.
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
    let mut versioned = None;
    for (at, (forward, plans)) in found.into_iter().enumerate() {
        if forward.is_none() && plans.is_empty() {
            continue;
        }
        let module = versioned.get_or_insert_with(|| module.clone());
        let function = &mut module.functions[at];
        if let Some(forward) = forward {
            *function = forward;
        }
        let mut next = Next::after(function);
        for plan in plans {
            apply(function, &plan, &mut next);
        }
    }
    // Before the other scans, which would hide the loops this one reads.
    let selected = with_selected_scans(versioned.as_ref().unwrap_or(module));
    if let Some(selected) = selected {
        versioned = Some(selected);
    }
    // Last, on what the loops have become: an access proved inside its array
    // is read the same way.
    for at in 0..module.functions.len() {
        let current = versioned.as_ref().unwrap_or(module);
        if let Some(scanned) = with_block_scans(&current.functions[at], &current.array_types) {
            versioned.get_or_insert_with(|| module.clone()).functions[at] = scanned;
        }
    }
    versioned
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
