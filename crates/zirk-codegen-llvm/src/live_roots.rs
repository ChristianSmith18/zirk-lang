//! Roots the references a function still needs, value by value.
//!
//! The emitter registers the address of every reference slot with the frame, so
//! the optimizer has to keep each one in memory. Here the registrations of the
//! slots that nothing else takes the address of are removed, LLVM turns those
//! slots into values, and the frame gets cells of its own: before each call that
//! can collect, they are brought up to date with the references used after it.
//! The collector never moves an object, so a value already in a register stays
//! valid across a collection.
//!
//! An argument is rooted by the function that receives it, for as long as that
//! function uses it: a caller roots what it passes to a function of the program
//! only if it uses it again itself. A call into the runtime, or through a
//! pointer, keeps its arguments in the caller's frame.
//!
//! A reference is rooted as long as it is going to be used, not as long as a
//! variable holds it. A program can tell the two apart with `Weak<T>`, or with
//! `Pointer.from` on a field, whose result is an address inside the object that
//! the collector does not take for it; such a program is left to
//! [`crate::roots`], where a variable holds its object until its scope ends.
//!
//! The collector ignores a word that is not the address of an object, so rooting
//! a pointer that turns out to be something else costs a little time and nothing
//! more. Missing one is memory corruption, so every pointer counts, and so does
//! every number computed from one.
//!
//! # Addresses inside an object
//!
//! The collector finds an object only by the address it starts at. A value or a
//! stack slot here can hold an address inside one in these cases only:
//!
//! - arithmetic on the address, in the same function: it roots the object the
//!   arithmetic started from, also through a `phi` or a `select`;
//! - a runtime call in [`INTERIOR`], which roots what it was passed;
//! - a `Pointer` to a field, and whatever is built over it (a slice, an offset
//!   pointer, a field or a return value holding one): a program that makes one
//!   is not handled here;
//! - the value a mutex lends to its callback: the mutex keeps it, and the
//!   caller keeps the mutex until it releases it.
//!
//! So a pointer that is loaded, extracted from an aggregate, received as an
//! argument or returned by a call is either an object's own address or memory
//! the collector does not manage.
//!
//! The declarations in `runtime.rs` that answer an address were looked at.
//! [`INTERIOR`] lists those that answer one inside, or owned by, an argument:
//! the elements of arrays, lists, deques and priority queues, and
//! `zirk_rt_map_find_word`, whose result is in the table the map frees. The rest
//! answer the start of an object (new or stored: the clones, slices, views of
//! map entries, keys and values, strings, regular expression results,
//! `zirk_rt_suppressed`, `zirk_rt_resource_transfer`), static data
//! (`zirk_rt_contract_table`, `zirk_rt_permission_requester_swap`) or null
//! (`zirk_rt_dependent_base`, `zirk_rt_resource_close_group`).
//!
//! The one runtime call that holds on to an address after it returns is
//! `zirk_rt_journal_record`, whose rollback writes there: for a field of an
//! object, `zirk_rt_journal_keep` is passed the object as well.
//!
//! A runtime entry point that waits is passed the object it waits on, never a
//! part taken out of it, so the call itself roots it.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use inkwell::module::Module;
use inkwell::passes::PassBuilderOptions;
use inkwell::targets::TargetMachine;
use inkwell::values::AsValueRef;
use llvm_sys::core::*;
use llvm_sys::debuginfo::LLVMInstructionGetDebugLoc;
use llvm_sys::prelude::{
    LLVMBasicBlockRef, LLVMBuilderRef, LLVMContextRef, LLVMTypeRef, LLVMValueRef,
};
use llvm_sys::target::{LLVMABISizeOfType, LLVMOffsetOfElement, LLVMTargetDataRef};
use llvm_sys::{LLVMOpcode, LLVMTypeKind};

use crate::roots::{Set, blocks_of, called_name, instructions_of, is_safepoint};
use crate::runtime::symbols;

/// Roots every function of the module, the small ones in the frame of their
/// callers if `share`.
pub(crate) fn root_live_values(
    module: &Module<'_>,
    machine: &TargetMachine,
    share: bool,
) -> Result<(), String> {
    let functions = module
        .get_functions()
        .map(|function| function.as_value_ref())
        .collect::<Vec<_>>();
    // The functions whose frame no longer says on its own what they keep.
    let released = functions
        .iter()
        .filter(|&&function| {
            // SAFETY: values of this module, which only this thread holds.
            unsafe { release_private_slots(function) }
        })
        .map(|&function| {
            // SAFETY: as above.
            unsafe { crate::roots::name_of(function).to_vec() }
        })
        .collect::<HashSet<_>>();
    let to_values = || {
        module
            .run_passes(
                "function(sroa,early-cse,simplifycfg)",
                machine,
                PassBuilderOptions::create(),
            )
            .map_err(|error| error.to_string())
    };
    to_values()?;
    if share {
        crate::shared_frames::share_frames(module, machine)?;
        to_values()?;
    }

    let data = machine.get_target_data();
    let layout = data.as_mut_ptr();
    let context = module.get_context();
    // SAFETY: the builder lives as long as this call, in the module's context,
    // and every reference is to a value of the module.
    unsafe {
        let builder = LLVMCreateBuilderInContext(context.raw());
        let functions = module
            .get_functions()
            .map(|function| function.as_value_ref())
            .collect::<Vec<_>>();
        mark_quiet(&functions, context.raw());
        // Decided before any frame is rewritten or removed.
        let holders = functions
            .iter()
            .copied()
            .filter(|&function| keeps_its_arguments(function))
            .collect::<HashSet<_>>();
        let mut outcome = Ok(());
        for function in functions {
            outcome = root_function(function, builder, &holders, layout).and_then(|rooted| {
                if rooted || !released.contains(crate::roots::name_of(function)) {
                    Ok(())
                } else {
                    Err(format!(
                        "`{}` lost its registrations and was not rooted",
                        String::from_utf8_lossy(crate::roots::name_of(function))
                    ))
                }
            });
            if outcome.is_err() {
                break;
            }
        }
        LLVMDisposeBuilder(builder);
        outcome
    }
}

/// The call that registers the frame of `function`, if it has one frame,
/// registers it on entry and can only collect while it is registered. A function
/// with frames of parts of its body keeps them as they were emitted.
pub(crate) unsafe fn frame_push(function: LLVMValueRef) -> Option<LLVMValueRef> {
    unsafe {
        let blocks = blocks_of(function);
        let entry = *blocks.first()?;
        let mut pushes = blocks
            .iter()
            .flat_map(|&block| instructions_of(block))
            .filter(|&instruction| {
                called_name(instruction) == Some(symbols::PUSH_FRAME.as_bytes())
            });
        let push = pushes.next()?;
        (pushes.next().is_none()
            && LLVMGetInstructionParent(push) == entry
            && !collects_after_pop(&blocks))
        .then_some(push)
    }
}

/// Whether a call that can collect can follow the pop of a frame.
unsafe fn collects_after_pop(blocks: &[LLVMBasicBlockRef]) -> bool {
    unsafe {
        let pops = |instruction| called_name(instruction) == Some(symbols::POP_FRAME.as_bytes());
        let mut after = Vec::new();
        let successors = |block| {
            let terminator = LLVMGetBasicBlockTerminator(block);
            (0..LLVMGetNumSuccessors(terminator))
                .map(move |successor| LLVMGetSuccessor(terminator, successor))
        };
        for &block in blocks {
            let instructions = instructions_of(block);
            if let Some(at) = instructions
                .iter()
                .position(|&instruction| pops(instruction))
            {
                if instructions[at + 1..]
                    .iter()
                    .any(|&next| is_safepoint(next))
                {
                    return true;
                }
                after.extend(successors(block));
            }
        }
        let mut seen = HashSet::new();
        while let Some(block) = after.pop() {
            if seen.insert(block) {
                if instructions_of(block)
                    .into_iter()
                    .any(|next| is_safepoint(next))
                {
                    return true;
                }
                after.extend(successors(block));
            }
        }
        false
    }
}

/// Whether `function` keeps alive whatever it still needs of what it is passed:
/// it has a body, and no call in it can collect outside its one frame.
pub(crate) unsafe fn keeps_its_arguments(function: LLVMValueRef) -> bool {
    unsafe {
        let blocks = blocks_of(function);
        if blocks.is_empty() {
            return false;
        }
        let Some(push) = frame_push(function) else {
            return !blocks
                .iter()
                .flat_map(|&block| instructions_of(block))
                .any(|instruction| is_safepoint(instruction));
        };
        let early = instructions_of(blocks[0])
            .into_iter()
            .take_while(|&instruction| instruction != push)
            .any(|instruction| is_safepoint(instruction));
        !early
    }
}

/// Marks the functions that only reach code that cannot collect, so that
/// calling them is no safepoint and they need no frame. A call through a
/// pointer, or to a function this module only declares, may collect.
///
/// A thread parks for a collection at the same calls as before: a function
/// with a poll, an allocation or a wait anywhere below it is not marked.
unsafe fn mark_quiet(functions: &[LLVMValueRef], context: LLVMContextRef) {
    unsafe {
        let bodies = functions
            .iter()
            .copied()
            .filter(|&function| LLVMCountBasicBlocks(function) > 0)
            .collect::<HashSet<_>>();
        let mut callers = HashMap::<_, Vec<_>>::new();
        let mut loud = Vec::new();
        for &function in &bodies {
            let mut collects = false;
            for block in blocks_of(function) {
                for instruction in instructions_of(block) {
                    let callee = (!LLVMIsACallInst(instruction).is_null())
                        .then(|| LLVMIsAFunction(LLVMGetCalledValue(instruction)))
                        .filter(|callee| bodies.contains(callee));
                    match callee {
                        Some(callee) => callers.entry(callee).or_default().push(function),
                        None => collects |= is_safepoint(instruction),
                    }
                }
            }
            if collects {
                loud.push(function);
            }
        }
        let mut quiet = bodies.clone();
        while let Some(function) = loud.pop() {
            if quiet.remove(&function) {
                loud.extend(callers.get(&function).into_iter().flatten());
            }
        }
        let name = crate::roots::QUIET;
        for function in quiet {
            let attribute = LLVMCreateStringAttribute(
                context,
                name.as_ptr().cast(),
                name.len() as u32,
                c"".as_ptr(),
                0,
            );
            LLVMAddAttributeAtIndex(function, llvm_sys::LLVMAttributeFunctionIndex, attribute);
        }
    }
}

/// The stores that fill the root table `table`, with the address each one
/// registers.
pub(crate) unsafe fn registrations(
    function: LLVMValueRef,
    table: LLVMValueRef,
) -> Vec<(LLVMValueRef, LLVMValueRef)> {
    unsafe {
        let mut found = Vec::new();
        for block in blocks_of(function) {
            for instruction in instructions_of(block) {
                if LLVMIsAStoreInst(instruction).is_null() {
                    continue;
                }
                let into = LLVMGetOperand(instruction, 1);
                if into == table
                    || (!LLVMIsAGetElementPtrInst(into).is_null()
                        && LLVMGetOperand(into, 0) == table)
                {
                    found.push((instruction, LLVMGetOperand(instruction, 0)));
                }
            }
        }
        found
    }
}

/// The stack slot `address` is in.
unsafe fn slot_of(mut address: LLVMValueRef) -> Option<LLVMValueRef> {
    unsafe {
        while !LLVMIsAGetElementPtrInst(address).is_null() {
            address = LLVMGetOperand(address, 0);
        }
        (!LLVMIsAAllocaInst(address).is_null()).then_some(address)
    }
}

/// The stack slot `address` is in and how far into it, if that is fixed.
unsafe fn place_of(
    mut address: LLVMValueRef,
    layout: LLVMTargetDataRef,
) -> Option<(LLVMValueRef, u64)> {
    unsafe {
        let mut offset = 0;
        while !LLVMIsAGetElementPtrInst(address).is_null() {
            let mut indices = Vec::new();
            for index in 1..LLVMGetNumOperands(address) as u32 {
                let index = LLVMGetOperand(address, index);
                if LLVMIsAConstantInt(index).is_null() {
                    return None;
                }
                indices.push(LLVMConstIntGetZExtValue(index));
            }
            offset += offset_of(LLVMGetGEPSourceElementType(address), &indices, layout);
            address = LLVMGetOperand(address, 0);
        }
        (!LLVMIsAAllocaInst(address).is_null()).then_some((address, offset))
    }
}

/// The bytes a `getelementptr` over `ty` with these indices moves.
unsafe fn offset_of(mut ty: LLVMTypeRef, indices: &[u64], layout: LLVMTargetDataRef) -> u64 {
    unsafe {
        let mut offset = indices
            .first()
            .map_or(0, |&first| first * LLVMABISizeOfType(layout, ty));
        for &index in indices.iter().skip(1) {
            if LLVMGetTypeKind(ty) == LLVMTypeKind::LLVMStructTypeKind {
                offset += LLVMOffsetOfElement(layout, ty, index as u32);
                ty = LLVMStructGetTypeAtIndex(ty, index as u32);
            } else {
                ty = LLVMGetElementType(ty);
                offset += index * LLVMABISizeOfType(layout, ty);
            }
        }
        offset
    }
}

