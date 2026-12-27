//! Dominance over a function's blocks, kept as the immediate-dominator tree
//! (Cooper, Harvey and Kennedy, "A Simple, Fast Dominance Algorithm") so that
//! memory and time do not grow with the square of the number of blocks.

use std::collections::HashMap;

use crate::ir::{BlockId, Function};

pub(crate) struct Dominators {
    /// Position of each reachable block in reverse postorder; the entry is 0.
    order: HashMap<BlockId, usize>,
    /// When a depth-first walk of the dominator tree enters and leaves each
    /// block: a dominator's interval encloses those of everything it
    /// dominates.
    intervals: Vec<(usize, usize)>,
    /// Steps spent solving, so scaling can be asserted without timing.
    #[cfg(test)]
    steps: usize,
}

impl Dominators {
    pub(crate) fn new(function: &Function) -> Self {
        let successors: HashMap<BlockId, Vec<BlockId>> = function
            .blocks
            .iter()
            .map(|block| {
                let targets = block.terminator.as_ref().map(|t| t.successors());
                (block.id, targets.unwrap_or_default())
            })
            .collect();
        let targets = |id: &BlockId| successors.get(id).map(Vec::as_slice).unwrap_or(&[]);

        // Depth-first postorder, without recursion: long chains are ordinary.
        let mut blocks = Vec::new();
        let mut seen = std::collections::HashSet::from([function.entry]);
        let mut walk = vec![(function.entry, 0)];
        while let Some((id, next)) = walk.pop() {
            if let Some(&target) = targets(&id).get(next) {
                walk.push((id, next + 1));
                if seen.insert(target) {
                    walk.push((target, 0));
                }
            } else {
                blocks.push(id);
            }
        }
        blocks.reverse();
        let order: HashMap<BlockId, usize> = blocks
            .iter()
            .enumerate()
            .map(|(index, &id)| (id, index))
            .collect();

        let mut predecessors = vec![Vec::new(); blocks.len()];
        for (index, id) in blocks.iter().enumerate() {
            for target in targets(id) {
                predecessors[order[target]].push(index);
            }
        }

        const UNKNOWN: usize = usize::MAX;
        let mut idom = vec![UNKNOWN; blocks.len()];
        idom[0] = 0;
        #[cfg(test)]
        let mut steps = 0;
        let mut changed = true;
        while changed {
            changed = false;
            for block in 1..blocks.len() {
                let mut next = UNKNOWN;
                for &predecessor in &predecessors[block] {
                    if idom[predecessor] == UNKNOWN {
                        continue;
                    }
                    if next == UNKNOWN {
                        next = predecessor;
                        continue;
                    }
                    let mut other = predecessor;
                    while next != other {
                        #[cfg(test)]
                        {
                            steps += 1;
                        }
                        if next > other {
                            next = idom[next];
                        } else {
                            other = idom[other];
                        }
                    }
                }
                if idom[block] != next {
                    idom[block] = next;
                    changed = true;
                }
            }
        }

        let mut children = vec![Vec::new(); blocks.len()];
        for block in 1..blocks.len() {
            children[idom[block]].push(block);
        }
        let mut intervals = vec![(0, 0); blocks.len()];
        let mut clock = 0;
        let mut walk = vec![(0, false)];
        while let Some((block, leaving)) = walk.pop() {
            clock += 1;
            if leaving {
                intervals[block].1 = clock;
                continue;
            }
            intervals[block].0 = clock;
            walk.push((block, true));
            walk.extend(children[block].iter().map(|&child| (child, false)));
        }

        Self {
            order,
            intervals,
            #[cfg(test)]
            steps,
        }
    }

    pub(crate) fn is_reachable(&self, block: BlockId) -> bool {
        self.order.contains_key(&block)
    }

