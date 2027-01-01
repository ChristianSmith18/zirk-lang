//! Moves the writes of a shadow-stack frame to where they can be read.
//!
//! This is for programs that can observe how long a reference is held, those
//! with `Weak<T>`; every other program is rooted by [`crate::live_roots`].
//!
//! The emitter registers the address of each reference slot, so the optimizer
//! has to keep every slot in memory. The collector only reads a frame while
//! its thread is inside a call, and never moves an object. So a slot that
//! holds one reference can stay private to the function, where LLVM keeps it
//! in a register, with a second cell registered in its place and brought up to
//! date before each call that can collect.
//!
//! The cell of a variable follows its slot at every such call, so a variable
//! keeps its object for as long as it holds it. A temporary the compiler made
//! only needs one while its value is still going to be used: it is cleared
//! afterwards, and a temporary that no call separates from its last use gets no
//! cell and leaves the frame.

use std::collections::{HashMap, HashSet};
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
    "zirk_rt_stack_limit_cell",
    "zirk_float_sqrt",
    "zirk_rt_index_out_of_bounds",
    // Read or update the state of the thread or of its task.
    "zirk_rt_has_pending_exception",
    "zirk_rt_offer_pending_exception",
    "zirk_rt_is_cancelled",
    "zirk_rt_cancel_shield_enter",
    "zirk_rt_cancel_shield_exit",
];