/// Takes out of the frame the slots that are only loaded, stored and registered,
/// so that LLVM may turn them into values. Says whether it took any.
unsafe fn release_private_slots(function: LLVMValueRef) -> bool {
    unsafe {
        let Some(push) = frame_push(function) else {
            return false;
        };
        let table = LLVMGetOperand(push, 0);
        if LLVMIsAAllocaInst(table).is_null() {
            return false;
        }
        let registered = registrations(function, table);
        let stores = registered
            .iter()
            .map(|&(store, _)| store)
            .collect::<HashSet<_>>();
        let gone = registered
            .iter()
            .filter(|&&(_, address)| {
                slot_of(address).is_some_and(|slot| only_accessed(slot, &stores))
            })
            .map(|&(store, _)| store)
            .collect::<Vec<_>>();
        let released = !gone.is_empty();
        for store in gone {
            LLVMInstructionEraseFromParent(store);
        }
        released
    }
}

/// Whether `address` is only read, written, or registered by one of `stores`.
unsafe fn only_accessed(address: LLVMValueRef, stores: &HashSet<LLVMValueRef>) -> bool {
    unsafe {
        let mut next = LLVMGetFirstUse(address);
        while !next.is_null() {
            let user = LLVMGetUser(next);
            next = LLVMGetNextUse(next);
            let accessed = if !LLVMIsALoadInst(user).is_null() {
                true
            } else if !LLVMIsAStoreInst(user).is_null() {
                LLVMGetOperand(user, 0) != address || stores.contains(&user)
            } else if !LLVMIsAGetElementPtrInst(user).is_null() {
                only_accessed(user, stores)
            } else {
                false
            };
            if !accessed {
                return false;
            }
        }
        true
    }
}

unsafe fn is_pointer(value: LLVMValueRef) -> bool {
    unsafe { LLVMGetTypeKind(LLVMTypeOf(value)) == LLVMTypeKind::LLVMPointerTypeKind }
}

unsafe fn is_integer(value: LLVMValueRef) -> bool {
    unsafe { LLVMGetTypeKind(LLVMTypeOf(value)) == LLVMTypeKind::LLVMIntegerTypeKind }
}

