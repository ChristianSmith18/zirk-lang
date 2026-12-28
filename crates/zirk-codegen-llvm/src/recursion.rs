//! Which functions call each other directly in a cycle.
//!
//! The limit of a stack does not change while a frame is on it, so a function
//! that calls itself, directly or through others, can hand the limit it was
//! checked against to the next activation instead of having each one find the
//! thread's copy again.

use std::collections::HashMap;

use zirk_ir as ir;

/// The functions that check the stack and can reach themselves through direct
/// calls between such functions, each with a number that the functions of one
/// cycle share.
pub(crate) fn cycles(module: &ir::Module) -> HashMap<&str, usize> {
    let checked = module
        .functions
        .iter()
        .filter(|function| {
            instructions(function).any(|i| matches!(i.kind, ir::InstKind::StackExhausted))
        })
        .collect::<Vec<_>>();
    let numbers = checked
        .iter()
        .enumerate()
        .map(|(number, function)| (function.name.as_str(), number))
        .collect::<HashMap<_, _>>();
    let calls = checked
        .iter()
        .map(|function| {
            instructions(function)
                .filter_map(|instruction| match &instruction.kind {
                    ir::InstKind::Call { callee, .. } => numbers.get(callee.as_str()).copied(),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();

    components(&calls)
        .into_iter()
        .enumerate()
        .filter(|(_, members)| members.len() > 1 || calls[members[0]].contains(&members[0]))
        .flat_map(|(cycle, members)| members.into_iter().map(move |member| (member, cycle)))
        .map(|(member, cycle)| (checked[member].name.as_str(), cycle))
        .collect()
}

fn instructions(function: &ir::Function) -> impl Iterator<Item = &ir::Instruction> {
    function.blocks.iter().flat_map(|block| &block.instructions)
}

/// The strongly connected components of a graph given by its successors, by
/// Tarjan's algorithm with a stack of its own.
fn components(successors: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNSEEN: usize = usize::MAX;
    let mut order = vec![UNSEEN; successors.len()];
    let mut low = vec![0; successors.len()];
    let mut open = vec![false; successors.len()];
    let mut stack = Vec::new();
    let mut found = Vec::new();
    let mut next = 0;
    for root in 0..successors.len() {
        if order[root] != UNSEEN {
            continue;
        }
        // Each node being visited, with the successor to look at next.
        let mut visiting = vec![(root, 0)];
        while let Some((node, at)) = visiting.pop() {
            if at == 0 && order[node] == UNSEEN {
                order[node] = next;
                low[node] = next;
                next += 1;
                stack.push(node);
                open[node] = true;
            }
            if let Some(&to) = successors[node].get(at) {
                visiting.push((node, at + 1));
                if order[to] == UNSEEN {
                    visiting.push((to, 0));
                } else if open[to] {
                    low[node] = low[node].min(order[to]);
                }
                continue;
            }
            if let Some(&(parent, _)) = visiting.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == order[node] {
                let mut members = Vec::new();
                while let Some(member) = stack.pop() {
                    open[member] = false;
                    members.push(member);
                    if member == node {
                        break;
                    }
                }
                found.push(members);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::components;

    #[test]
    fn only_what_reaches_itself_shares_a_component() {
        // 0 calls itself, 1 and 2 call each other, 3 calls into both.
        let graph = [vec![0], vec![2], vec![1], vec![0, 1, 4], vec![]];
        let mut found = components(&graph);
        for members in &mut found {
            members.sort_unstable();
        }
        found.sort_unstable();
        assert_eq!(found, [vec![0], vec![1, 2], vec![3], vec![4]]);
    }
}