/// Marks a function of the module that never reaches a safepoint.
pub(crate) const QUIET: &str = "zirk-no-safepoint";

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
    /// Whether the compiler made it, not the program.
    temporary: bool,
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
        let mut successors = vec![Vec::new(); blocks.len()];
        for (from, &block) in blocks.iter().enumerate() {
            let terminator = LLVMGetBasicBlockTerminator(block);
            for successor in 0..LLVMGetNumSuccessors(terminator) {
                let to = block_index[&LLVMGetSuccessor(terminator, successor)];
                predecessors[to].push(from);
                successors[from].push(to);
            }
        }

        let live = live_at_safepoints(&code, &successors, &slots, &index);
        // The slots the collector ever has to see.
        let mut rooted = Set::empty(slots.len());
        for now in live.values() {
            rooted.add(now);
        }
        for (slot, root) in slots.iter().enumerate() {
            if !root.temporary {
                rooted.insert(slot);
            }
        }

        // Which cells hold what their slot holds, and which hold null, on every
        // path into a block. A new cell and a new slot are both null.
        let start = Cells {
            current: Set::full(slots.len()),
            null: Set::full(slots.len()),
        };
        let mut out = vec![start.clone(); blocks.len()];
        let entering = |at: usize, out: &[Cells]| {
            let mut cells = start.clone();
            for &from in &predecessors[at] {
                cells.current.keep(&out[from].current);
                cells.null.keep(&out[from].null);
            }
            cells
        };
        // Brings `state` past one instruction, and reports the cells a
        // safepoint has to write first: the slot's value, or null.
        let step =
            |instruction: LLVMValueRef, state: &mut Cells, write: &mut Vec<(usize, bool)>| {
                write.clear();
                if let Some(slot) = stored_slot(instruction, &index) {
                    state.current.remove(slot);
                } else if let Some(live) = live.get(&instruction) {
                    for (slot, root) in slots.iter().enumerate() {
                        if rooted.has(slot) {
                            let kept = !root.temporary || live.has(slot);
                            if state.at_safepoint(slot, kept) {
                                write.push((slot, kept));
                            }
                        }
                    }
                }
            };
        let mut write = Vec::new();
        loop {
            let mut changed = false;
            for (at, instructions) in code.iter().enumerate() {
                let mut state = entering(at, &out);
                for &instruction in instructions {
                    step(instruction, &mut state, &mut write);
                }
                if state != out[at] {
                    out[at] = state;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        let cells = slots
            .iter()
            .enumerate()
            .map(|(slot, root)| {
                rooted.has(slot).then(|| {
                    let after = LLVMGetNextInstruction(root.address);
                    LLVMPositionBuilderBefore(builder, after);
                    let cell = LLVMBuildAlloca(builder, pointer, c"root_cell".as_ptr());
                    LLVMBuildStore(builder, LLVMConstNull(pointer), cell);
                    for &registration in &root.registrations {
                        LLVMSetOperand(registration, 0, cell);
                    }
                    cell
                })
            })
            .collect::<Vec<_>>();

        for (at, instructions) in code.iter().enumerate() {
            let mut state = entering(at, &out);
            for &instruction in instructions {
                step(instruction, &mut state, &mut write);
                if write.is_empty() {
                    continue;
                }
                LLVMPositionBuilderBefore(builder, instruction);
                // An inlined call must keep a location in a function with
                // debug information.
                LLVMSetCurrentDebugLocation2(builder, LLVMInstructionGetDebugLoc(instruction));
                for &(slot, value) in &write {
                    let cell = cells[slot].expect("only rooted slots are written");
                    let value = if value {
                        LLVMBuildLoad2(builder, pointer, slots[slot].address, c"root".as_ptr())
                    } else {
                        LLVMConstNull(pointer)
                    };
                    LLVMBuildStore(builder, value, cell);
                }
            }
        }

        let unrooted = slots
            .iter()
            .enumerate()
            .filter(|&(slot, _)| !rooted.has(slot))
            .flat_map(|(_, root)| root.registrations.iter().copied())
            .collect::<Vec<_>>();
        leave_frame(&blocks, &unrooted);
    }
}

#[derive(Clone, PartialEq)]
struct Cells {
    current: Set,
    null: Set,
}

impl Cells {
    /// Leaves the cell of `slot` holding the slot's value if it is `kept`,
    /// and null otherwise, and returns whether that takes a write.
    ///
    /// What the cell holds afterwards must not depend on what it held before:
    /// that is what lets the states of a loop settle.
    fn at_safepoint(&mut self, slot: usize, kept: bool) -> bool {
        let (wanted, other) = if kept {
            (&mut self.current, &mut self.null)
        } else {
            (&mut self.null, &mut self.current)
        };
        let write = !wanted.has(slot);
        wanted.insert(slot);
        other.remove(slot);
        write
    }
}

/// For each safepoint, the slots whose value is still going to be used there or
/// afterwards: read again from the slot, or already in a value that is.
///
/// The two are kept apart because they end differently. A store to the slot
/// ends the first. It does not end the second: what was read from the slot
/// before the store, or put there, is still the old object, and only the
/// definition of that value ends it.
unsafe fn live_at_safepoints(
    code: &[Vec<LLVMValueRef>],
    successors: &[Vec<usize>],
    slots: &[Slot],
    index: &HashMap<LLVMValueRef, usize>,
) -> HashMap<LLVMValueRef, Set> {
    unsafe {
        // The values that are or were in a slot, or come from one that was:
        // which slots each stands for, and which instructions use it.
        let mut values: HashMap<LLVMValueRef, usize> = HashMap::new();
        let mut owners: Vec<Vec<usize>> = Vec::new();
        let mut uses: HashMap<LLVMValueRef, Vec<usize>> = HashMap::new();
        // The loads of a slot itself.
        let mut reads: HashMap<LLVMValueRef, usize> = HashMap::new();
        for (slot, root) in slots.iter().enumerate() {
            // The value is used wherever it is read back from the slot, and
            // wherever what was stored there is used without reading it.
            let mut pending = Vec::new();
            let mut next = LLVMGetFirstUse(root.address);
            while !next.is_null() {
                let user = LLVMGetUser(next);
                next = LLVMGetNextUse(next);
                if !LLVMIsALoadInst(user).is_null() {
                    reads.insert(user, slot);
                    pending.push(user);
                } else if !LLVMIsAStoreInst(user).is_null()
                    && LLVMGetOperand(user, 1) == root.address
                {
                    let stored = LLVMGetOperand(user, 0);
                    if LLVMIsAConstant(stored).is_null() {
                        pending.push(stored);
                    }
                }
            }
            let mut seen = HashSet::new();
            while let Some(value) = pending.pop() {
                if !seen.insert(value) {
                    continue;
                }
                let id = *values.entry(value).or_insert(owners.len());
                if id == owners.len() {
                    owners.push(Vec::new());
                    let mut next = LLVMGetFirstUse(value);
                    while !next.is_null() {
                        uses.entry(LLVMGetUser(next)).or_default().push(id);
                        next = LLVMGetNextUse(next);
                    }
                }
                owners[id].push(slot);
                let mut next = LLVMGetFirstUse(value);
                while !next.is_null() {
                    let user = LLVMGetUser(next);
                    next = LLVMGetNextUse(next);
                    if !LLVMIsAStoreInst(user).is_null() {
                        // Kept in memory of the function that is not a root of
                        // its own, the value comes back from whatever reads it.
                        if LLVMGetOperand(user, 0) == value {
                            let mut base = LLVMGetOperand(user, 1);
                            while !LLVMIsAGetElementPtrInst(base).is_null() {
                                base = LLVMGetOperand(base, 0);
                            }
                            if !LLVMIsAAllocaInst(base).is_null() && !index.contains_key(&base) {
                                pending.push(base);
                            }
                        }
                    } else if carries_a_reference(user) {
                        pending.push(user);
                    }
                }
            }
        }

        // Going backwards: the slots that will be read, and the values that
        // will be used.
        let start = (Set::empty(slots.len()), Set::empty(owners.len()));
        let mut entering = vec![start.clone(); code.len()];
        let mut live = HashMap::new();
        loop {
            let mut changed = false;
            for (at, instructions) in code.iter().enumerate().rev() {
                let (mut read, mut held) = start.clone();
                for &to in &successors[at] {
                    read.add(&entering[to].0);
                    held.add(&entering[to].1);
                }
                for &instruction in instructions.iter().rev() {
                    if let Some(slot) = stored_slot(instruction, index) {
                        read.remove(slot);
                    }
                    if let Some(&slot) = reads.get(&instruction) {
                        read.insert(slot);
                    }
                    if let Some(&value) = values.get(&instruction) {
                        held.remove(value);
                    }
                    for &value in uses.get(&instruction).into_iter().flatten() {
                        held.insert(value);
                    }
                    if is_safepoint(instruction) {
                        let mut now = read.clone();
                        for value in held.members() {
                            for &slot in &owners[value] {
                                now.insert(slot);
                            }
                        }
                        live.insert(instruction, now);
                    }
                }
                if (&read, &held) != (&entering[at].0, &entering[at].1) {
                    entering[at] = (read, held);
                    changed = true;
                }
            }
            if !changed {
                return live;
            }
        }
    }
}

/// Whether the result of `instruction` can hold or point into an object.
unsafe fn carries_a_reference(instruction: LLVMValueRef) -> bool {
    unsafe {
        !matches!(
            LLVMGetTypeKind(LLVMTypeOf(instruction)),
            LLVMTypeKind::LLVMVoidTypeKind
                | LLVMTypeKind::LLVMIntegerTypeKind
                | LLVMTypeKind::LLVMFloatTypeKind
                | LLVMTypeKind::LLVMDoubleTypeKind
        ) || !LLVMIsAPtrToIntInst(instruction).is_null()
    }
}

/// Takes `registrations` out of the frame's root table, and closes the gaps.
unsafe fn leave_frame(blocks: &[LLVMBasicBlockRef], registrations: &[LLVMValueRef]) {
    if registrations.is_empty() {
        return;
    }
    unsafe {
        let gone = registrations.iter().copied().collect::<HashSet<_>>();
        for &block in blocks {
            for instruction in instructions_of(block) {
                if called_name(instruction) != Some(crate::runtime::symbols::PUSH_FRAME.as_bytes())
                {
                    continue;
                }
                let table = LLVMGetOperand(instruction, 0);
                let mut entries = Vec::new();
                for &other in blocks {
                    entries.extend(instructions_of(other).into_iter().filter(|&store| {
                        if LLVMIsAStoreInst(store).is_null() {
                            return false;
                        }
                        let entry = LLVMGetOperand(store, 1);
                        entry == table
                            || (!LLVMIsAGetElementPtrInst(entry).is_null()
                                && LLVMGetOperand(entry, 0) == table)
                    }));
                }
                let kept = entries.iter().filter(|store| !gone.contains(store));
                let mut count = 0;
                for &store in kept {
                    let entry = LLVMGetOperand(store, 1);
                    if entry != table {
                        let word = LLVMTypeOf(LLVMGetOperand(entry, 2));
                        LLVMSetOperand(entry, 2, LLVMConstInt(word, count, 0));
                    }
                    count += 1;
                }
                let count_type = LLVMTypeOf(LLVMGetOperand(instruction, 1));
                LLVMSetOperand(instruction, 1, LLVMConstInt(count_type, count, 0));
            }
        }
        for &store in registrations {
            LLVMInstructionEraseFromParent(store);
        }
    }
}

/// A set of slots.
#[derive(Clone, PartialEq)]
pub(crate) struct Set(Vec<u64>);

impl Set {
    pub(crate) fn empty(length: usize) -> Self {
        Self(vec![0; length.div_ceil(64)])
    }
    pub(crate) fn add(&mut self, other: &Set) {
        for (all, one) in self.0.iter_mut().zip(&other.0) {
            *all |= one;
        }
    }
    fn full(length: usize) -> Self {
        Self(vec![u64::MAX; length.div_ceil(64)])
    }
    pub(crate) fn members(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(word, &bits)| {
            std::iter::successors((bits != 0).then_some(bits), |&left| {
                let left = left & (left - 1);
                (left != 0).then_some(left)
            })
            .map(move |left| word * 64 + left.trailing_zeros() as usize)
        })
    }
    fn has(&self, at: usize) -> bool {
        self.0[at / 64] & (1 << (at % 64)) != 0
    }
    pub(crate) fn insert(&mut self, at: usize) {
        self.0[at / 64] |= 1 << (at % 64);
    }
    pub(crate) fn remove(&mut self, at: usize) {
        self.0[at / 64] &= !(1 << (at % 64));
    }
    fn keep(&mut self, other: &Set) {
        for (all, one) in self.0.iter_mut().zip(&other.0) {
            *all &= one;
        }
    }
}

