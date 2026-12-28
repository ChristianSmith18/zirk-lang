//! Moves the writes of a shadow-stack frame to where they can be read.
//!
//! The emitter registers the address of each reference slot, so the optimizer
//! has to keep every slot in memory. The collector only reads a frame while
//! its thread is inside a call, and never moves an object. So a slot that
//! holds one reference can stay private to the function, where LLVM keeps it
//! in a register, with a second cell registered in its place and brought up to
//! date before each call that can collect.
//! At every such call a cell holds what its slot holds, so the collector sees
//! the same references as it would in the slots themselves.

use std::collections::HashMap;
use std::ffi::c_char;

use inkwell::module::Module;
use inkwell::values::AsValueRef;
use llvm_sys::LLVMTypeKind;
use llvm_sys::core::*;
use llvm_sys::debuginfo::LLVMInstructionGetDebugLoc;
use llvm_sys::prelude::{LLVMBasicBlockRef, LLVMBuilderRef, LLVMValueRef};

/// Functions that return without ever collecting, or never return.
const NEVER_COLLECT: &[&str] = &[
    crate::runtime::symbols::PUSH_FRAME,
    crate::runtime::symbols::PUSH_UNION_ROOTS,
    crate::runtime::symbols::POP_FRAME,
    crate::emit::ARRAY_ELEMENT,
    "zirk_rt_stack_check",
    "zirk_float_sqrt",
    "zirk_rt_index_out_of_bounds",
];

pub(crate) fn write_roots_at_safepoints(module: &Module<'_>) {
    let context = module.get_context();
    // SAFETY: the builder lives as long as this call, in the module's context.
    let builder = unsafe { LLVMCreateBuilderInContext(context.raw()) };
    for function in module.get_functions() {
        // SAFETY: every reference below is to a value of this module, which
        // only this thread holds while it is rewritten.
        unsafe { rewrite(function.as_value_ref(), builder) };
    }
    // SAFETY: created above and not used again.
    unsafe { LLVMDisposeBuilder(builder) };
}

/// One slot whose address is used for nothing but registering it.
struct Slot {
    address: LLVMValueRef,
    registrations: Vec<LLVMValueRef>,
}

