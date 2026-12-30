//! A recursive function that sorts an array by scans with no bound gets two
//! copies: one as written and one that scans in blocks from the first element.
//! Which one runs is decided once, on entry, from a sample of the array, and
//! holds for the whole recursion.
//!
//! The function keeps its name and becomes the choice, so every other caller
//! goes through it. Each copy calls itself. The sample only reads elements
//! within the length, so what the program does never depends on the choice.
//!
//! Elements of one or two bytes are left alone: a sample of them nearly always
//! holds some value twice, which is taken for the copy as written.

use super::*;

/// What the copies of a function are called after it.
const AS_WRITTEN: &str = "$plain";
const IN_BLOCKS: &str = "$blocks";

/// The position of the `Array` parameter that `function` scans and hands to
/// itself, when it has the shape.
fn candidate(function: &Function, array_types: &[IrType]) -> Option<(usize, Function)> {
    let calls_itself = |instruction: &Instruction| matches!(&instruction.kind, InstKind::Call { callee, .. } if *callee == function.name);
    let instructions = || function.blocks.iter().flat_map(|block| &block.instructions);
    if !instructions().any(calls_itself) {
        return None;
    }
    let mut found = scans(function, array_types);
    let position = function.params.iter().position(|&param| {
        found
            .iter()
            .any(|scan| scan.array == param && scan.bounds.is_empty() && scan.nested)
    })?;
    let array = function.params[position];
    let IrType::Array(id) = function.slots[array.0 as usize].ty else {
        return None;
    };
    if !matches!(
        array_types.get(id as usize),
        Some(
            IrType::Int(IntWidth::I32 | IntWidth::U32 | IntWidth::I64 | IntWidth::U64)
                | IrType::Float(FloatWidth::F32 | FloatWidth::F64)
        )
    ) {
        return None;
    }
    if instructions()
        .any(|instruction| matches!(instruction.kind, InstKind::Store(slot, _) if slot == array))
    {
        return None;
    }
    // Every call to itself passes the same array.
    let loaded = instructions()
        .filter(|instruction| matches!(instruction.kind, InstKind::Load(slot) if slot == array))
        .filter_map(|instruction| instruction.result)
        .collect::<HashSet<_>>();
    let same_array = instructions()
        .filter(|instruction| calls_itself(instruction))
        .all(|instruction| match &instruction.kind {
            InstKind::Call { args, .. } => args
                .get(position)
                .is_some_and(|arg| loaded.contains(&arg.0)),
            _ => false,
        });
    if !same_array {
        return None;
    }
    // Bounded scans get their blocks with every other function's.
    found.retain(|scan| scan.bounds.is_empty() && scan.array == array && scan.nested);
    Some((position, with_scans(function, found)?))
}

fn renamed(mut function: Function, from: &str, suffix: &str) -> Function {
    let name = format!("{from}{suffix}");
    for instruction in function
        .blocks
        .iter_mut()
        .flat_map(|block| &mut block.instructions)
    {
        if let InstKind::Call { callee, .. } = &mut instruction.kind
            && callee == from
        {
            callee.clone_from(&name);
        }
    }
    function.name = name;
    function
}

/// The body that takes the sample and calls one copy or the other.
fn choice(function: &Function, position: usize) -> Function {
    let span = function.span;
    let mut next = 0;
    let mut instruction = |kind, ty| {
        let value = ValueId(next);
        next += 1;
        (
            Instruction {
                result: (ty != IrType::Void).then_some(value),
                kind,
                ty,
                span,
            },
            Operand(value),
        )
    };
    let array = function.params[position];
    let (load, receiver) = instruction(InstKind::Load(array), function.slots[array.0 as usize].ty);
    let (length, size) = instruction(InstKind::ArrayLength(receiver), IrType::Int(IntWidth::U64));
    let (cast, size) = instruction(InstKind::IntCast(size), IrType::Int(IntWidth::I64));
    let (select, blocks) = instruction(
        InstKind::ScanSelect {
            receiver,
            length: size,
        },
        IrType::Boolean,
    );
    let mut built = vec![Block {
        id: BlockId(0),
        instructions: vec![load, length, cast, select],
        terminator: Some(Terminator::Branch {
            condition: blocks,
            then_block: BlockId(1),
            else_block: BlockId(2),
        }),
    }];
    for (id, suffix) in [(BlockId(1), IN_BLOCKS), (BlockId(2), AS_WRITTEN)] {
        let mut instructions = Vec::new();
        let mut args = Vec::new();
        for &param in &function.params {
            let ty = function.slots[param.0 as usize].ty;
            let (load, value) = instruction(InstKind::Load(param), ty);
            instructions.push(load);
            args.push(value);
        }
        let (call, value) = instruction(
            InstKind::Call {
                callee: format!("{}{suffix}", function.name),
                args,
            },
            function.return_type,
        );
        let returned = call.result.map(|_| value);
        instructions.push(call);
        built.push(Block {
            id,
            instructions,
            terminator: Some(Terminator::Return(returned)),
        });
    }
    let mut chosen = function.clone();
    chosen.blocks = built;
    chosen.entry = BlockId(0);
    chosen.slots.truncate(
        function
            .params
            .iter()
            .map(|param| param.0 as usize + 1)
            .max()
            .unwrap_or(0),
    );
    chosen
        .gc_roots
        .retain(|slot| function.params.contains(slot));
    chosen
}

/// `module` with a choice and two copies for each function that has the shape,
/// or `None` when none has.
pub(crate) fn with_selected_scans(module: &Module) -> Option<Module> {
    let found = module
        .functions
        .iter()
        .enumerate()
        .filter_map(|(at, function)| Some((at, candidate(function, &module.array_types)?)))
        .collect::<Vec<_>>();
    if found.is_empty() {
        return None;
    }
    let mut module = module.clone();
    for (at, (position, in_blocks)) in found {
        let function = module.functions[at].clone();
        let name = function.name.clone();
        module.functions[at] = choice(&function, position);
        module.functions.push(renamed(function, &name, AS_WRITTEN));
        module.functions.push(renamed(in_blocks, &name, IN_BLOCKS));
    }
    Some(module)
}