    /// Whether every path from the entry to `block` passes through
    /// `dominator`. False when either of them is unreachable.
    pub(crate) fn dominates(&self, dominator: BlockId, block: BlockId) -> bool {
        match (self.order.get(&dominator), self.order.get(&block)) {
            (Some(&dominator), Some(&block)) => {
                let outer = self.intervals[dominator];
                let inner = self.intervals[block];
                outer.0 <= inner.0 && inner.1 <= outer.1
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::ir::{Block, IrType, Operand, Terminator, ValueId};
    use zirk_diagnostics::Span;

    fn function(terminators: Vec<Terminator>) -> Function {
        Function {
            name: "f".into(),
            params: Vec::new(),
            return_type: IrType::Void,
            slots: Vec::new(),
            blocks: terminators
                .into_iter()
                .enumerate()
                .map(|(index, terminator)| Block {
                    id: BlockId(index as u32),
                    instructions: Vec::new(),
                    terminator: Some(terminator),
                })
                .collect(),
            entry: BlockId(0),
            span: Span::new(0, 0),
            gc_roots: Vec::new(),
        }
    }

    fn branch(then_block: u32, else_block: u32) -> Terminator {
        Terminator::Branch {
            condition: Operand(ValueId(0)),
            then_block: BlockId(then_block),
            else_block: BlockId(else_block),
        }
    }

    /// The definition, computed with complete dominator sets: the oracle.
    fn dominator_sets(function: &Function) -> HashMap<BlockId, HashSet<BlockId>> {
        let successors = |id: BlockId| {
            function.blocks[id.0 as usize]
                .terminator
                .as_ref()
                .unwrap()
                .successors()
        };
        let mut reachable = HashSet::new();
        let mut pending = vec![function.entry];
        while let Some(id) = pending.pop() {
            if reachable.insert(id) {
                pending.extend(successors(id));
            }
        }
        let mut sets: HashMap<BlockId, HashSet<BlockId>> = reachable
            .iter()
            .map(|&id| (id, reachable.clone()))
            .collect();
        sets.insert(function.entry, HashSet::from([function.entry]));
        let mut changed = true;
        while changed {
            changed = false;
            for &id in &reachable {
                if id == function.entry {
                    continue;
                }
                let mut next: Option<HashSet<BlockId>> = None;
                for &pred in reachable.iter().filter(|&&p| successors(p).contains(&id)) {
                    match &mut next {
                        Some(next) => next.retain(|block| sets[&pred].contains(block)),
                        None => next = Some(sets[&pred].clone()),
                    }
                }
                let mut next = next.unwrap_or_default();
                next.insert(id);
                if sets[&id] != next {
                    sets.insert(id, next);
                    changed = true;
                }
            }
        }
        sets
    }

    #[test]
    fn matches_complete_dominator_sets_on_irregular_graphs() {
        // A fixed linear congruential generator: the graphs are arbitrary,
        // including irreducible and unreachable regions, but reproducible.
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut below = move |bound: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            ((state >> 33) % bound) as u32
        };
        let mut unreachable_blocks = 0;
        for _ in 0..4_000 {
            let count = 1 + u64::from(below(14));
            let terminators = (0..count)
                .map(|_| match below(10) {
                    0 => Terminator::Return(None),
                    1..=3 => Terminator::Jump(BlockId(below(count))),
                    4..=8 => branch(below(count), below(count)),
                    _ => Terminator::UnionDispatch {
                        value: Operand(ValueId(0)),
                        union_id: 0,
                        targets: (0..3).map(|_| BlockId(below(count))).collect(),
                    },
                })
                .collect();
            let function = function(terminators);
            let expected = dominator_sets(&function);
            let actual = Dominators::new(&function);
            for block in &function.blocks {
                let reachable = expected.contains_key(&block.id);
                unreachable_blocks += u32::from(!reachable);
                assert_eq!(actual.is_reachable(block.id), reachable);
                for other in &function.blocks {
                    assert_eq!(
                        actual.dominates(other.id, block.id),
                        expected
                            .get(&block.id)
                            .is_some_and(|set| set.contains(&other.id)),
                        "{:?} over {:?} in {:?}",
                        other.id,
                        block.id,
                        function.blocks
                    );
                }
            }
        }
        assert!(unreachable_blocks > 0);
    }

    /// `count` sequential `if` statements inside one loop.
    fn sequential_branches(count: u32) -> Function {
        let mut terminators = Vec::new();
        for i in 0..count {
            let head = i * 2;
            terminators.push(branch(head + 1, head + 2));
            terminators.push(Terminator::Jump(BlockId(head + 2)));
        }
        terminators.push(branch(0, count * 2 + 1));
        terminators.push(Terminator::Return(None));
        function(terminators)
    }

    #[test]
    fn work_grows_linearly_with_sequential_branches() {
        let small = Dominators::new(&sequential_branches(400));
        let large = Dominators::new(&sequential_branches(800));
        assert!(large.dominates(BlockId(0), BlockId(1600)));
        assert!(small.steps > 0);
        assert!(
            large.steps < small.steps * 3,
            "{} steps for 400, {} for 800",
            small.steps,
            large.steps
        );
    }
}