unsafe fn rewrite(function: LLVMValueRef, builder: LLVMBuilderRef) {
    unsafe {
        let blocks = blocks_of(function);
        let Some(&entry) = blocks.first() else { return };
        let slots = instructions_of(entry)
            .into_iter()
            .filter_map(|instruction| private_slot(instruction))
            .collect::<Vec<_>>();
        let collects = blocks
            .iter()
            .flat_map(|&block| instructions_of(block))
            .any(|instruction| is_safepoint(instruction));
        if !collects {
            drop_frame(&blocks);
            return;
        }
        if slots.is_empty() {
            return;
        }

        let index = slots
            .iter()
            .enumerate()
            .map(|(index, slot)| (slot.address, index))
            .collect::<HashMap<_, _>>();
        let pointer = LLVMPointerTypeInContext(LLVMGetTypeContext(LLVMTypeOf(function)), 0);

        let code = blocks
            .iter()
            .map(|&block| instructions_of(block))
            .collect::<Vec<_>>();
        let block_index = blocks
            .iter()
            .enumerate()
            .map(|(index, &block)| (block, index))
            .collect::<HashMap<_, _>>();
        let mut predecessors = vec![Vec::new(); blocks.len()];
        for (from, &block) in blocks.iter().enumerate() {
            let terminator = LLVMGetBasicBlockTerminator(block);
            for successor in 0..LLVMGetNumSuccessors(terminator) {
                let to = block_index[&LLVMGetSuccessor(terminator, successor)];
                predecessors[to].push(from);
            }
        }

        // Which cells already hold what their slot holds, on every path into a
        // block. A new cell and a new slot are both null.
        let start = Set::full(slots.len());
        let mut out = vec![start.clone(); blocks.len()];
        let entering = |at: usize, out: &[Set]| {
            let mut current = start.clone();
            for &from in &predecessors[at] {
                current.keep(&out[from]);
            }
            current
        };
        // Brings `current` past one instruction, and reports the cells a
        // safepoint has to write first.
        let step = |instruction: LLVMValueRef, current: &mut Set, write: &mut Vec<usize>| {
            write.clear();
            if let Some(slot) = stored_slot(instruction, &index) {
                current.remove(slot);
            } else if is_safepoint(instruction) {
                write.extend((0..slots.len()).filter(|&slot| !current.has(slot)));
                for &slot in write.iter() {
                    current.insert(slot);
                }
            }
        };
        let mut write = Vec::new();
        loop {
            let mut changed = false;
            for (at, instructions) in code.iter().enumerate() {
                let mut current = entering(at, &out);
                for &instruction in instructions {
                    step(instruction, &mut current, &mut write);
                }
                if current != out[at] {
                    out[at] = current;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        let cells = slots
            .iter()
            .map(|slot| {
                let after = LLVMGetNextInstruction(slot.address);
                LLVMPositionBuilderBefore(builder, after);
                let cell = LLVMBuildAlloca(builder, pointer, c"root_cell".as_ptr());
                LLVMBuildStore(builder, LLVMConstNull(pointer), cell);
                for &registration in &slot.registrations {
                    LLVMSetOperand(registration, 0, cell);
                }
                cell
            })
            .collect::<Vec<_>>();

        for (at, instructions) in code.iter().enumerate() {
            let mut current = entering(at, &out);
            for &instruction in instructions {
                step(instruction, &mut current, &mut write);
                if write.is_empty() {
                    continue;
                }
                LLVMPositionBuilderBefore(builder, instruction);
                // An inlined call must keep a location in a function with
                // debug information.
                LLVMSetCurrentDebugLocation2(builder, LLVMInstructionGetDebugLoc(instruction));
                for &slot in &write {
                    let value =
                        LLVMBuildLoad2(builder, pointer, slots[slot].address, c"root".as_ptr());
                    LLVMBuildStore(builder, value, cells[slot]);
                }
            }
        }
    }
}

/// A set of slots.
#[derive(Clone, PartialEq)]
struct Set(Vec<u64>);

impl Set {
    fn full(length: usize) -> Self {
        Self(vec![u64::MAX; length.div_ceil(64)])
    }
    fn has(&self, at: usize) -> bool {
        self.0[at / 64] & (1 << (at % 64)) != 0
    }
    fn insert(&mut self, at: usize) {
        self.0[at / 64] |= 1 << (at % 64);
    }
    fn remove(&mut self, at: usize) {
        self.0[at / 64] &= !(1 << (at % 64));
    }
    fn keep(&mut self, other: &Set) {
        for (all, one) in self.0.iter_mut().zip(&other.0) {
            *all &= one;
        }
    }
}

unsafe fn blocks_of(function: LLVMValueRef) -> Vec<LLVMBasicBlockRef> {
    unsafe {
        let mut blocks = Vec::new();
        let mut next = LLVMGetFirstBasicBlock(function);
        while !next.is_null() {
            blocks.push(next);
            next = LLVMGetNextBasicBlock(next);
        }
        blocks
    }
}

unsafe fn instructions_of(block: LLVMBasicBlockRef) -> Vec<LLVMValueRef> {
    unsafe {
        let mut instructions = Vec::new();
        let mut next = LLVMGetFirstInstruction(block);
        while !next.is_null() {
            instructions.push(next);
            next = LLVMGetNextInstruction(next);
        }
        instructions
    }
}

unsafe fn name_of<'a>(value: LLVMValueRef) -> &'a [u8] {
    unsafe {
        let mut length = 0;
        let name: *const c_char = LLVMGetValueName2(value, &mut length);
        std::slice::from_raw_parts(name.cast(), length)
    }
}

/// The name of the function a call reaches directly.
unsafe fn called_name<'a>(instruction: LLVMValueRef) -> Option<&'a [u8]> {
    unsafe {
        if LLVMIsACallInst(instruction).is_null() {
            return None;
        }
        let callee = LLVMIsAFunction(LLVMGetCalledValue(instruction));
        (!callee.is_null()).then(|| name_of(callee))
    }
}

/// Whether the collector can run while this thread is at `instruction`.
unsafe fn is_safepoint(instruction: LLVMValueRef) -> bool {
    unsafe {
        if LLVMIsACallInst(instruction).is_null() && LLVMIsAInvokeInst(instruction).is_null() {
            return false;
        }
        if !LLVMIsAInlineAsm(LLVMGetCalledValue(instruction)).is_null() {
            return false;
        }
        called_name(instruction).is_none_or(|name| {
            !name.starts_with(b"llvm.")
                && !NEVER_COLLECT.iter().any(|quiet| quiet.as_bytes() == name)
        })
    }
}

/// `alloca` as a slot of one reference that only loads, stores and the root
/// table of the frame use.
unsafe fn private_slot(alloca: LLVMValueRef) -> Option<Slot> {
    unsafe {
        if LLVMIsAAllocaInst(alloca).is_null()
            || LLVMGetTypeKind(LLVMGetAllocatedType(alloca)) != LLVMTypeKind::LLVMPointerTypeKind
        {
            return None;
        }
        let mut registrations = Vec::new();
        let mut next = LLVMGetFirstUse(alloca);
        while !next.is_null() {
            let user = LLVMGetUser(next);
            next = LLVMGetNextUse(next);
            if !LLVMIsALoadInst(user).is_null() {
                continue;
            }
            if LLVMIsAStoreInst(user).is_null() {
                return None;
            }
            if LLVMGetOperand(user, 0) == alloca {
                if !is_root_table(LLVMGetOperand(user, 1)) {
                    return None;
                }
                registrations.push(user);
            }
        }
        (!registrations.is_empty()).then_some(Slot {
            address: alloca,
            registrations,
        })
    }
}

/// Whether an address points into the `gc_roots` table of a frame.
unsafe fn is_root_table(address: LLVMValueRef) -> bool {
    unsafe {
        let base = if LLVMIsAGetElementPtrInst(address).is_null() {
            address
        } else {
            LLVMGetOperand(address, 0)
        };
        !LLVMIsAAllocaInst(base).is_null() && name_of(base).starts_with(b"gc_roots")
    }
}

/// The private slot `instruction` writes.
unsafe fn stored_slot(
    instruction: LLVMValueRef,
    slots: &HashMap<LLVMValueRef, usize>,
) -> Option<usize> {
    unsafe {
        if LLVMIsAStoreInst(instruction).is_null() {
            return None;
        }
        slots.get(&LLVMGetOperand(instruction, 1)).copied()
    }
}

/// Removes the frame of a function in which nothing can collect.
unsafe fn drop_frame(blocks: &[LLVMBasicBlockRef]) {
    let frame_calls = [
        crate::runtime::symbols::PUSH_FRAME,
        crate::runtime::symbols::PUSH_UNION_ROOTS,
        crate::runtime::symbols::POP_FRAME,
    ];
    unsafe {
        for &block in blocks {
            for instruction in instructions_of(block) {
                if called_name(instruction)
                    .is_some_and(|name| frame_calls.iter().any(|call| call.as_bytes() == name))
                {
                    LLVMInstructionEraseFromParent(instruction);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use inkwell::context::Context;
    use inkwell::memory_buffer::MemoryBuffer;

    fn rewritten(body: &str) -> String {
        let ir = format!(
            "declare void @zirk_rt_push_frame(ptr, i64)\n\
             declare void @zirk_rt_pop_frame()\n\
             declare ptr @make()\n\
             define void @f(i1 %again) {{\n\
             entry:\n\
             %root = alloca ptr\n\
             %gc_roots = alloca [1 x ptr]\n\
             store ptr null, ptr %root\n\
             %entry0 = getelementptr [1 x ptr], ptr %gc_roots, i64 0, i64 0\n\
             store ptr %root, ptr %entry0\n\
             call void @zirk_rt_push_frame(ptr %gc_roots, i64 1)\n\
             {body}\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }}\n"
        );
        let context = Context::create();
        let buffer = MemoryBuffer::create_from_memory_range_copy(ir.as_bytes(), "roots");
        let module = context.create_module_from_ir(buffer).expect("valid IR");
        super::write_roots_at_safepoints(&module);
        module.verify().expect("still valid");
        module.print_to_string().to_string()
    }

    #[test]
    fn a_slot_is_copied_to_its_root_only_before_a_call_after_it_changed() {
        let ir = rewritten(
            "br label %loop\n\
             loop:\n\
             %value = load ptr, ptr %root\n\
             br i1 %again, label %loop, label %changed\n\
             changed:\n\
             %made = call ptr @make()\n\
             store ptr %made, ptr %root\n\
             %first = call ptr @make()\n\
             %second = call ptr @make()",
        );
        assert!(ir.contains("store ptr %root_cell, ptr %entry0"), "{ir}");
        // Cleared on entry, then written after each of the two stores to the
        // slot: not in the loop, and not again before the last call.
        assert_eq!(ir.matches(", ptr %root_cell").count(), 3, "{ir}");
        assert!(ir.contains("%first = call ptr @make()\n  %second"), "{ir}");
    }

    #[test]
    fn a_function_that_cannot_collect_has_no_frame() {
        let ir = rewritten("%value = load ptr, ptr %root");
        assert!(!ir.contains("call void @zirk_rt_push_frame"), "{ir}");
        assert!(!ir.contains("call void @zirk_rt_pop_frame"), "{ir}");
    }
}