pub(crate) unsafe fn blocks_of(function: LLVMValueRef) -> Vec<LLVMBasicBlockRef> {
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

pub(crate) unsafe fn instructions_of(block: LLVMBasicBlockRef) -> Vec<LLVMValueRef> {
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

pub(crate) unsafe fn name_of<'a>(value: LLVMValueRef) -> &'a [u8] {
    unsafe {
        let mut length = 0;
        let name: *const c_char = LLVMGetValueName2(value, &mut length);
        std::slice::from_raw_parts(name.cast(), length)
    }
}

/// The name of the function a call reaches directly.
pub(crate) unsafe fn called_name<'a>(instruction: LLVMValueRef) -> Option<&'a [u8]> {
    unsafe {
        if LLVMIsACallInst(instruction).is_null() {
            return None;
        }
        let callee = LLVMIsAFunction(LLVMGetCalledValue(instruction));
        (!callee.is_null()).then(|| name_of(callee))
    }
}

/// Whether the collector can run while this thread is at `instruction`.
pub(crate) unsafe fn is_safepoint(instruction: LLVMValueRef) -> bool {
    unsafe {
        if LLVMIsACallInst(instruction).is_null() && LLVMIsAInvokeInst(instruction).is_null() {
            return false;
        }
        if !LLVMIsAInlineAsm(LLVMGetCalledValue(instruction)).is_null() {
            return false;
        }
        let callee = LLVMIsAFunction(LLVMGetCalledValue(instruction));
        if callee.is_null() {
            return true;
        }
        let name = name_of(callee);
        !name.starts_with(b"llvm.")
            && !NEVER_COLLECT.iter().any(|quiet| quiet.as_bytes() == name)
            && LLVMGetStringAttributeAtIndex(
                callee,
                llvm_sys::LLVMAttributeFunctionIndex,
                QUIET.as_ptr().cast(),
                QUIET.len() as u32,
            )
            .is_null()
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
            temporary: name_of(alloca).starts_with(b"<"),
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
pub(crate) unsafe fn drop_frame(blocks: &[LLVMBasicBlockRef]) {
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
             %gc_roots = alloca [3 x ptr]\n\
             store ptr null, ptr %root\n\
             %entry0 = getelementptr [3 x ptr], ptr %gc_roots, i64 0, i64 0\n\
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
    fn a_temporary_is_rooted_only_while_it_is_still_going_to_be_used() {
        let ir = rewritten(
            "%\"<kept>\" = alloca ptr\n\
             %\"<spent>\" = alloca ptr\n\
             %entry1 = getelementptr [3 x ptr], ptr %gc_roots, i64 0, i64 1\n\
             store ptr %\"<spent>\", ptr %entry1\n\
             %entry2 = getelementptr [3 x ptr], ptr %gc_roots, i64 0, i64 2\n\
             store ptr %\"<kept>\", ptr %entry2\n\
             %made = call ptr @make()\n\
             store ptr %made, ptr %\"<spent>\"\n\
             store ptr %made, ptr %\"<kept>\"\n\
             %other = call ptr @make()\n\
             %read = load ptr, ptr %\"<kept>\"\n\
             %last = call ptr @make()",
        );
        // `<spent>` is never read, so no call needs it and it leaves the frame.
        assert!(!ir.contains("<spent>\", ptr %entry"), "{ir}");
        assert!(ir.contains("store ptr null, ptr %root_cell1"), "{ir}");
    }

    /// Knowing less on the way into a safepoint never means knowing more on
    /// the way out, or the search for the states of a loop would not end.
    #[test]
    fn knowing_less_before_a_safepoint_never_means_knowing_more_after_it() {
        let states = [(false, false), (false, true), (true, false), (true, true)];
        let after = |(current, null): (bool, bool), kept| {
            let set = |member: bool| {
                let mut set = super::Set::empty(1);
                if member {
                    set.insert(0);
                }
                set
            };
            let mut cells = super::Cells {
                current: set(current),
                null: set(null),
            };
            cells.at_safepoint(0, kept);
            (cells.current.has(0), cells.null.has(0))
        };
        for kept in [false, true] {
            for less in states {
                for more in states {
                    if less.0 <= more.0 && less.1 <= more.1 {
                        let (less_after, more_after) = (after(less, kept), after(more, kept));
                        assert!(
                            less_after.0 <= more_after.0 && less_after.1 <= more_after.1,
                            "{less:?} {more:?} {kept}"
                        );
                    }
                }
            }
        }
    }

    /// What was read from a slot is still the object it was after the slot has
    /// been given another, so the slot's root has to hold it at a call in
    /// between.
    #[test]
    fn a_value_read_before_a_store_keeps_its_root_until_it_is_used() {
        let ir = rewritten(
            "%\"<held>\" = alloca ptr\n\
             %entry1 = getelementptr [3 x ptr], ptr %gc_roots, i64 0, i64 1\n\
             store ptr %\"<held>\", ptr %entry1\n\
             %made = call ptr @make()\n\
             store ptr %made, ptr %\"<held>\"\n\
             %read = load ptr, ptr %\"<held>\"\n\
             %other = call ptr @make()\n\
             store ptr null, ptr %\"<held>\"\n\
             store ptr %read, ptr %root",
        );
        assert!(kept_at(&ir, "%other"), "{ir}");
    }

    #[test]
    fn a_value_read_before_a_store_keeps_its_root_around_a_loop() {
        let ir = rewritten(
            "%\"<held>\" = alloca ptr\n\
             %entry1 = getelementptr [3 x ptr], ptr %gc_roots, i64 0, i64 1\n\
             store ptr %\"<held>\", ptr %entry1\n\
             %made = call ptr @make()\n\
             store ptr %made, ptr %\"<held>\"\n\
             %read = load ptr, ptr %\"<held>\"\n\
             br label %loop\n\
             loop:\n\
             %other = call ptr @make()\n\
             store ptr null, ptr %\"<held>\"\n\
             br i1 %again, label %loop, label %done\n\
             done:\n\
             store ptr %read, ptr %root",
        );
        assert!(kept_at(&ir, "%other"), "{ir}");
    }

    /// Whether the root of the temporary is written with its slot's value
    /// before the call that defines `call`.
    fn kept_at(ir: &str, call: &str) -> bool {
        let before = &ir[..ir.find(&format!("{call} = call")).expect("the call")];
        let last = before.lines().rev().find(|line| {
            line.trim_start().starts_with("store ptr") && line.contains("%root_cell1")
        });
        last.is_some_and(|line| !line.contains("store ptr null"))
    }

    #[test]
    fn a_function_that_cannot_collect_has_no_frame() {
        let ir = rewritten("%value = load ptr, ptr %root");
        assert!(!ir.contains("call void @zirk_rt_push_frame"), "{ir}");
        assert!(!ir.contains("call void @zirk_rt_pop_frame"), "{ir}");
    }
}