/// The index paths to the pointers inside a value of type `ty`.
unsafe fn pointer_fields(ty: LLVMTypeRef) -> Vec<Vec<u32>> {
    unsafe {
        let below = |element, index: u32| {
            let inner = if LLVMGetTypeKind(element) == LLVMTypeKind::LLVMPointerTypeKind {
                vec![Vec::new()]
            } else {
                pointer_fields(element)
            };
            inner.into_iter().map(move |mut path| {
                path.insert(0, index);
                path
            })
        };
        match LLVMGetTypeKind(ty) {
            LLVMTypeKind::LLVMStructTypeKind => (0..LLVMCountStructElementTypes(ty))
                .flat_map(|index| below(LLVMStructGetTypeAtIndex(ty, index), index))
                .collect(),
            LLVMTypeKind::LLVMArrayTypeKind => (0..LLVMGetArrayLength2(ty) as u32)
                .flat_map(|index| below(LLVMGetElementType(ty), index))
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// What each value of a function keeps alive: the values that have to be in a
/// cell for as long as it is going to be used.
struct Values {
    /// The pointers read out of an aggregate value, right where it is defined.
    fields: HashMap<LLVMValueRef, Vec<LLVMValueRef>>,
    /// The instructions that read them, which are not uses of the aggregate.
    reads: HashSet<LLVMValueRef>,
    /// For a `phi` or `select` over pointers into objects, the parallel ones
    /// over the objects.
    merged: HashMap<LLVMValueRef, Vec<LLVMValueRef>>,
    /// How far into its stack slot each read of a reference's bytes is.
    loaded: HashMap<LLVMValueRef, u64>,
    /// The answers already given, so that a chain of operations is walked once.
    known: RefCell<HashMap<LLVMValueRef, Vec<LLVMValueRef>>>,
}

impl Values {
    unsafe fn roots(&self, value: LLVMValueRef) -> Vec<LLVMValueRef> {
        if let Some(roots) = self.known.borrow().get(&value) {
            return roots.clone();
        }
        // SAFETY: as the caller's.
        let roots = unsafe { self.find_roots(value) };
        self.known.borrow_mut().insert(value, roots.clone());
        roots
    }

    /// Whether a function that receives `value` finds in it every object that
    /// has to be kept alive for it: it cannot when it is given an address inside
    /// one, or one turned into a number.
    unsafe fn holds_as_passed(&self, value: LLVMValueRef) -> bool {
        unsafe {
            let roots = self.roots(value);
            if roots.is_empty() {
                return true;
            }
            if is_pointer(value) {
                return roots == [value];
            }
            // A function roots the pointers it is given, never a number.
            if is_integer(value) {
                return false;
            }
            if !LLVMIsAArgument(value).is_null()
                || self.fields.contains_key(&value) && !self.loaded.contains_key(&value)
            {
                return true;
            }
            !LLVMIsAInstruction(value).is_null()
                && LLVMGetInstructionOpcode(value) == LLVMOpcode::LLVMInsertValue
                && self.holds_as_passed(LLVMGetOperand(value, 0))
                && self.holds_as_passed(LLVMGetOperand(value, 1))
        }
    }

    unsafe fn find_roots(&self, value: LLVMValueRef) -> Vec<LLVMValueRef> {
        // A flag cannot hold a reference.
        if unsafe { is_integer(value) && LLVMGetIntTypeWidth(LLVMTypeOf(value)) < 8 } {
            return Vec::new();
        }
        unsafe {
            if !LLVMIsAArgument(value).is_null() {
                return match self.fields.get(&value) {
                    Some(fields) => fields.clone(),
                    None if is_pointer(value) => vec![value],
                    None => Vec::new(),
                };
            }
            if LLVMIsAInstruction(value).is_null() {
                return Vec::new();
            }
            if let Some(fields) = self.fields.get(&value) {
                return fields.clone();
            }
            if let Some(merged) = self.merged.get(&value) {
                return merged.clone();
            }
            let of = |index| self.roots(LLVMGetOperand(value, index));
            let both = |mut first: Vec<LLVMValueRef>, second: Vec<LLVMValueRef>| {
                first.extend(
                    second
                        .into_iter()
                        .filter(|root| !first.contains(root))
                        .collect::<Vec<_>>(),
                );
                first
            };
            match LLVMGetInstructionOpcode(value) {
                LLVMOpcode::LLVMAlloca => Vec::new(),
                LLVMOpcode::LLVMGetElementPtr
                | LLVMOpcode::LLVMBitCast
                | LLVMOpcode::LLVMAddrSpaceCast
                | LLVMOpcode::LLVMPtrToInt
                | LLVMOpcode::LLVMTrunc
                | LLVMOpcode::LLVMZExt
                | LLVMOpcode::LLVMSExt
                | LLVMOpcode::LLVMFreeze => of(0),
                LLVMOpcode::LLVMInsertValue => both(of(0), of(1)),
                // The pointers of an aggregate are read where it is defined;
                // a number taken out of one holds what the aggregate does.
                LLVMOpcode::LLVMExtractValue if !is_pointer(value) => match inserted(value) {
                    Some(Some(inserted)) => self.roots(inserted),
                    Some(None) => Vec::new(),
                    // Only a union keeps a reference in a number, and it
                    // keeps it in bytes. Any other number field is a number.
                    None if LLVMGetIntTypeWidth(LLVMTypeOf(value)) == 8 => of(0),
                    None => Vec::new(),
                },
                // A number made from an address, tagged, shifted or packed
                // with another, is still about the same object.
                LLVMOpcode::LLVMAdd
                | LLVMOpcode::LLVMSub
                | LLVMOpcode::LLVMMul
                | LLVMOpcode::LLVMUDiv
                | LLVMOpcode::LLVMSDiv
                | LLVMOpcode::LLVMURem
                | LLVMOpcode::LLVMSRem
                | LLVMOpcode::LLVMShl
                | LLVMOpcode::LLVMLShr
                | LLVMOpcode::LLVMAShr
                | LLVMOpcode::LLVMAnd
                | LLVMOpcode::LLVMOr
                | LLVMOpcode::LLVMXor => both(of(0), of(1)),
                // A pointer made from an address and an offset is inside the
                // same object. One taken out of a number that packs several
                // things is exactly what was put there, so it stands for itself:
                // a pointer never keeps more than one object alive.
                LLVMOpcode::LLVMIntToPtr => {
                    let from = of(0);
                    if from.len() == 1 && is_offset_address(LLVMGetOperand(value, 0)) {
                        from
                    } else {
                        vec![value]
                    }
                }
                LLVMOpcode::LLVMPHI | LLVMOpcode::LLVMSelect if is_pointer(value) => vec![value],
                LLVMOpcode::LLVMCall if returns_interior(value) => of(0),
                _ if is_pointer(value) => vec![value],
                _ => Vec::new(),
            }
        }
    }
}

/// Whether `number` is an address moved by constant offsets, also through `phi`s
/// and `select`s.
unsafe fn is_offset_address(number: LLVMValueRef) -> bool {
    unsafe {
        let mut seen = HashSet::new();
        let mut next = vec![number];
        let mut from_pointer = false;
        while let Some(value) = next.pop() {
            if LLVMIsAInstruction(value).is_null() || !seen.insert(value) {
                continue;
            }
            let constant = |at| !LLVMIsAConstantInt(LLVMGetOperand(value, at)).is_null();
            match LLVMGetInstructionOpcode(value) {
                LLVMOpcode::LLVMPtrToInt => from_pointer = true,
                LLVMOpcode::LLVMAdd | LLVMOpcode::LLVMSub if constant(1) => {
                    next.push(LLVMGetOperand(value, 0));
                }
                LLVMOpcode::LLVMAdd if constant(0) => next.push(LLVMGetOperand(value, 1)),
                LLVMOpcode::LLVMTrunc
                | LLVMOpcode::LLVMZExt
                | LLVMOpcode::LLVMSExt
                | LLVMOpcode::LLVMFreeze => next.push(LLVMGetOperand(value, 0)),
                LLVMOpcode::LLVMPHI | LLVMOpcode::LLVMSelect => next.extend(incoming(value)),
                _ => return false,
            }
        }
        from_pointer
    }
}

/// The calls that answer an address inside, or owned by, the object passed
/// first.
const INTERIOR: [&str; 7] = [
    crate::emit::ARRAY_ELEMENT,
    "zirk_rt_array_element",
    "zirk_rt_list_element",
    "zirk_rt_list_element_or_null",
    "zirk_rt_deque_element",
    "zirk_rt_priority_queue_element",
    "zirk_rt_map_find_word",
];

/// Whether what `call` returns is kept valid by the object passed first.
unsafe fn returns_interior(call: LLVMValueRef) -> bool {
    unsafe { called_name(call).is_some_and(|name| INTERIOR.iter().any(|at| at.as_bytes() == name)) }
}

/// The values a `phi` or `select` chooses among.
unsafe fn incoming(merge: LLVMValueRef) -> Vec<LLVMValueRef> {
    unsafe {
        if LLVMIsAPHINode(merge).is_null() {
            vec![LLVMGetOperand(merge, 1), LLVMGetOperand(merge, 2)]
        } else {
            (0..LLVMCountIncoming(merge))
                .map(|at| LLVMGetIncomingValue(merge, at))
                .collect()
        }
    }
}

/// Reads the pointers of every aggregate value out of it where it is defined,
/// and gives every merge of interior pointers a merge of their objects.
unsafe fn words_of(value: LLVMValueRef) -> usize {
    unsafe {
        if is_integer(value) {
            LLVMGetIntTypeWidth(LLVMTypeOf(value)).div_ceil(64).max(1) as usize
        } else {
            1
        }
    }
}

/// The 64-bit words of the integer `merge`, as pointers, read where it can first
/// be used.
unsafe fn read_words(
    merge: LLVMValueRef,
    words: usize,
    pointer: LLVMTypeRef,
    builder: LLVMBuilderRef,
) -> Vec<LLVMValueRef> {
    unsafe {
        let mut at = LLVMGetNextInstruction(merge);
        while !LLVMIsAPHINode(at).is_null() {
            at = LLVMGetNextInstruction(at);
        }
        LLVMPositionBuilderBefore(builder, at);
        LLVMSetCurrentDebugLocation2(builder, LLVMInstructionGetDebugLoc(at));
        (0..words as u64)
            .map(|word| {
                let ty = LLVMTypeOf(merge);
                let mut value = merge;
                if word > 0 {
                    let shift = LLVMConstInt(ty, word * 64, 0);
                    value = LLVMBuildLShr(builder, value, shift, c"word".as_ptr());
                }
                if LLVMGetIntTypeWidth(ty) > 64 {
                    let context = LLVMGetTypeContext(ty);
                    let narrow = LLVMInt64TypeInContext(context);
                    value = LLVMBuildTrunc(builder, value, narrow, c"word".as_ptr());
                }
                LLVMBuildIntToPtr(builder, value, pointer, c"word".as_ptr())
            })
            .collect()
    }
}

unsafe fn values_of(
    function: LLVMValueRef,
    builder: LLVMBuilderRef,
    registered: &[LLVMValueRef],
    layout: LLVMTargetDataRef,
) -> Result<Values, String> {
    unsafe {
        let blocks = blocks_of(function);
        let mut fields = HashMap::new();
        let mut reads = HashSet::new();
        let mut aggregates = (0..LLVMCountParams(function))
            .map(|at| LLVMGetParam(function, at))
            .collect::<Vec<_>>();
        aggregates.extend(
            blocks
                .iter()
                .flat_map(|&block| instructions_of(block))
                .filter(|&instruction| {
                    LLVMGetInstructionOpcode(instruction) != LLVMOpcode::LLVMInsertValue
                }),
        );
        for value in aggregates {
            let paths = pointer_fields(LLVMTypeOf(value));
            if paths.is_empty() || LLVMGetFirstUse(value).is_null() {
                continue;
            }
            let mut at = if LLVMIsAArgument(value).is_null() {
                LLVMGetNextInstruction(value)
            } else {
                LLVMGetFirstInstruction(blocks[0])
            };
            while !LLVMIsAPHINode(at).is_null() || !LLVMIsAAllocaInst(at).is_null() {
                at = LLVMGetNextInstruction(at);
            }
            LLVMPositionBuilderBefore(builder, at);
            LLVMSetCurrentDebugLocation2(builder, LLVMInstructionGetDebugLoc(at));
            let read = paths
                .iter()
                .map(|path| {
                    path.iter().fold(value, |inside, &index| {
                        let read = LLVMBuildExtractValue(builder, inside, index, c"held".as_ptr());
                        reads.insert(read);
                        read
                    })
                })
                .collect();
            fields.insert(value, read);
        }

        let mut values = Values {
            fields,
            reads,
            merged: HashMap::new(),
            loaded: HashMap::new(),
            known: RefCell::default(),
        };
        let merges = blocks
            .iter()
            .flat_map(|&block| instructions_of(block))
            .filter(|&instruction| {
                matches!(
                    LLVMGetInstructionOpcode(instruction),
                    LLVMOpcode::LLVMPHI | LLVMOpcode::LLVMSelect
                ) && (is_pointer(instruction) || is_integer(instruction))
            })
            .collect::<Vec<_>>();
        let pointer = LLVMPointerTypeInContext(LLVMGetTypeContext(LLVMTypeOf(function)), 0);
        // Answered in program order, a long chain of arithmetic is not walked
        // by recursion from its end.
        let prime = |values: &Values| {
            for &block in &blocks {
                for instruction in instructions_of(block) {
                    values.roots(instruction);
                }
            }
        };
        prime(&values);
        // The merges whose own words are their roots, and those words.
        let mut gathering = HashSet::new();
        loop {
            let mut changed = false;
            for &merge in &merges {
                let mut needed = 0;
                for chosen in incoming(merge) {
                    let roots = values.roots(chosen);
                    let derived = !roots.is_empty() && (is_integer(merge) || roots != [chosen]);
                    if derived {
                        needed = needed.max(roots.len());
                    }
                }
                let have = values.merged.get(&merge).map_or(0, Vec::len);
                if needed <= have || gathering.contains(&merge) {
                    continue;
                }
                changed = true;
                // A number that packs addresses holds at most one in each of its
                // words. A loop that packs another one in at every turn would ask
                // for ever more `phi`s, so its words are rooted instead.
                let words = words_of(merge);
                if needed > words {
                    if is_integer(merge) && LLVMGetIntTypeWidth(LLVMTypeOf(merge)) < 64 {
                        return Err(format!(
                            "`{}` gathers addresses in a number too narrow to hold them",
                            String::from_utf8_lossy(crate::roots::name_of(function))
                        ));
                    }
                    for object in values.merged.remove(&merge).unwrap_or_default() {
                        LLVMInstructionEraseFromParent(object);
                    }
                    let held = read_words(merge, words, pointer, builder);
                    for &word in &held {
                        values.merged.insert(word, vec![word]);
                        gathering.insert(word);
                    }
                    values.merged.insert(merge, held);
                    gathering.insert(merge);
                    values.known.get_mut().clear();
                    continue;
                }
                LLVMPositionBuilderBefore(builder, merge);
                LLVMSetCurrentDebugLocation2(builder, LLVMInstructionGetDebugLoc(merge));
                let added = (have..needed)
                    .map(|_| {
                        if LLVMIsAPHINode(merge).is_null() {
                            let null = LLVMConstNull(pointer);
                            // Built over an unknown condition so that it stays
                            // an instruction, and pointed at the real one.
                            let condition = LLVMGetOperand(merge, 0);
                            LLVMBuildSelect(builder, condition, null, null, c"object".as_ptr())
                        } else {
                            LLVMBuildPhi(builder, pointer, c"object".as_ptr())
                        }
                    })
                    .collect::<Vec<_>>();
                values.merged.entry(merge).or_default().extend(added);
                values.known.get_mut().clear();
            }
            if !changed {
                prime(&values);
                changed = read_stack_words(function, &mut values, registered, builder, layout)?;
                if !changed {
                    break;
                }
            }
            prime(&values);
        }
        // In program order: the order operands are set in is the order of the
        // use lists, which reaches the object file.
        for &merge in &merges {
            let Some(objects) = values.merged.get(&merge) else {
                continue;
            };
            if gathering.contains(&merge) {
                continue;
            }
            let chosen = incoming(merge);
            for (at, &object) in objects.iter().enumerate() {
                let of = |value| {
                    values
                        .roots(value)
                        .get(at)
                        .copied()
                        .unwrap_or_else(|| LLVMConstNull(pointer))
                };
                if LLVMIsAPHINode(merge).is_null() {
                    LLVMSetOperand(object, 1, of(chosen[0]));
                    LLVMSetOperand(object, 2, of(chosen[1]));
                } else {
                    for (edge, &value) in chosen.iter().enumerate() {
                        let mut value = of(value);
                        let mut block = LLVMGetIncomingBlock(merge, edge as u32);
                        LLVMAddIncoming(object, &mut value, &mut block, 1);
                    }
                }
            }
        }
        Ok(values)
    }
}

/// The words of the stack that hold references: those in the frame, those a
/// reference is written into, and the payload of each union.
unsafe fn reference_words(
    function: LLVMValueRef,
    values: &Values,
    registered: &[LLVMValueRef],
    layout: LLVMTargetDataRef,
) -> HashSet<(LLVMValueRef, u64)> {
    unsafe {
        let all = blocks_of(function)
            .into_iter()
            .flat_map(|block| instructions_of(block))
            .collect::<Vec<_>>();
        let stores = || {
            all.iter()
                .copied()
                .filter(|&instruction| !LLVMIsAStoreInst(instruction).is_null())
        };
        let mut words = registered
            .iter()
            .filter_map(|&address| place_of(address, layout))
            .map(|(slot, offset)| (slot, offset / 8))
            .collect::<HashSet<_>>();
        let tables = union_tables(function);
        for store in stores() {
            let value = LLVMGetOperand(store, 0);
            let into = LLVMGetOperand(store, 1);
            if slot_of(into).is_some_and(|slot| tables.contains(&slot))
                && let Some((slot, offset)) = place_of(value, layout)
            {
                // The first word of a union is its tag.
                let size = LLVMABISizeOfType(layout, LLVMGetAllocatedType(slot));
                words.extend((offset / 8 + 1..size.div_ceil(8)).map(|word| (slot, word)));
            } else if !values.roots(value).is_empty()
                && let Some((slot, offset)) = place_of(into, layout)
            {
                let size = LLVMABISizeOfType(layout, LLVMTypeOf(value));
                words.extend((offset / 8..(offset + size).div_ceil(8)).map(|word| (slot, word)));
            }
        }
        words
    }
}

/// The tables of the unions `function` registers.
unsafe fn union_tables(function: LLVMValueRef) -> HashSet<LLVMValueRef> {
    unsafe {
        instructions_of(blocks_of(function)[0])
            .into_iter()
            .filter(|&instruction| {
                called_name(instruction) == Some(symbols::PUSH_UNION_ROOTS.as_bytes())
            })
            .map(|instruction| LLVMGetOperand(instruction, 0))
            .collect()
    }
}

/// Whether `load` is only compared or branched on, as a tag or a flag is.
unsafe fn only_tested(load: LLVMValueRef) -> bool {
    unsafe {
        let mut next = LLVMGetFirstUse(load);
        while !next.is_null() {
            let user = LLVMGetUser(next);
            next = LLVMGetNextUse(next);
            let tests = !LLVMIsAICmpInst(user).is_null()
                || !LLVMIsASwitchInst(user).is_null()
                || !LLVMIsABranchInst(user).is_null();
            if !tests {
                return false;
            }
        }
        true
    }
}

/// LLVM copies references through numbers. Where one is read from a word of the
/// stack that holds a reference, the word is read as a reference too, so that it
/// is kept for as long as what was read. Whether any read was found.
unsafe fn read_stack_words(
    function: LLVMValueRef,
    values: &mut Values,
    registered: &[LLVMValueRef],
    builder: LLVMBuilderRef,
    layout: LLVMTargetDataRef,
) -> Result<bool, String> {
    unsafe {
        let words = reference_words(function, values, registered, layout);
        let slots = words.iter().map(|&(slot, _)| slot).collect::<HashSet<_>>();
        let context = LLVMGetTypeContext(LLVMTypeOf(function));
        let pointer = LLVMPointerTypeInContext(context, 0);
        let refused = |what: &str| {
            Err(format!(
                "`{}` {what}",
                String::from_utf8_lossy(crate::roots::name_of(function))
            ))
        };
        let mut found = false;
        for block in blocks_of(function) {
            for instruction in instructions_of(block) {
                if let Some(name) = called_name(instruction)
                    && (name.starts_with(b"llvm.memcpy") || name.starts_with(b"llvm.memmove"))
                    && slot_of(LLVMGetOperand(instruction, 1))
                        .is_some_and(|slot| slots.contains(&slot))
                {
                    return refused("copies references inside its stack as bytes");
                }
                if LLVMIsALoadInst(instruction).is_null()
                    || values.fields.contains_key(&instruction)
                {
                    continue;
                }
                let ty = LLVMTypeOf(instruction);
                let numbers = is_number(ty);
                let from = LLVMGetOperand(instruction, 0);
                let Some(slot) = slot_of(from).filter(|slot| slots.contains(slot)) else {
                    continue;
                };
                if !numbers || only_tested(instruction) {
                    continue;
                }
                let Some((_, offset)) = place_of(from, layout) else {
                    return refused("reads a reference at a computed place in its stack");
                };
                let size = LLVMABISizeOfType(layout, ty);
                let covered = (offset / 8..(offset + size).div_ceil(8))
                    .filter(|&word| words.contains(&(slot, word)))
                    .collect::<Vec<_>>();
                if covered.is_empty() {
                    continue;
                }
                LLVMPositionBuilderBefore(builder, LLVMGetNextInstruction(instruction));
                LLVMSetCurrentDebugLocation2(builder, LLVMInstructionGetDebugLoc(instruction));
                let held = covered
                    .into_iter()
                    .map(|word| {
                        let mut at = LLVMConstInt(LLVMInt64TypeInContext(context), word * 8, 0);
                        let address = LLVMBuildInBoundsGEP2(
                            builder,
                            LLVMInt8TypeInContext(context),
                            slot,
                            &mut at,
                            1,
                            c"word".as_ptr(),
                        );
                        LLVMBuildLoad2(builder, pointer, address, c"held".as_ptr())
                    })
                    .collect::<Vec<_>>();
                values.reads.extend(held.iter().copied());
                values.fields.insert(instruction, held);
                values.loaded.insert(instruction, offset);
                found = true;
            }
        }
        if found {
            values.known.get_mut().clear();
        }
        Ok(found)
    }
}

/// Refuses a function with a way of moving a reference that the rooting above
/// is not known to follow. Everything not listed here is refused: the module is
/// then rooted slot by slot, which is slower and keeps more.
unsafe fn check_shapes(
    function: LLVMValueRef,
    values: &Values,
    registered: &[LLVMValueRef],
    layout: LLVMTargetDataRef,
) -> Result<(), String> {
    unsafe {
        let refused = |what: &str| {
            Err(format!(
                "`{}` {what}",
                String::from_utf8_lossy(crate::roots::name_of(function))
            ))
        };
        let words = reference_words(function, values, registered, layout);
        let slots = words.iter().map(|&(slot, _)| slot).collect::<HashSet<_>>();
        let rooted = |value| !values.roots(value).is_empty();
        let rooted_number = |value| !is_pointer(value) && rooted(value);
        let unions = union_tables(function);
        for block in blocks_of(function) {
            for instruction in instructions_of(block) {
                let opcode = LLVMGetInstructionOpcode(instruction);
                let ty = LLVMTypeOf(instruction);
                let operands = (0..LLVMGetNumOperands(instruction))
                    .map(|at| LLVMGetOperand(instruction, at as u32))
                    .filter(|&operand| LLVMIsABasicBlock(operand).is_null())
                    .collect::<Vec<_>>();
                if LLVMGetTypeKind(ty) == LLVMTypeKind::LLVMVectorTypeKind
                    && LLVMGetTypeKind(LLVMGetElementType(ty)) == LLVMTypeKind::LLVMPointerTypeKind
                {
                    return refused("has a vector of references");
                }
                if LLVMGetTypeKind(ty) == LLVMTypeKind::LLVMVectorTypeKind
                    && operands.iter().any(|&operand| rooted_number(operand))
                {
                    return refused("moves a reference through a vector");
                }
                match opcode {
                    LLVMOpcode::LLVMAtomicRMW | LLVMOpcode::LLVMAtomicCmpXchg
                        if slot_of(operands[0]).is_some_and(|slot| slots.contains(&slot)) =>
                    {
                        return refused("updates a reference in its stack atomically");
                    }
                    LLVMOpcode::LLVMVAArg | LLVMOpcode::LLVMCallBr => {
                        return refused("has an instruction references are not followed through");
                    }
                    // Only the calls that answer an address inside an argument
                    // pass its object on.
                    LLVMOpcode::LLVMCall => {
                        if operands.iter().any(|&operand| {
                            is_aggregate(LLVMTypeOf(operand))
                                && !has_byte_storage(LLVMTypeOf(operand))
                                && !carries_no_number(operand, values)
                        }) {
                            return refused("passes a number reference in an aggregate");
                        }
                        let intrinsic =
                            called_name(instruction).filter(|name| name.starts_with(b"llvm."));
                        if let Some(name) = intrinsic {
                            if (name.starts_with(b"llvm.memcpy")
                                || name.starts_with(b"llvm.memmove"))
                                && slot_of(operands[1]).is_some_and(|slot| slots.contains(&slot))
                            {
                                return refused("copies references inside its stack as bytes");
                            }
                            if carries(ty)
                                && !is_arithmetic(name)
                                && operands.iter().any(|&operand| rooted_number(operand))
                            {
                                return refused("moves a reference through an intrinsic");
                            }
                        }
                    }
                    // A union on its way out of the function is nobody
                    // else's to hold: the caller receives it.
                    LLVMOpcode::LLVMPHI | LLVMOpcode::LLVMSelect
                        if is_aggregate(ty)
                            && !carries_no_number(instruction, values)
                            && !only_returned(instruction) =>
                    {
                        return refused("chooses between aggregates that hold a number reference");
                    }
                    LLVMOpcode::LLVMRet
                        if operands.first().is_some_and(|&value| {
                            is_aggregate(LLVMTypeOf(value))
                                && !has_byte_storage(LLVMTypeOf(value))
                                && !carries_no_number(value, values)
                        }) =>
                    {
                        return refused("returns a number reference in an aggregate");
                    }
                    LLVMOpcode::LLVMStore => {
                        let value = operands[0];
                        if slot_of(operands[1]).is_some()
                            && is_aggregate(LLVMTypeOf(value))
                            && !carries_no_number(value, values)
                        {
                            return refused("stores an aggregate that holds a number reference");
                        }
                    }
                    LLVMOpcode::LLVMLoad => {
                        check_load(instruction, values, &words, &slots, layout).or_else(refused)?;
                    }
                    _ => {}
                }
                if union_bytes(instruction, values) && !used_before_safepoint(instruction, &unions)
                {
                    return refused("keeps the bytes of a union across a safepoint");
                }
            }
        }
        Ok(())
    }
}

/// A read from a word of the stack that holds a reference is a pointer, a number
/// whose words are all read as references too, or an aggregate that has a
/// pointer field on each such word.
unsafe fn check_load(
    load: LLVMValueRef,
    values: &Values,
    words: &HashSet<(LLVMValueRef, u64)>,
    slots: &HashSet<LLVMValueRef>,
    layout: LLVMTargetDataRef,
) -> Result<(), &'static str> {
    unsafe {
        let ty = LLVMTypeOf(load);
        let from = LLVMGetOperand(load, 0);
        let Some(slot) = slot_of(from).filter(|slot| slots.contains(slot)) else {
            return Ok(());
        };
        if is_pointer(load) || only_tested(load) || is_integer(load) && !is_number(ty) {
            return Ok(());
        }
        let Some((_, offset)) = place_of(from, layout) else {
            return Err("reads a reference at a computed place in its stack");
        };
        let size = LLVMABISizeOfType(layout, ty);
        let covered = (offset / 8..(offset + size).div_ceil(8))
            .filter(|&word| words.contains(&(slot, word)))
            .collect::<Vec<_>>();
        if covered.is_empty() {
            return Ok(());
        }
        if is_number(ty) {
            // Words found after this read was rooted would be missing.
            let held = values.fields.get(&load).map_or(0, Vec::len);
            return if held == covered.len() {
                Ok(())
            } else {
                Err("reads a number that holds references it does not root")
            };
        }
        let fields = pointer_fields(ty)
            .into_iter()
            .map(|path| {
                let indices = std::iter::once(0)
                    .chain(path.into_iter().map(u64::from))
                    .collect::<Vec<_>>();
                offset + offset_of(ty, &indices, layout)
            })
            .collect::<HashSet<_>>();
        if is_aggregate(ty) && covered.iter().all(|&word| fields.contains(&(word * 8))) {
            Ok(())
        } else {
            Err("reads a reference in a shape that is not followed")
        }
    }
}

/// Whether nothing in the aggregate `value` but its pointers holds a reference.
unsafe fn carries_no_number(value: LLVMValueRef, values: &Values) -> bool {
    unsafe {
        let mut seen = HashSet::new();
        let mut next = vec![value];
        while let Some(value) = next.pop() {
            if LLVMIsAInstruction(value).is_null() || !seen.insert(value) {
                continue;
            }
            match LLVMGetInstructionOpcode(value) {
                LLVMOpcode::LLVMInsertValue => {
                    let inserted = LLVMGetOperand(value, 1);
                    if is_number(LLVMTypeOf(inserted)) && !values.roots(inserted).is_empty() {
                        return false;
                    }
                    next.push(LLVMGetOperand(value, 0));
                    next.push(inserted);
                }
                LLVMOpcode::LLVMPHI | LLVMOpcode::LLVMSelect => next.extend(incoming(value)),
                _ => {}
            }
        }
        true
    }
}

/// Whether `value` is the storage of a union that no stack word accounts for: it
/// was passed in, returned by a call or read from the heap.
unsafe fn union_bytes(value: LLVMValueRef, values: &Values) -> bool {
    unsafe {
        matches!(
            LLVMGetInstructionOpcode(value),
            LLVMOpcode::LLVMCall | LLVMOpcode::LLVMLoad
        ) && !values.loaded.contains_key(&value)
            && has_byte_storage(LLVMTypeOf(value))
    }
}

unsafe fn has_byte_storage(ty: LLVMTypeRef) -> bool {
    unsafe {
        match LLVMGetTypeKind(ty) {
            LLVMTypeKind::LLVMStructTypeKind => (0..LLVMCountStructElementTypes(ty))
                .any(|index| has_byte_storage(LLVMStructGetTypeAtIndex(ty, index))),
            LLVMTypeKind::LLVMArrayTypeKind => {
                let element = LLVMGetElementType(ty);
                (LLVMGetTypeKind(element) == LLVMTypeKind::LLVMIntegerTypeKind
                    && LLVMGetIntTypeWidth(element) == 8
                    && LLVMGetArrayLength2(ty) >= 8)
                    || has_byte_storage(element)
            }
            _ => false,
        }
    }
}

/// Whether nothing is done with `value` but returning it.
unsafe fn only_returned(value: LLVMValueRef) -> bool {
    unsafe {
        let mut next = LLVMGetFirstUse(value);
        while !next.is_null() {
            let user = LLVMGetUser(next);
            next = LLVMGetNextUse(next);
            if LLVMIsAReturnInst(user).is_null() {
                return false;
            }
        }
        true
    }
}

/// The intrinsics the compiler's own arithmetic turns into. LLVM does not copy
/// references with them.
fn is_arithmetic(name: &[u8]) -> bool {
    [
        &b".with.overflow."[..],
        b".sat.",
        b"llvm.smax.",
        b"llvm.smin.",
        b"llvm.umax.",
        b"llvm.umin.",
        b"llvm.abs.",
    ]
    .iter()
    .any(|part| name.windows(part.len()).any(|window| window == *part))
}

/// Whether what is taken out of the union `value` is only tested, returned or
/// put into a registered union, all before the thread can next be stopped.
unsafe fn used_before_safepoint(value: LLVMValueRef, unions: &HashSet<LLVMValueRef>) -> bool {
    unsafe {
        let block = LLVMGetInstructionParent(value);
        let order = instructions_of(block);
        let first = order.iter().position(|&at| at == value).unwrap_or(0);
        let stop = order[first + 1..]
            .iter()
            .position(|&at| is_safepoint(at))
            .map_or(order.len(), |at| first + 1 + at);
        let allowed = order[first + 1..(stop + 1).min(order.len())]
            .iter()
            .copied()
            .collect::<HashSet<_>>();
        let mut next = vec![value];
        while let Some(value) = next.pop() {
            let mut at = LLVMGetFirstUse(value);
            while !at.is_null() {
                let user = LLVMGetUser(at);
                at = LLVMGetNextUse(at);
                if !allowed.contains(&user) {
                    return false;
                }
                match LLVMGetInstructionOpcode(user) {
                    LLVMOpcode::LLVMExtractValue
                    | LLVMOpcode::LLVMInsertValue
                    | LLVMOpcode::LLVMZExt
                    | LLVMOpcode::LLVMShl
                    | LLVMOpcode::LLVMOr => next.push(user),
                    LLVMOpcode::LLVMStore => {
                        if slot_of(LLVMGetOperand(user, 1))
                            .is_none_or(|slot| !unions.contains(&slot))
                        {
                            return false;
                        }
                    }
                    LLVMOpcode::LLVMRet
                    | LLVMOpcode::LLVMICmp
                    | LLVMOpcode::LLVMSwitch
                    | LLVMOpcode::LLVMBr => {}
                    _ => return false,
                }
            }
        }
        true
    }
}

unsafe fn is_aggregate(ty: LLVMTypeRef) -> bool {
    unsafe {
        matches!(
            LLVMGetTypeKind(ty),
            LLVMTypeKind::LLVMStructTypeKind | LLVMTypeKind::LLVMArrayTypeKind
        )
    }
}

/// Whether a value of type `ty` is a scalar that can hold a reference's bytes.
unsafe fn is_number(ty: LLVMTypeRef) -> bool {
    unsafe {
        match LLVMGetTypeKind(ty) {
            LLVMTypeKind::LLVMIntegerTypeKind => LLVMGetIntTypeWidth(ty) >= 8,
            LLVMTypeKind::LLVMVectorTypeKind => false,
            _ => is_floating(ty),
        }
    }
}

unsafe fn is_floating(ty: LLVMTypeRef) -> bool {
    unsafe {
        !matches!(
            LLVMGetTypeKind(ty),
            LLVMTypeKind::LLVMIntegerTypeKind
                | LLVMTypeKind::LLVMPointerTypeKind
                | LLVMTypeKind::LLVMStructTypeKind
                | LLVMTypeKind::LLVMArrayTypeKind
                | LLVMTypeKind::LLVMVoidTypeKind
                | LLVMTypeKind::LLVMMetadataTypeKind
                | LLVMTypeKind::LLVMLabelTypeKind
                | LLVMTypeKind::LLVMTokenTypeKind
        )
    }
}

/// Whether a value of type `ty` has room for a reference.
unsafe fn carries(ty: LLVMTypeRef) -> bool {
    unsafe {
        is_aggregate(ty)
            || LLVMGetTypeKind(ty) == LLVMTypeKind::LLVMPointerTypeKind
            || LLVMGetTypeKind(ty) == LLVMTypeKind::LLVMIntegerTypeKind
                && LLVMGetIntTypeWidth(ty) >= 8
    }
}

/// What was last inserted where `extract` reads: `Some(None)` if nothing was,
/// and `None` if that cannot be told from the insertions.
unsafe fn inserted(extract: LLVMValueRef) -> Option<Option<LLVMValueRef>> {
    unsafe {
        let indices = |value| {
            std::slice::from_raw_parts(LLVMGetIndices(value), LLVMGetNumIndices(value) as usize)
        };
        let wanted = indices(extract);
        let mut aggregate = LLVMGetOperand(extract, 0);
        loop {
            if !LLVMIsAInsertValueInst(aggregate).is_null() {
                let at = indices(aggregate);
                if at == wanted {
                    return Some(Some(LLVMGetOperand(aggregate, 1)));
                }
                if at.iter().zip(wanted).all(|(a, b)| a == b) {
                    return None;
                }
                aggregate = LLVMGetOperand(aggregate, 0);
            } else if LLVMIsAConstantAggregateZero(aggregate).is_null()
                && LLVMIsPoison(aggregate) == 0
                && LLVMIsUndef(aggregate) == 0
            {
                return None;
            } else {
                return Some(None);
            }
        }
    }
}

/// Where a byte of an integer comes from, as far as a reference in it goes.
#[derive(Clone, Copy, PartialEq)]
enum Lane {
    /// No part of a reference.
    Free,
    /// This byte of one.
    At(u64),
    /// Part of one, from a place that cannot be told.
    Unknown,
}

impl Lane {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Free, lane) | (lane, Self::Free) => lane,
            (first, second) if first == second => first,
            _ => Self::Unknown,
        }
    }
}

