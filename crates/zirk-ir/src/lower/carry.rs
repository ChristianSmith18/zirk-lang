//! Keeps every value that is still needed after the block that produced it.
//!
//! A value does not cross blocks in this IR, and lowering a later operand,
//! argument or resource close may open blocks. Instead of predicting which
//! expressions do, the lowered function is read: a value used outside its
//! block is stored where it is produced and loaded where it is used.
//!
//! Only a value whose definition dominates the use is carried: every path to
//! the load has then filled the slot. A block no path reaches never loads, so
//! its uses are carried too. Any other use is left as it is, for the verifier
//! to reject.

use std::collections::{BTreeSet, HashMap};

use super::*;
use crate::dominators::Dominators;

pub(super) fn carry_values_across_blocks(module: &mut Module) {
    let mut functions = std::mem::take(&mut module.functions);
    for function in &mut functions {
        carry(module, function);
    }
    module.functions = functions;
}

fn terminator_operand(terminator: &mut Terminator) -> Option<&mut Operand> {
    match terminator {
        Terminator::Return(value) => value.as_mut(),
        Terminator::Branch { condition, .. } => Some(condition),
        Terminator::UnionDispatch { value, .. } => Some(value),
        Terminator::Cancel | Terminator::Unreachable | Terminator::Jump(_) => None,
    }
}