/// The bytes of the integer `number`, the lowest first. LLVM copies a reference
/// in pieces and puts it back together with shifts and masks.
unsafe fn lanes(number: LLVMValueRef, values: &Values) -> Vec<Lane> {
    unsafe {
        let width = |value| LLVMGetIntTypeWidth(LLVMTypeOf(value)).div_ceil(8) as usize;
        // Only instructions that hold a reference have bytes of one.
        let holds = |value: LLVMValueRef| {
            is_integer(value)
                && !LLVMIsAInstruction(value).is_null()
                && !values.roots(value).is_empty()
        };
        let mut order = Vec::new();
        let mut seen = HashSet::new();
        let mut next = vec![number];
        while let Some(value) = next.pop() {
            if holds(value) && seen.insert(value) {
                order.push(value);
                next.extend(
                    (0..LLVMGetNumOperands(value))
                        .map(|at| LLVMGetOperand(value, at as u32))
                        .filter(|&operand| LLVMIsABasicBlock(operand).is_null()),
                );
            }
        }
        let mut known: HashMap<_, _> = order
            .iter()
            .map(|&value| (value, vec![Lane::Free; width(value)]))
            .collect();
        loop {
            let mut changed = false;
            // Operands were found after their users, so they go first.
            for &value in order.iter().rev() {
                let size = width(value);
                let of = |at: u32| {
                    let operand = LLVMGetOperand(value, at);
                    known.get(&operand).cloned().unwrap_or_default()
                };
                let lane = |from: &[Lane], at: usize| from.get(at).copied().unwrap_or(Lane::Free);
                let constant = |at: u32| {
                    let operand = LLVMGetOperand(value, at);
                    (!LLVMIsAConstantInt(operand).is_null() && width(operand) <= 8)
                        .then(|| LLVMConstIntGetZExtValue(operand))
                };
                let whole = || (0..size as u64).map(Lane::At).collect::<Vec<_>>();
                let lost = || vec![Lane::Unknown; size];
                let found = match LLVMGetInstructionOpcode(value) {
                    // The reference itself, as a number.
                    LLVMOpcode::LLVMPtrToInt => whole(),
                    // Read from the stack, each byte is where it was there.
                    LLVMOpcode::LLVMLoad if values.loaded.contains_key(&value) => {
                        let offset = values.loaded[&value];
                        (0..size as u64)
                            .map(|at| Lane::At((offset + at) % 8))
                            .collect()
                    }
                    LLVMOpcode::LLVMLoad | LLVMOpcode::LLVMExtractValue if size == 8 => whole(),
                    LLVMOpcode::LLVMTrunc
                    | LLVMOpcode::LLVMZExt
                    | LLVMOpcode::LLVMSExt
                    | LLVMOpcode::LLVMFreeze => {
                        let from = of(0);
                        (0..size).map(|at| lane(&from, at)).collect()
                    }
                    opcode @ (LLVMOpcode::LLVMLShr | LLVMOpcode::LLVMShl) => match constant(1) {
                        Some(bits) if bits.is_multiple_of(8) => {
                            let from = of(0);
                            let by = (bits / 8) as usize;
                            (0..size)
                                .map(|at| match opcode {
                                    LLVMOpcode::LLVMLShr => lane(&from, at + by),
                                    _ => {
                                        at.checked_sub(by).map_or(Lane::Free, |at| lane(&from, at))
                                    }
                                })
                                .collect()
                        }
                        _ => lost(),
                    },
                    LLVMOpcode::LLVMAnd if constant(1).is_some() => {
                        let from = of(0);
                        let mask = constant(1).unwrap_or(0);
                        (0..size)
                            .map(|at| match (mask >> (8 * at)) & 0xff {
                                0 => Lane::Free,
                                0xff => lane(&from, at),
                                _ => lane(&from, at).join(Lane::Unknown),
                            })
                            .collect()
                    }
                    LLVMOpcode::LLVMOr => {
                        let (first, second) = (of(0), of(1));
                        (0..size)
                            .map(|at| lane(&first, at).join(lane(&second, at)))
                            .collect()
                    }
                    LLVMOpcode::LLVMPHI | LLVMOpcode::LLVMSelect => {
                        let mut joined = vec![Lane::Free; size];
                        for from in incoming(value) {
                            if let Some(from) = known.get(&from) {
                                for (lane, &other) in joined.iter_mut().zip(from) {
                                    *lane = lane.join(other);
                                }
                            }
                        }
                        joined
                    }
                    _ => lost(),
                };
                // Joined with what it was, so that a loop settles.
                let now = known.get_mut(&value).expect("listed");
                for (lane, found) in now.iter_mut().zip(found) {
                    let joined = lane.join(found);
                    changed |= joined != *lane;
                    *lane = joined;
                }
            }
            if !changed {
                break;
            }
        }
        known.remove(&number).unwrap_or_else(|| {
            // A constant or an argument, taken as a whole reference if it is one.
            if values.roots(number).is_empty() {
                vec![Lane::Free; width(number)]
            } else {
                (0..width(number) as u64).map(Lane::At).collect()
            }
        })
    }
}