fn carry(module: &Module, function: &mut Function) {
    let mut defined = HashMap::new();
    for (block, contents) in function.blocks.iter().enumerate() {
        for instruction in &contents.instructions {
            if let Some(value) = instruction.result {
                defined.insert(value, (block, instruction.ty, instruction.span));
            }
        }
    }

    let elsewhere =
        |value: ValueId, block: usize| defined.get(&value).is_some_and(|(at, ..)| *at != block);
    // Built only for a function that needs it.
    if !function
        .blocks
        .iter_mut()
        .enumerate()
        .any(|(block, contents)| {
            contents
                .instructions
                .iter_mut()
                .flat_map(|instruction| instruction.kind.operands_mut())
                .chain(contents.terminator.as_mut().and_then(terminator_operand))
                .any(|operand| elsewhere(operand.0, block))
        })
    {
        return;
    }
    let ids: Vec<BlockId> = function.blocks.iter().map(|block| block.id).collect();
    let dominators = Dominators::new(function);
    let elsewhere = |value: ValueId, block: usize| {
        defined.get(&value).is_some_and(|(at, ..)| {
            *at != block
                && (dominators.dominates(ids[*at], ids[block])
                    || !dominators.is_reachable(ids[block]))
        })
    };
    let mut carried = BTreeSet::new();
    for (block, contents) in function.blocks.iter_mut().enumerate() {
        let operands = contents
            .instructions
            .iter_mut()
            .flat_map(|instruction| instruction.kind.operands_mut())
            .chain(contents.terminator.as_mut().and_then(terminator_operand));
        for operand in operands {
            if elsewhere(operand.0, block) {
                carried.insert(operand.0.0);
            }
        }
    }
    if carried.is_empty() {
        return;
    }

    let first_new_slot = function.slots.len();
    let mut slots = HashMap::new();
    for value in carried {
        let value = ValueId(value);
        let (_, ty, span) = defined[&value];
        slots.insert(value, SlotId(function.slots.len() as u32));
        function.slots.push(Slot {
            name: "<carried>".to_string(),
            ty,
            span,
        });
    }

    let mut next_value = defined.keys().map(|value| value.0 + 1).max().unwrap_or(0);
    for (block, contents) in function.blocks.iter_mut().enumerate() {
        let mut loaded: HashMap<ValueId, Operand> = HashMap::new();
        let mut instructions = Vec::with_capacity(contents.instructions.len());
        let mut reload = |operand: &mut Operand, instructions: &mut Vec<Instruction>, span| {
            if !elsewhere(operand.0, block) {
                return;
            }
            let original = operand.0;
            *operand = *loaded.entry(original).or_insert_with(|| {
                let result = ValueId(next_value);
                next_value += 1;
                instructions.push(Instruction {
                    result: Some(result),
                    kind: InstKind::Load(slots[&original]),
                    ty: defined[&original].1,
                    span,
                });
                Operand(result)
            });
        };
        for mut instruction in std::mem::take(&mut contents.instructions) {
            let span = instruction.span;
            for operand in instruction.kind.operands_mut() {
                reload(operand, &mut instructions, span);
            }
            let stored = instruction
                .result
                .and_then(|value| Some((*slots.get(&value)?, value)));
            instructions.push(instruction);
            if let Some((slot, value)) = stored {
                instructions.push(Instruction {
                    result: None,
                    kind: InstKind::Store(slot, Operand(value)),
                    ty: IrType::Void,
                    span,
                });
            }
        }
        if let Some(operand) = contents.terminator.as_mut().and_then(terminator_operand) {
            let span = defined
                .get(&operand.0)
                .map_or(function.span, |(_, _, span)| *span);
            reload(operand, &mut instructions, span);
        }
        contents.instructions = instructions;
    }

    let roots = gc_roots_of(module, &function.slots);
    function.gc_roots.extend(
        roots
            .into_iter()
            .filter(|slot| slot.0 as usize >= first_new_slot),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Span = Span::new(0, 1);
    const INT: IrType = IrType::Int(IntWidth::I32);

    fn define(value: u32, kind: InstKind, ty: IrType) -> Instruction {
        Instruction {
            result: Some(ValueId(value)),
            kind,
            ty,
            span: S,
        }
    }

    fn block(id: u32, instructions: Vec<Instruction>, terminator: Terminator) -> Block {
        Block {
            id: BlockId(id),
            instructions,
            terminator: Some(terminator),
        }
    }

    /// `v0` is defined on every path to the last block, `v2` on only one.
    fn diamond() -> Module {
        let one = define(0, InstKind::ConstInt(1), INT);
        let flag = define(1, InstKind::ConstBool(true), IrType::Boolean);
        let two = define(2, InstKind::ConstInt(2), INT);
        let sum = InstKind::Binary {
            op: BinaryOp::Add,
            left: Operand(ValueId(0)),
            right: Operand(ValueId(2)),
        };
        let mut module = Module::default();
        module.functions.push(Function {
            name: "f".to_string(),
            params: Vec::new(),
            return_type: INT,
            slots: Vec::new(),
            blocks: vec![
                block(
                    0,
                    vec![one, flag],
                    Terminator::Branch {
                        condition: Operand(ValueId(1)),
                        then_block: BlockId(1),
                        else_block: BlockId(2),
                    },
                ),
                block(1, vec![two], Terminator::Jump(BlockId(3))),
                block(2, Vec::new(), Terminator::Jump(BlockId(3))),
                block(
                    3,
                    vec![define(3, sum, INT)],
                    Terminator::Return(Some(Operand(ValueId(3)))),
                ),
            ],
            entry: BlockId(0),
            span: S,
            gc_roots: Vec::new(),
        });
        module
    }

    #[test]
    fn only_a_value_that_dominates_its_use_is_carried() {
        let mut module = diamond();
        carry_values_across_blocks(&mut module);

        let function = &module.functions[0];
        assert_eq!(function.slots.len(), 1);
        let InstKind::Binary { left, right, .. } = function.blocks[3].instructions[1].kind else {
            panic!("the load comes before the sum");
        };
        assert_ne!(left, Operand(ValueId(0)));
        assert_eq!(right, Operand(ValueId(2)));
        let errors = crate::verify::verify(&module).expect_err("v2 may not be defined");
        assert_eq!(errors.len(), 1, "{errors:?}");
    }

    #[test]
    fn a_block_no_path_reaches_loads_its_values_too() {
        let mut module = diamond();
        let blocks = &mut module.functions[0].blocks;
        blocks[0].terminator = Some(Terminator::Return(Some(Operand(ValueId(0)))));

        carry_values_across_blocks(&mut module);

        crate::verify::verify(&module).expect("every use is local or loaded");
    }
}