/// The words of stack memory, as a slot and an offset in it, that still hold
/// references after LLVM's passes and are not in the frame: what was stored
/// there is read from memory the collector has to see.
unsafe fn unregistered_stores(
    function: LLVMValueRef,
    push: LLVMValueRef,
    values: &Values,
    registered: &[LLVMValueRef],
    layout: LLVMTargetDataRef,
) -> Result<Vec<(LLVMValueRef, u64)>, String> {
    unsafe {
        let refused = |what: &str| {
            Err(format!(
                "`{}` {what}",
                String::from_utf8_lossy(crate::roots::name_of(function))
            ))
        };
        let mut listed = registered
            .iter()
            .filter_map(|&address| place_of(address, layout))
            .collect::<HashSet<_>>();
        let before = instructions_of(blocks_of(function)[0])
            .into_iter()
            .take_while(|&instruction| instruction != push)
            .collect::<Vec<_>>();
        // A union's storage is traced as the union it is, whatever the width of
        // the pieces that are written into it.
        let opening = instructions_of(blocks_of(function)[0]);
        let mut union_tables = HashSet::new();
        for &instruction in &opening {
            if called_name(instruction) == Some(symbols::PUSH_UNION_ROOTS.as_bytes()) {
                union_tables.insert(LLVMGetOperand(instruction, 0));
            }
        }
        let unions = opening
            .iter()
            .filter(|&&instruction| !LLVMIsAStoreInst(instruction).is_null())
            .filter(|&&instruction| {
                slot_of(LLVMGetOperand(instruction, 1))
                    .is_some_and(|slot| union_tables.contains(&slot))
            })
            .filter_map(|&instruction| slot_of(LLVMGetOperand(instruction, 0)))
            .collect::<HashSet<_>>();
        let mut written = HashSet::new();
        for &instruction in &before {
            if !LLVMIsAStoreInst(instruction).is_null()
                && let Some((slot, offset)) = place_of(LLVMGetOperand(instruction, 1), layout)
                && !values.roots(LLVMGetOperand(instruction, 0)).is_empty()
            {
                written.insert((slot, offset / 8 * 8));
            }
        }
        let mut found = Vec::new();
        for block in blocks_of(function) {
            for instruction in instructions_of(block) {
                if LLVMIsAStoreInst(instruction).is_null() {
                    continue;
                }
                let value = LLVMGetOperand(instruction, 0);
                let into = LLVMGetOperand(instruction, 1);
                if slot_of(into).is_none_or(|slot| unions.contains(&slot))
                    || values.roots(value).is_empty()
                {
                    continue;
                }
                let Some((slot, offset)) = place_of(into, layout) else {
                    return refused("stores a reference at a computed place in its stack");
                };
                let ty = LLVMTypeOf(value);
                // The bytes of the stored value that may be a reference, or a
                // piece of one: LLVM also copies a reference in parts.
                let pieces = if is_pointer(value) {
                    vec![(0, 8)]
                } else if is_integer(value) {
                    vec![(0, u64::from(LLVMGetIntTypeWidth(ty).div_ceil(8)))]
                } else if is_floating(ty) {
                    vec![(0, LLVMABISizeOfType(layout, ty))]
                } else {
                    pointer_fields(ty)
                        .into_iter()
                        .map(|path| {
                            let indices = std::iter::once(0)
                                .chain(path.into_iter().map(u64::from))
                                .collect::<Vec<_>>();
                            (offset_of(ty, &indices, layout), 8)
                        })
                        .collect()
                };
                // Every byte of a reference has to lie where it goes in a word,
                // because the collector reads whole words.
                if is_integer(value)
                    && lanes(value, values)
                        .into_iter()
                        .zip(offset..)
                        .any(|(lane, at)| match lane {
                            Lane::Free => false,
                            Lane::At(byte) => byte % 8 != at % 8,
                            Lane::Unknown => true,
                        })
                {
                    return refused("stores a reference across words of its stack");
                }
                for (at, size) in pieces {
                    let start = offset + at;
                    // A reference, and each word of a wider number, starts one.
                    let fits = if size >= 8 {
                        start.is_multiple_of(8)
                    } else {
                        start % 8 + size <= 8
                    };
                    if !fits {
                        return refused("stores a reference across words of its stack");
                    }
                    for word in (start / 8..).take(size.div_ceil(8) as usize) {
                        let place = (slot, word * 8);
                        if !listed.insert(place) {
                            continue;
                        }
                        if LLVMGetAlignment(slot) < 8
                            || LLVMABISizeOfType(layout, LLVMGetAllocatedType(slot)) < word * 8 + 8
                        {
                            return refused("keeps part of a reference outside a whole word");
                        }
                        if written.contains(&place) {
                            return refused("fills a slot before its frame clears it");
                        }
                        if LLVMGetInstructionParent(slot) != LLVMGetInstructionParent(push)
                            || before_in_block(push, slot)
                        {
                            return refused("declares a slot after its frame");
                        }
                        found.push(place);
                    }
                }
            }
        }
        Ok(found)
    }
}

/// Whether `first` comes before `second` in their block.
unsafe fn before_in_block(first: LLVMValueRef, second: LLVMValueRef) -> bool {
    unsafe {
        std::iter::successors(Some(first), |&at| {
            let next = LLVMGetNextInstruction(at);
            (!next.is_null()).then_some(next)
        })
        .skip(1)
        .any(|at| at == second)
    }
}

/// What a cell is known to hold.
#[derive(Clone, Copy, PartialEq)]
enum Holds {
    Nothing,
    Value(usize),
    Unknown,
}

unsafe fn root_function(
    function: LLVMValueRef,
    builder: LLVMBuilderRef,
    holders: &HashSet<LLVMValueRef>,
    layout: LLVMTargetDataRef,
) -> Result<bool, String> {
    unsafe {
        let Some(push) = frame_push(function) else {
            return Ok(false);
        };
        let blocks = blocks_of(function);
        let entry = blocks[0];
        let table = LLVMGetOperand(push, 0);
        let old = if LLVMIsAAllocaInst(table).is_null() {
            Vec::new()
        } else {
            registrations(function, table)
        };
        let mut kept = old.iter().map(|&(_, address)| address).collect::<Vec<_>>();

        let collects = blocks
            .iter()
            .flat_map(|&block| instructions_of(block))
            .any(|instruction| is_safepoint(instruction));
        if !collects {
            crate::roots::drop_frame(&blocks);
            return Ok(true);
        }

        let values = values_of(function, builder, &kept, layout)?;
        check_shapes(function, &values, &kept, layout)?;
        let hidden = unregistered_stores(function, push, &values, &kept, layout)?;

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

        // Number the values that can be roots, in program order.
        let mut numbers: HashMap<LLVMValueRef, usize> = HashMap::new();
        let mut rootable: Vec<LLVMValueRef> = Vec::new();
        let mut number = |value: LLVMValueRef| {
            *numbers.entry(value).or_insert_with(|| {
                rootable.push(value);
                rootable.len() - 1
            })
        };
        let mut uses: HashMap<LLVMValueRef, Vec<usize>> = HashMap::new();
        // What the successors' `phi`s take from each block.
        let mut leaving = vec![Vec::new(); blocks.len()];
        for instructions in &code {
            for &instruction in instructions {
                if !LLVMIsAPHINode(instruction).is_null() {
                    for edge in 0..LLVMCountIncoming(instruction) {
                        let from = block_index[&LLVMGetIncomingBlock(instruction, edge)];
                        for root in values.roots(LLVMGetIncomingValue(instruction, edge)) {
                            leaving[from].push(number(root));
                        }
                    }
                    continue;
                }
                if values.reads.contains(&instruction) {
                    continue;
                }
                let mut used = Vec::new();
                for index in 0..LLVMGetNumOperands(instruction) {
                    let operand = LLVMGetOperand(instruction, index as u32);
                    if LLVMIsABasicBlock(operand).is_null() {
                        used.extend(values.roots(operand).into_iter().map(&mut number));
                    }
                }
                if !used.is_empty() {
                    uses.insert(instruction, used);
                }
            }
        }
        // At a call to a function that roots what it needs, the caller keeps
        // only what is not simply one of its arguments.
        let mut kept_here: HashMap<LLVMValueRef, Vec<usize>> = HashMap::new();
        for &instruction in code.iter().flatten() {
            if LLVMIsACallInst(instruction).is_null()
                || !holders.contains(&LLVMGetCalledValue(instruction))
                || !uses.contains_key(&instruction)
            {
                continue;
            }
            let arguments = LLVMGetNumArgOperands(instruction);
            let mut kept = Vec::new();
            for index in 0..LLVMGetNumOperands(instruction) as u32 {
                let operand = LLVMGetOperand(instruction, index);
                if LLVMIsABasicBlock(operand).is_null() {
                    let roots = values.roots(operand);
                    if index >= arguments || !values.holds_as_passed(operand) {
                        kept.extend(roots.iter().map(|root| numbers[root]));
                    }
                }
            }
            kept_here.insert(instruction, kept);
        }
        let count = rootable.len();
        // The number each instruction defines, if any.
        let definitions = rootable
            .iter()
            .enumerate()
            .filter(|&(_, &value)| !LLVMIsAInstruction(value).is_null())
            .map(|(number, &value)| (value, number))
            .collect::<HashMap<_, _>>();

        // Which values are used after each safepoint, going backwards.
        let mut entering = vec![Set::empty(count); blocks.len()];
        let mut live: HashMap<LLVMValueRef, Set> = HashMap::new();
        loop {
            let mut changed = false;
            for (at, instructions) in code.iter().enumerate().rev() {
                let mut now = Set::empty(count);
                for &to in &successors[at] {
                    now.add(&entering[to]);
                }
                for &number in &leaving[at] {
                    now.insert(number);
                }
                for &instruction in instructions.iter().rev() {
                    if let Some(&number) = definitions.get(&instruction) {
                        now.remove(number);
                    }
                    let used = uses.get(&instruction).map_or(&[][..], Vec::as_slice);
                    if is_safepoint(instruction) {
                        let mut during = now.clone();
                        match kept_here.get(&instruction) {
                            Some(kept) => kept.iter().for_each(|&number| during.insert(number)),
                            None => used.iter().for_each(|&number| during.insert(number)),
                        }
                        live.insert(instruction, during);
                    }
                    for &number in used {
                        now.insert(number);
                    }
                }
                if now != entering[at] {
                    entering[at] = now;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        // The cell of each value. Values never wanted at the same call share
        // one, a `phi` and what it chooses among preferably.
        let mut interfering = vec![Set::empty(count); count];
        let mut needed = Set::empty(count);
        for during in live.values() {
            needed.add(during);
            for number in during.members() {
                interfering[number].add(during);
            }
        }
        let mut related = vec![Vec::new(); count];
        for &instruction in code.iter().flatten() {
            if let Some(&number) = definitions.get(&instruction)
                && !LLVMIsAPHINode(instruction).is_null()
            {
                for edge in 0..LLVMCountIncoming(instruction) {
                    for root in values.roots(LLVMGetIncomingValue(instruction, edge)) {
                        let other = numbers[&root];
                        related[number].push(other);
                        related[other].push(number);
                    }
                }
            }
        }
        let mut cell_of: Vec<Option<usize>> = vec![None; count];
        let mut cells = 0;
        for number in needed.members() {
            let taken = interfering[number]
                .members()
                .filter(|&other| other != number)
                .filter_map(|other| cell_of[other])
                .collect::<HashSet<_>>();
            let cell = related[number]
                .iter()
                .filter_map(|&other| cell_of[other])
                .find(|cell| !taken.contains(cell))
                .unwrap_or_else(|| {
                    (0..)
                        .find(|cell| !taken.contains(cell))
                        .expect("a free cell")
                });
            cell_of[number] = Some(cell);
            cells = cells.max(cell + 1);
        }

        // What each cell holds on the way into each block, and the writes each
        // safepoint needs.
        let step = |instruction: LLVMValueRef,
                    state: &mut [Holds],
                    write: &mut Vec<(usize, Option<usize>)>| {
            write.clear();
            if let Some(during) = live.get(&instruction) {
                let mut wanted = vec![Holds::Nothing; cells];
                for number in during.members() {
                    if let Some(cell) = cell_of[number] {
                        wanted[cell] = Holds::Value(number);
                    }
                }
                for (cell, (holds, want)) in state.iter_mut().zip(wanted).enumerate() {
                    if *holds != want {
                        *holds = want;
                        write.push((
                            cell,
                            match want {
                                Holds::Value(number) => Some(number),
                                _ => None,
                            },
                        ));
                    }
                }
            }
            // A value computed again is not the one a cell holds.
            if let Some(&number) = definitions.get(&instruction) {
                for holds in state.iter_mut() {
                    if *holds == Holds::Value(number) {
                        *holds = Holds::Unknown;
                    }
                }
            }
        };
        let meet = |at: usize, out: &[Option<Vec<Holds>>]| {
            let mut state: Option<Vec<Holds>> = (at == 0).then(|| vec![Holds::Nothing; cells]);
            for &from in &predecessors[at] {
                let Some(other) = &out[from] else { continue };
                match &mut state {
                    None => state = Some(other.clone()),
                    Some(state) => {
                        for (mine, theirs) in state.iter_mut().zip(other) {
                            if mine != theirs {
                                *mine = Holds::Unknown;
                            }
                        }
                    }
                }
            }
            state
        };
        let mut out: Vec<Option<Vec<Holds>>> = vec![None; blocks.len()];
        let mut write = Vec::new();
        loop {
            let mut changed = false;
            for (at, instructions) in code.iter().enumerate() {
                let Some(mut state) = meet(at, &out) else {
                    continue;
                };
                for &instruction in instructions {
                    step(instruction, &mut state, &mut write);
                }
                if out[at].as_ref() != Some(&state) {
                    out[at] = Some(state);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        let context = LLVMGetTypeContext(LLVMTypeOf(function));
        let pointer = LLVMPointerTypeInContext(context, 0);
        let word = LLVMInt64TypeInContext(context);
        // The cells and the table are built before the first instruction that
        // is not stack storage.
        let mut first = LLVMGetFirstInstruction(entry);
        while !LLVMIsAAllocaInst(first).is_null() {
            first = LLVMGetNextInstruction(first);
        }
        LLVMPositionBuilderBefore(builder, first);
        LLVMSetCurrentDebugLocation2(builder, std::ptr::null_mut());
        let has_union_roots =
            blocks
                .iter()
                .flat_map(|&block| instructions_of(block))
                .any(|instruction| {
                    called_name(instruction) == Some(symbols::PUSH_UNION_ROOTS.as_bytes())
                });
        // When the cells are all there is, the frame holds them itself and
        // needs no table of their addresses.
        let direct = cells > 0 && kept.is_empty() && hidden.is_empty() && !has_union_roots;
        let held = direct.then(|| {
            let array = LLVMArrayType2(pointer, cells as u64);
            (array, LLVMBuildAlloca(builder, array, c"gc_roots".as_ptr()))
        });
        let slots = (0..cells)
            .map(|cell| {
                let cell = match held {
                    Some((array, all)) => {
                        let mut indices =
                            [LLVMConstInt(word, 0, 0), LLVMConstInt(word, cell as u64, 0)];
                        LLVMBuildInBoundsGEP2(
                            builder,
                            array,
                            all,
                            indices.as_mut_ptr(),
                            2,
                            c"root_cell".as_ptr(),
                        )
                    }
                    None => LLVMBuildAlloca(builder, pointer, c"root_cell".as_ptr()),
                };
                LLVMBuildStore(builder, LLVMConstNull(pointer), cell);
                cell
            })
            .collect::<Vec<_>>();

        // The table is filled where the old one was registered.
        LLVMPositionBuilderBefore(builder, push);
        LLVMSetCurrentDebugLocation2(builder, LLVMInstructionGetDebugLoc(push));
        for (mut address, offset) in hidden {
            if offset > 0 {
                let mut at = LLVMConstInt(LLVMInt64TypeInContext(context), offset, 0);
                address = LLVMBuildInBoundsGEP2(
                    builder,
                    LLVMInt8TypeInContext(context),
                    address,
                    &mut at,
                    1,
                    c"held".as_ptr(),
                );
            }
            LLVMBuildStore(builder, LLVMConstNull(pointer), address);
            kept.push(address);
        }
        let roots = kept
            .iter()
            .copied()
            .chain(slots.iter().copied())
            .collect::<Vec<_>>();
        let new_table = if let Some((_, all)) = held {
            all
        } else if roots.is_empty() {
            LLVMConstNull(pointer)
        } else {
            LLVMPositionBuilderBefore(builder, first);
            let array = LLVMArrayType2(pointer, roots.len() as u64);
            let new_table = LLVMBuildAlloca(builder, array, c"gc_roots".as_ptr());
            LLVMPositionBuilderBefore(builder, push);
            for (index, &root) in roots.iter().enumerate() {
                let mut indices = [
                    LLVMConstInt(word, 0, 0),
                    LLVMConstInt(word, index as u64, 0),
                ];
                let at = LLVMBuildInBoundsGEP2(
                    builder,
                    array,
                    new_table,
                    indices.as_mut_ptr(),
                    2,
                    c"gc_root_slot".as_ptr(),
                );
                LLVMBuildStore(builder, root, at);
            }
            new_table
        };
        for &(store, _) in &old {
            LLVMInstructionEraseFromParent(store);
        }

        for (at, instructions) in code.iter().enumerate() {
            let Some(mut state) = meet(at, &out) else {
                continue;
            };
            for &instruction in instructions {
                step(instruction, &mut state, &mut write);
                if write.is_empty() {
                    continue;
                }
                LLVMPositionBuilderBefore(builder, instruction);
                // An inlined call must keep a location in a function with
                // debug information.
                LLVMSetCurrentDebugLocation2(builder, LLVMInstructionGetDebugLoc(instruction));
                for &(cell, number) in &write {
                    let value = number.map_or_else(|| LLVMConstNull(pointer), |n| rootable[n]);
                    LLVMBuildStore(builder, value, slots[cell]);
                }
            }
        }

        if roots.is_empty() && !has_union_roots {
            crate::roots::drop_frame(&blocks);
        } else {
            LLVMSetOperand(push, 0, new_table);
            let count = roots.len() as i64;
            let count = if direct { -count } else { count };
            LLVMSetOperand(push, 1, LLVMConstInt(word, count as u64, 1));
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, HashMap};

    use inkwell::OptimizationLevel;
    use inkwell::context::Context;
    use inkwell::memory_buffer::MemoryBuffer;
    use inkwell::targets::{CodeModel, InitializationConfig, RelocMode, Target, TargetMachine};

    fn machine() -> TargetMachine {
        Target::initialize_native(&InitializationConfig::default()).expect("a native target");
        let triple = TargetMachine::get_default_triple();
        Target::from_triple(&triple)
            .expect("the host target")
            .create_target_machine(
                &triple,
                "generic",
                "",
                OptimizationLevel::Default,
                RelocMode::Default,
                CodeModel::Default,
            )
            .expect("a host machine")
    }

    /// `functions` after rooting. Each may use `%frame`, a table of four
    /// entries, pushed by the line the test writes.
    const DECLARATIONS: &str = "declare void @zirk_rt_push_frame(ptr, i64)\n\
             declare void @zirk_rt_pop_frame()\n\
             declare void @zirk_rt_push_union_roots(ptr, i64)\n\
             declare ptr @make()\n\
             declare { i1, ptr } @maybe()\n\
             declare void @work()\n\
             declare void @take(ptr)\n";

    fn rooted(functions: &str) -> String {
        rooting(functions).expect("root")
    }

    fn rooting(functions: &str) -> Result<String, String> {
        let ir = format!("{DECLARATIONS}{functions}");
        let context = Context::create();
        let buffer = MemoryBuffer::create_from_memory_range_copy(ir.as_bytes(), "roots");
        let module = context.create_module_from_ir(buffer).expect("valid IR");
        let machine = machine();
        module.set_data_layout(&machine.get_target_data().get_data_layout());
        module.verify().expect("valid before");
        super::root_live_values(&module, &machine, true)?;
        module.verify().expect("still valid");
        Ok(module.print_to_string().to_string())
    }

    /// The values the cells hold at each call of `callee`, reading `function`
    /// from the top. The tests keep the order of the text the order of control.
    fn held_at(ir: &str, function: &str, callee: &str) -> Vec<BTreeSet<String>> {
        let start = ir.find(&format!("@{function}(")).expect("the function");
        let body = &ir[start..];
        let body = &body[..body.find("\n}").expect("its end")];
        let mut cells = HashMap::new();
        let mut found = Vec::new();
        for line in body.lines().map(str::trim) {
            if let Some(store) = line.strip_prefix("store ptr ")
                && let Some((value, cell)) = store.split_once(", ptr ")
                && cell.starts_with("%root_cell")
            {
                let cell = cell.split(',').next().expect("a name").to_owned();
                cells.insert(cell, value.to_owned());
            }
            if line.contains("call ") && line.contains(&format!("@{callee}(")) {
                found.push(
                    cells
                        .values()
                        .filter(|value| *value != "null")
                        .cloned()
                        .collect(),
                );
            }
        }
        found
    }

    fn holds(set: &BTreeSet<String>, values: &[&str]) -> bool {
        values.iter().all(|value| set.contains(*value))
    }

    /// `pair` makes an object while it holds its argument.
    const PAIR: &str = "define ptr @pair(ptr %left) {\n\
         entry:\n\
         %frame = alloca [1 x ptr]\n\
         call void @zirk_rt_push_frame(ptr %frame, i64 1)\n\
         %made = call ptr @make()\n\
         store ptr %left, ptr %made\n\
         call void @zirk_rt_pop_frame()\n\
         ret ptr %made\n\
         }\n";

    #[test]
    fn a_caller_roots_what_a_small_function_holds() {
        let ir = rooted(&format!(
            "{PAIR}define ptr @f(ptr %kept) {{\n\
             entry:\n\
             %frame = alloca [1 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 1)\n\
             %inner = call ptr @pair(ptr %kept)\n\
             %outer = call ptr @pair(ptr %inner)\n\
             call void @zirk_rt_pop_frame()\n\
             ret ptr %outer\n\
             }}\n"
        ));
        let caller = &ir[ir.find("@f(").expect("the caller")..];
        assert!(!caller.contains("@pair("), "{ir}");
        assert_eq!(caller.matches("@zirk_rt_push_frame(").count(), 1, "{ir}");
        assert_eq!(caller.matches("@zirk_rt_pop_frame(").count(), 1, "{ir}");
        let at = held_at(&ir, "f", "make");
        assert!(holds(&at[0], &["%kept"]), "{ir}");
        assert_eq!(at[1].len(), 1, "{ir}");
        assert!(!holds(&at[1], &["%kept"]), "{ir}");
        // The function itself can still be called, with its own frame.
        assert!(holds(&held_at(&ir, "pair", "make")[0], &["%left"]), "{ir}");
        assert_eq!(ir.matches("call void @zirk_rt_push_frame(").count(), 2);
        assert!(!ir.contains("zirk.frame."), "{ir}");
    }

    #[test]
    fn a_function_called_without_a_frame_keeps_its_own() {
        let ir = rooted(&format!(
            "{PAIR}define ptr @f(ptr %kept) {{\n\
             entry:\n\
             %made = call ptr @pair(ptr %kept)\n\
             ret ptr %made\n\
             }}\n"
        ));
        assert!(ir.contains("call ptr @pair(ptr %kept)"), "{ir}");
        assert!(holds(&held_at(&ir, "pair", "make")[0], &["%left"]), "{ir}");
    }

    #[test]
    fn a_value_used_after_a_call_only_through_a_phi_is_rooted() {
        let ir = rooted(
            "define void @f(i1 %which) {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %first = call ptr @make()\n\
             br i1 %which, label %left, label %join\n\
             left:\n\
             %second = call ptr @make()\n\
             br label %join\n\
             join:\n\
             %chosen = phi ptr [ %first, %left ], [ null, %entry ]\n\
             call void @work()\n\
             call void @take(ptr %chosen)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        let at = held_at(&ir, "f", "work");
        assert!(holds(&at[0], &["%chosen"]), "{ir}");
        // Used after the call in the branch only as what the `phi` takes.
        assert!(holds(&held_at(&ir, "f", "make")[1], &["%first"]), "{ir}");
    }

    #[test]
    fn values_never_needed_together_share_a_cell() {
        let ir = rooted(
            "define void @f() {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %first = call ptr @make()\n\
             call void @work()\n\
             call void @take(ptr %first)\n\
             %second = call ptr @make()\n\
             call void @work()\n\
             call void @take(ptr %second)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        assert!(
            ir.contains("@zirk_rt_push_frame(ptr %gc_roots, i64 -1)"),
            "{ir}"
        );
        let work = held_at(&ir, "f", "work");
        assert!(holds(&work[0], &["%first"]), "{ir}");
        assert!(holds(&work[1], &["%second"]), "{ir}");
    }

    #[test]
    fn an_argument_is_rooted_by_the_function_that_receives_it() {
        let ir = rooted(
            "define void @callee(ptr %given) noinline {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             call void @work()\n\
             call void @take(ptr %given)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n\
             define void @f() {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %passed = call ptr @make()\n\
             call void @callee(ptr %passed)\n\
             %again = call ptr @make()\n\
             call void @callee(ptr %again)\n\
             %part = getelementptr i8, ptr %again, i64 8\n\
             call void @callee(ptr %part)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        assert!(
            holds(&held_at(&ir, "callee", "work")[0], &["%given"]),
            "{ir}"
        );
        let calls = held_at(&ir, "f", "callee");
        assert!(calls[0].is_empty(), "{ir}");
        assert!(
            calls[1].contains("%again"),
            "used again by the caller: {ir}"
        );
        // The callee cannot keep alive an object it is only given a part of.
        assert!(calls[2].contains("%again"), "{ir}");
    }

    #[test]
    fn a_reference_passed_inside_a_value_is_rooted_by_the_function_that_receives_it() {
        let ir = rooted(
            "define void @callee({ i1, ptr } %given) noinline {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %object = extractvalue { i1, ptr } %given, 1\n\
             call void @work()\n\
             call void @take(ptr %object)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n\
             define void @f() {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %passed = call ptr @make()\n\
             %value = insertvalue { i1, ptr } { i1 true, ptr null }, ptr %passed, 1\n\
             call void @callee({ i1, ptr } %value)\n\
             %again = call ptr @make()\n\
             %part = getelementptr i8, ptr %again, i64 8\n\
             %inside = insertvalue { i1, ptr } { i1 true, ptr null }, ptr %part, 1\n\
             call void @callee({ i1, ptr } %inside)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        assert_eq!(held_at(&ir, "callee", "work")[0].len(), 1, "{ir}");
        let calls = held_at(&ir, "f", "callee");
        assert!(calls[0].is_empty(), "{ir}");
        assert!(calls[1].contains("%again"), "{ir}");
    }

    #[test]
    fn an_address_packed_into_a_wider_number_keeps_its_object() {
        let ir = rooted(
            "define void @f(i64 %high) {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %first = call ptr @make()\n\
             %number = ptrtoint ptr %first to i64\n\
             %wide = zext i64 %number to i128\n\
             %upper = zext i64 %high to i128\n\
             %moved = shl i128 %upper, 64\n\
             %packed = or i128 %moved, %wide\n\
             call void @work()\n\
             %low = trunc i128 %packed to i64\n\
             %again = inttoptr i64 %low to ptr\n\
             call void @take(ptr %again)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        assert!(holds(&held_at(&ir, "f", "work")[0], &["%first"]), "{ir}");
    }

    #[test]
    fn a_number_gathering_addresses_around_a_loop_is_rooted_by_its_words() {
        let ir = rooted(
            "define void @f(i1 %again) {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             br label %loop\n\
             loop:\n\
             %gathered = phi i64 [ 0, %entry ], [ %more, %loop ]\n\
             %made = call ptr @make()\n\
             %number = ptrtoint ptr %made to i64\n\
             %more = or i64 %gathered, %number\n\
             br i1 %again, label %loop, label %done\n\
             done:\n\
             %back = inttoptr i64 %more to ptr\n\
             call void @take(ptr %back)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        assert!(ir.contains("inttoptr i64 %gathered to ptr"), "{ir}");
    }

    /// What rooting says of a function that writes `%stored`, made by `value`
    /// from the address of a new object, `at` bytes into stack memory the
    /// collector does not see otherwise.
    fn written_at(value: &str, ty: &str, at: u32) -> Result<String, String> {
        rooting(&format!(
            "define void @f() {{\n\
             entry:\n\
             %scratch = alloca [32 x i8], align 16\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %made = call ptr @make()\n\
             %number = ptrtoint ptr %made to i64\n\
             {value}\n\
             %into = getelementptr i8, ptr %scratch, i64 {at}\n\
             store {ty} %stored, ptr %into\n\
             %other = call ptr @make()\n\
             call void @take(ptr %scratch)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }}\n"
        ))
    }

    fn assert_across_words(value: &str, ty: &str, at: u32) {
        let error = written_at(value, ty, at).expect_err("refused");
        assert!(error.contains("across words"), "{error}");
    }

    #[test]
    fn a_whole_reference_has_to_start_a_word_of_the_stack() {
        let pointer = "%stored = select i1 true, ptr %made, ptr null";
        written_at(pointer, "ptr", 8).expect("a word");
        assert_across_words(pointer, "ptr", 4);
        let wide = "%stored = zext i64 %number to i128";
        written_at(wide, "i128", 8).expect("two words");
        assert_across_words(wide, "i128", 4);
    }

    #[test]
    fn a_piece_of_a_reference_has_to_lie_where_it_goes_in_its_word() {
        let low = "%stored = trunc i64 %number to i32";
        written_at(low, "i32", 0).expect("the low half");
        assert_across_words(low, "i32", 2);
        assert_across_words(low, "i32", 4);
        let high = "%high = lshr i64 %number, 32\n%stored = trunc i64 %high to i32";
        written_at(high, "i32", 4).expect("the high half");
        assert_across_words(high, "i32", 2);
    }

    #[test]
    fn a_reference_put_back_together_from_its_bytes_is_followed_byte_by_byte() {
        // The two halves of a reference, taken apart and rebuilt as two bytes,
        // the second one `back` bits up.
        let rebuilt = |back: u32| {
            format!(
                "%first = trunc i64 %number to i8\n\
                 %high = lshr i64 %number, 8\n\
                 %second = trunc i64 %high to i8\n\
                 %low = zext i8 %first to i64\n\
                 %wide = zext i8 %second to i64\n\
                 %up = shl i64 %wide, {back}\n\
                 %both = or i64 %low, %up\n\
                 %stored = trunc i64 %both to i32"
            )
        };
        written_at(&rebuilt(8), "i32", 0).expect("each byte where it was");
        assert_across_words(&rebuilt(16), "i32", 0);
        assert_across_words(&rebuilt(8), "i32", 4);
    }

    /// A function that writes a new object into one word of the stack, reads it
    /// back with `read`, writes another over it, and collects while only what
    /// `read` got is left.
    fn read_back(read: &str) -> String {
        format!(
            "define void @f(i64 %where) {{\n\
             entry:\n\
             %first = alloca [16 x i8], align 16\n\
             %second = alloca [16 x i8], align 16\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %made = call ptr @make()\n\
             store volatile ptr %made, ptr %first\n\
             {read}\n\
             %other = call ptr @make()\n\
             store volatile ptr %other, ptr %first\n\
             call void @work()\n\
             call void @take(ptr %first)\n\
             call void @take(ptr %second)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }}\n"
        )
    }

    /// The second place is in the frame, so what was copied into it is kept.
    fn assert_copy_registered(ir: &str) {
        assert!(ir.contains("store ptr %second, ptr %gc_root_slot"), "{ir}");
    }

    #[test]
    fn a_reference_copied_in_the_stack_as_a_number_keeps_its_object() {
        assert_copy_registered(&rooted(&read_back(
            "%number = load volatile i64, ptr %first\n\
             store volatile i64 %number, ptr %second",
        )));
    }

    #[test]
    fn a_reference_copied_in_the_stack_in_halves_keeps_its_object() {
        assert_copy_registered(&rooted(&read_back(
            "%low = load volatile i32, ptr %first\n\
             %next = getelementptr i8, ptr %first, i64 4\n\
             %high = load volatile i32, ptr %next\n\
             store volatile i32 %low, ptr %second\n\
             %into = getelementptr i8, ptr %second, i64 4\n\
             store volatile i32 %high, ptr %into",
        )));
    }

    #[test]
    fn a_reference_copied_in_the_stack_byte_by_byte_keeps_its_object() {
        assert_copy_registered(&rooted(&read_back(
            "%byte = load volatile i8, ptr %first\n\
             store volatile i8 %byte, ptr %second",
        )));
    }

    #[test]
    fn a_reference_read_from_the_stack_and_kept_as_a_number_keeps_its_object() {
        let ir = rooted(
            "define void @f() {\n\
             entry:\n\
             %first = alloca [16 x i8], align 16\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %made = call ptr @make()\n\
             store volatile ptr %made, ptr %first\n\
             %number = load volatile i64, ptr %first\n\
             %other = call ptr @make()\n\
             store volatile ptr %other, ptr %first\n\
             call void @work()\n\
             %back = inttoptr i64 %number to ptr\n\
             call void @take(ptr %back)\n\
             call void @take(ptr %first)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        let held = &held_at(&ir, "f", "work")[0];
        assert!(
            held.iter()
                .any(|value| value.starts_with("%held") || value == "%back"),
            "{ir}"
        );
    }

    #[test]
    fn a_reference_read_from_a_computed_place_of_the_stack_is_refused() {
        let error = rooting(&read_back(
            "%at = getelementptr i8, ptr %first, i64 %where\n\
             %number = load volatile i64, ptr %at\n\
             store volatile i64 %number, ptr %second",
        ))
        .expect_err("refused");
        assert!(error.contains("computed place"), "{error}");
    }

    fn assert_refused(ir: &str, why: &str) {
        let error = rooting(ir).expect_err("refused");
        assert!(error.contains(why), "{error}");
    }

    #[test]
    fn a_number_read_from_the_stack_and_passed_on_is_kept_by_the_caller() {
        let ir = rooted(
            "define void @holds(i64 %given) {\n\
             entry:\n\
             call void @work()\n\
             ret void\n\
             }\n\
             define void @f() {\n\
             entry:\n\
             %first = alloca [16 x i8], align 16\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %made = call ptr @make()\n\
             store volatile ptr %made, ptr %first\n\
             %number = load volatile i64, ptr %first\n\
             %other = call ptr @make()\n\
             store volatile ptr %other, ptr %first\n\
             call void @holds(i64 %number)\n\
             call void @take(ptr %first)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        let held = &held_at(&ir, "f", "holds")[0];
        assert!(held.iter().any(|value| value.starts_with("%held")), "{ir}");
    }

    #[test]
    fn a_choice_between_aggregates_holding_a_number_reference_is_refused() {
        assert_refused(
            "define void @f(i1 %which, { ptr, i64 } %given) {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %made = call ptr @make()\n\
             %number = ptrtoint ptr %made to i64\n\
             %mixed = insertvalue { ptr, i64 } %given, i64 %number, 1\n\
             %chosen = select i1 %which, { ptr, i64 } %mixed, { ptr, i64 } %given\n\
             call void @work()\n\
             %kept = extractvalue { ptr, i64 } %chosen, 1\n\
             %back = inttoptr i64 %kept to ptr\n\
             call void @take(ptr %back)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
            "chooses between aggregates",
        );
    }

    #[test]
    fn a_word_found_to_hold_a_reference_after_it_was_read_is_refused() {
        assert_refused(
            "define void @f() {\n\
             entry:\n\
             %first = alloca [16 x i8], align 16\n\
             %second = alloca [16 x i8], align 16\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %made = call ptr @make()\n\
             store volatile ptr %made, ptr %first\n\
             store volatile ptr %made, ptr %second\n\
             %number = load volatile i64, ptr %first\n\
             %both = load volatile i128, ptr %second\n\
             %next = getelementptr i8, ptr %second, i64 8\n\
             store volatile i64 %number, ptr %next\n\
             call void @work()\n\
             store volatile i128 %both, ptr %first\n\
             call void @take(ptr %first)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
            "it does not root",
        );
    }

    #[test]
    fn an_aggregate_of_numbers_holding_a_reference_is_refused() {
        assert_refused(
            &read_back(
                "%both = load volatile [2 x i64], ptr %first\n\
                 store volatile [2 x i64] %both, ptr %second",
            ),
            "not followed",
        );
        assert_refused(
            &read_back(
                "%number = ptrtoint ptr %made to i64\n\
                 %both = insertvalue [2 x i64] zeroinitializer, i64 %number, 1\n\
                 store volatile [2 x i64] %both, ptr %second",
            ),
            "stores an aggregate",
        );
    }

    #[test]
    fn a_reference_copied_in_the_stack_as_a_float_keeps_its_object() {
        assert_copy_registered(&rooted(&read_back(
            "%seen = load volatile double, ptr %first\n\
             store volatile double %seen, ptr %second",
        )));
    }

    #[test]
    fn an_aggregate_holding_a_reference_as_a_float_is_refused() {
        assert_refused(
            &read_back(
                "%number = ptrtoint ptr %made to i64\n\
                 %float = bitcast i64 %number to double\n\
                 %both = insertvalue [2 x double] zeroinitializer, double %float, 1\n\
                 store volatile [2 x double] %both, ptr %second",
            ),
            "stores an aggregate",
        );
    }

    #[test]
    fn a_vector_that_covers_a_reference_is_refused() {
        assert_refused(
            &read_back(
                "%seen = load volatile <2 x i32>, ptr %first\n\
                 store volatile <2 x i32> %seen, ptr %second",
            ),
            "not followed",
        );
    }

    #[test]
    fn a_module_with_a_shape_that_is_refused_still_compiles() {
        let ir = format!(
            "{DECLARATIONS}{}",
            read_back(
                "%seen = load volatile <2 x i32>, ptr %first\n\
                 store volatile <2 x i32> %seen, ptr %second",
            )
        );
        let context = Context::create();
        let buffer = MemoryBuffer::create_from_memory_range_copy(ir.as_bytes(), "roots");
        let module = context.create_module_from_ir(buffer).expect("valid IR");
        let object = std::env::temp_dir().join(format!("zirk-fallback-{}.o", std::process::id()));
        crate::emit_object_for_host_with_optimization(
            &module,
            &object,
            crate::CodegenOptimizationLevel::Default,
        )
        .expect("rooted slot by slot instead");
        let _ = std::fs::remove_file(object);
    }

    #[test]
    fn a_piece_of_a_reference_in_the_stack_roots_the_whole_word() {
        let ir = rooted(
            "define void @f() {\n\
             entry:\n\
             %scratch = alloca [16 x i8], align 16\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %made = call ptr @make()\n\
             %number = ptrtoint ptr %made to i64\n\
             %high = lshr i64 %number, 32\n\
             %half = trunc i64 %high to i32\n\
             %into = getelementptr i8, ptr %scratch, i64 12\n\
             store i32 %half, ptr %into\n\
             %other = call ptr @make()\n\
             call void @take(ptr %scratch)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        assert!(
            ir.contains("getelementptr inbounds i8, ptr %scratch, i64 8"),
            "{ir}"
        );
    }

    #[test]
    fn a_piece_of_a_reference_written_into_a_union_is_left_to_the_union() {
        let ir = rooted(
            "define void @f() {\n\
             entry:\n\
             %union = alloca [8 x i8], align 8\n\
             %unions = alloca [1 x { ptr, ptr, ptr }]\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             store ptr %union, ptr %unions\n\
             call void @zirk_rt_push_union_roots(ptr %unions, i64 1)\n\
             %made = call ptr @make()\n\
             %number = ptrtoint ptr %made to i64\n\
             %high = lshr i64 %number, 8\n\
             %byte = trunc i64 %high to i8\n\
             %into = getelementptr i8, ptr %union, i64 1\n\
             store i8 %byte, ptr %into\n\
             %other = call ptr @make()\n\
             call void @take(ptr %union)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        assert!(!ir.contains("store ptr null, ptr %into"), "{ir}");
    }

    #[test]
    fn a_function_that_collects_after_leaving_its_frame_is_left_as_it_was() {
        let ir = rooted(
            "define void @f() {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             %slot = alloca ptr\n\
             store ptr null, ptr %slot\n\
             store ptr %slot, ptr %frame\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 1)\n\
             %first = call ptr @make()\n\
             store ptr %first, ptr %slot\n\
             call void @work()\n\
             call void @zirk_rt_pop_frame()\n\
             br label %later\n\
             later:\n\
             call void @work()\n\
             ret void\n\
             }\n",
        );
        assert!(ir.contains("store ptr %slot, ptr %frame"), "{ir}");
        assert!(!ir.contains("%root_cell"), "{ir}");
    }

    #[test]
    fn a_reference_carried_around_a_loop_is_rooted_at_every_call_in_it() {
        let ir = rooted(
            "define void @f(i1 %again) {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             %slot = alloca ptr\n\
             %entry0 = getelementptr [4 x ptr], ptr %frame, i64 0, i64 0\n\
             store ptr %slot, ptr %entry0\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 1)\n\
             %first = call ptr @make()\n\
             store ptr %first, ptr %slot\n\
             br label %loop\n\
             loop:\n\
             call void @work()\n\
             %old = load ptr, ptr %slot\n\
             %next = call ptr @make()\n\
             call void @take(ptr %old)\n\
             store ptr %next, ptr %slot\n\
             br i1 %again, label %loop, label %done\n\
             done:\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        // The slot became a value, the one the loop carries.
        assert!(!ir.contains("%slot = alloca"), "{ir}");
        let work = held_at(&ir, "f", "work");
        assert_eq!(work[0].len(), 1, "{ir}");
        let carried = work[0].first().expect("one").clone();
        assert!(ir.contains(&format!("{carried} = phi ptr")), "{ir}");
        assert!(holds(&held_at(&ir, "f", "make")[1], &[&carried]), "{ir}");
        assert!(holds(&held_at(&ir, "f", "take")[0], &["%next"]), "{ir}");
    }

    #[test]
    fn a_reference_in_a_nullable_slot_becomes_a_value_and_is_rooted() {
        let ir = rooted(
            "define void @f() {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             %slot = alloca { i1, ptr }\n\
             store { i1, ptr } zeroinitializer, ptr %slot\n\
             %field = getelementptr { i1, ptr }, ptr %slot, i32 0, i32 1\n\
             %entry0 = getelementptr [4 x ptr], ptr %frame, i64 0, i64 0\n\
             store ptr %field, ptr %entry0\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 1)\n\
             %made = call { i1, ptr } @maybe()\n\
             store { i1, ptr } %made, ptr %slot\n\
             call void @work()\n\
             %read = load { i1, ptr }, ptr %slot\n\
             %value = extractvalue { i1, ptr } %read, 1\n\
             call void @take(ptr %value)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        assert!(!ir.contains("%slot = alloca"), "{ir}");
        let at = held_at(&ir, "f", "work");
        assert_eq!(at[0].len(), 1, "{ir}");
        let held = at[0].first().expect("one");
        assert!(ir.contains(&format!("@take(ptr {held})")), "{ir}");
    }

    #[test]
    fn a_pointer_into_an_object_keeps_the_object() {
        let ir = rooted(
            "define void @f(i1 %again) {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %object = call ptr @make()\n\
             %field = getelementptr i8, ptr %object, i64 24\n\
             %number = ptrtoint ptr %object to i64\n\
             call void @work()\n\
             call void @take(ptr %field)\n\
             br label %loop\n\
             loop:\n\
             %cursor = phi ptr [ %field, %entry ], [ %next, %loop ]\n\
             %next = getelementptr i8, ptr %cursor, i64 8\n\
             call void @take(ptr %cursor)\n\
             br i1 %again, label %loop, label %done\n\
             done:\n\
             call void @work()\n\
             %back = inttoptr i64 %number to ptr\n\
             call void @take(ptr %back)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        assert!(holds(&held_at(&ir, "f", "work")[0], &["%object"]), "{ir}");
        // The walking pointer has its object walking beside it.
        assert!(ir.contains("%object1 = phi ptr"), "{ir}");
        let take = held_at(&ir, "f", "take");
        assert!(holds(&take[1], &["%object1", "%object"]), "{ir}");
        // The number still is the object.
        assert!(holds(&held_at(&ir, "f", "work")[1], &["%object"]), "{ir}");
    }

    #[test]
    fn references_kept_only_in_a_select_or_an_aggregate_are_rooted() {
        let ir = rooted(
            "define void @f(i1 %which) {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %first = call ptr @make()\n\
             %second = call ptr @make()\n\
             %chosen = select i1 %which, ptr %first, ptr %second\n\
             %pair = insertvalue { i1, ptr } zeroinitializer, ptr %chosen, 1\n\
             %returned = call { i1, ptr } @maybe()\n\
             call void @work()\n\
             %one = extractvalue { i1, ptr } %pair, 1\n\
             %two = extractvalue { i1, ptr } %returned, 1\n\
             call void @take(ptr %one)\n\
             call void @take(ptr %two)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        let at = &held_at(&ir, "f", "work")[0];
        assert!(holds(at, &["%chosen"]), "{ir}");
        assert!(at.iter().any(|value| value.starts_with("%held")), "{ir}");
    }

    #[test]
    fn a_reference_in_stack_memory_that_stays_memory_is_rooted() {
        let ir = rooted(
            "define void @f(i64 %at) {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             %arguments = alloca [2 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %made = call ptr @make()\n\
             %second = getelementptr [2 x ptr], ptr %arguments, i64 0, i64 1\n\
             store ptr %made, ptr %second\n\
             call void @take(ptr %arguments)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        // Its address is computed on entry, cleared and put in the table.
        let cleared = "getelementptr inbounds i8, ptr %arguments, i64 8\n  store ptr null";
        assert!(ir.contains(cleared), "{ir}");
        assert!(
            ir.contains("call void @zirk_rt_push_frame(ptr %gc_roots, i64 1)"),
            "{ir}"
        );
    }

    #[test]
    fn calling_a_function_that_cannot_collect_is_no_safepoint() {
        let ir = rooted(
            "declare i1 @zirk_rt_has_pending_exception()\n\
             define i1 @count(i1 %again) {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             br i1 %again, label %deeper, label %done\n\
             deeper:\n\
             %inner = call i1 @count(i1 false)\n\
             br label %done\n\
             done:\n\
             %pending = call i1 @zirk_rt_has_pending_exception()\n\
             call void @zirk_rt_pop_frame()\n\
             ret i1 %pending\n\
             }\n\
             define void @poll() {\n\
             entry:\n\
             call void @work()\n\
             ret void\n\
             }\n\
             define i1 @twice() {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %once = call i1 @count(i1 true)\n\
             call void @zirk_rt_pop_frame()\n\
             ret i1 %once\n\
             }\n\
             define void @f() {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             %made = call ptr @make()\n\
             call void @poll()\n\
             call void @take(ptr %made)\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        for quiet in ["@count(i1 %again)", "@twice()"] {
            let body = &ir[ir.find(quiet).expect("defined")..];
            let body = &body[..body.find("\n}").expect("its end")];
            assert!(!body.contains("zirk_rt_push_frame"), "{ir}");
        }
        // What `work` may do, `poll` may do.
        assert!(holds(&held_at(&ir, "f", "poll")[0], &["%made"]), "{ir}");
    }

    #[test]
    fn a_function_with_nothing_to_hold_has_no_frame() {
        let ir = rooted(
            "define void @f() {\n\
             entry:\n\
             %frame = alloca [4 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %frame, i64 0)\n\
             call void @work()\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n",
        );
        assert!(!ir.contains("call void @zirk_rt_push_frame"), "{ir}");
    }
}
