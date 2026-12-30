//! Lets a function root what the small functions it calls need.
//!
//! A frame costs a few writes on entry and one on return, more than a
//! constructor or one level of a recursion does by itself. Here those functions
//! are inlined before anything is rooted, and what they registered goes away:
//! [`crate::live_roots`] then finds their references among the caller's own and
//! gives all of them one frame.
//!
//! Only a function whose frame says nothing by itself takes part: every slot it
//! registered was released, so its references are values. Its caller must have
//! a frame that is open at every call, for the references to go to.
//!
//! The copy of the function that is called keeps its frame. The calls that open
//! and close it are named after the function while it is inlined, which tells
//! them from the copies left in its callers.

use std::collections::{HashMap, HashSet};

use inkwell::module::Module;
use inkwell::passes::PassBuilderOptions;
use inkwell::targets::TargetMachine;
use inkwell::types::AsTypeRef;
use inkwell::values::AsValueRef;
use llvm_sys::core::*;
use llvm_sys::debuginfo::LLVMInstructionGetDebugLoc;
use llvm_sys::prelude::{LLVMBuilderRef, LLVMValueRef};
use llvm_sys::{LLVMAttributeFunctionIndex, LLVMAttributeIndex};

use crate::live_roots::{frame_push, keeps_its_arguments, registrations};
use crate::roots::{blocks_of, called_name, instructions_of, name_of};
use crate::runtime::symbols;

/// The most instructions of a function inlined for its frame alone.
const SMALL: usize = 48;
/// What stands for the frame calls of the functions being inlined. Each takes
/// the number of the function first.
const OPEN: &str = "zirk.frame.open";
const CLOSE: &str = "zirk.frame.close";
const FUNCTION: LLVMAttributeIndex = LLVMAttributeFunctionIndex;

unsafe fn kind(name: &str) -> u32 {
    unsafe { LLVMGetEnumAttributeKindForName(name.as_ptr().cast(), name.len()) }
}

unsafe fn has(function: LLVMValueRef, attribute: &str) -> bool {
    unsafe { !LLVMGetEnumAttributeAtIndex(function, FUNCTION, kind(attribute)).is_null() }
}

unsafe fn all_instructions(function: LLVMValueRef) -> Vec<LLVMValueRef> {
    unsafe {
        blocks_of(function)
            .into_iter()
            .flat_map(|block| instructions_of(block))
            .collect()
    }
}

unsafe fn functions_of(module: &Module<'_>) -> Vec<LLVMValueRef> {
    module
        .get_functions()
        .map(|function| function.as_value_ref())
        .filter(|&function| unsafe { LLVMCountBasicBlocks(function) } > 0)
        .collect()
}

/// Whether the frame of `function`, which is open at every call it makes, holds
/// nothing that was not released.
unsafe fn is_empty_frame(function: LLVMValueRef) -> bool {
    unsafe {
        let Some(push) = frame_push(function) else {
            return false;
        };
        let table = LLVMGetOperand(push, 0);
        (LLVMIsAAllocaInst(table).is_null() || registrations(function, table).is_empty())
            && !all_instructions(function).into_iter().any(|instruction| {
                called_name(instruction) == Some(symbols::PUSH_UNION_ROOTS.as_bytes())
            })
    }
}

/// Inlines the small functions into the callers that can root for them. The
/// module is only good for another try if this succeeds.
pub(crate) fn share_frames(module: &Module<'_>, machine: &TargetMachine) -> Result<(), String> {
    let context = module.get_context();
    // SAFETY: every reference is to a value of this module, which only this
    // thread holds, and the builder lives as long as this call.
    unsafe {
        let functions = functions_of(module);
        let framed = functions
            .iter()
            .copied()
            .filter(|&function| frame_push(function).is_some() && keeps_its_arguments(function))
            .collect::<HashSet<_>>();
        let mut chosen = framed
            .iter()
            .copied()
            .filter(|&function| {
                !has(function, "noinline")
                    && !has(function, "optnone")
                    && (has(function, "alwaysinline") || all_instructions(function).len() <= SMALL)
                    && is_empty_frame(function)
            })
            .collect::<HashSet<_>>();
        let mut called = HashSet::new();
        for &function in &functions {
            for instruction in all_instructions(function) {
                if LLVMIsACallInst(instruction).is_null() {
                    continue;
                }
                let callee = LLVMGetCalledValue(instruction);
                if !framed.contains(&function) {
                    chosen.remove(&callee);
                }
                called.insert(callee);
            }
        }
        chosen.retain(|function| called.contains(function));
        if chosen.is_empty() {
            return Ok(());
        }
        let framed = framed
            .iter()
            .map(|&function| name_of(function).to_vec())
            .collect::<HashSet<_>>();

        let builder = LLVMCreateBuilderInContext(context.raw());
        let word = context.i64_type();
        let pointer = context.ptr_type(Default::default());
        let void = context.void_type();
        let open = module
            .add_function(
                OPEN,
                void.fn_type(&[word.into(), pointer.into(), word.into()], false),
                None,
            )
            .as_value_ref();
        let close = module
            .add_function(CLOSE, void.fn_type(&[word.into()], false), None)
            .as_value_ref();

        // In the order of the module, so that a build always gives the same code.
        let mut numbers = HashMap::new();
        let mut waiting = Vec::new();
        let always = LLVMCreateEnumAttribute(context.raw(), kind("alwaysinline"), 0);
        for &function in &functions {
            if !chosen.contains(&function) {
                // Its frame stays its own, so it is not inlined yet.
                if has(function, "alwaysinline") {
                    LLVMRemoveEnumAttributeAtIndex(function, FUNCTION, kind("alwaysinline"));
                    waiting.push(function);
                }
                continue;
            }
            let number = numbers.len() as u64;
            numbers.insert(
                name_of(function).to_vec(),
                (number, has(function, "alwaysinline")),
            );
            LLVMAddAttributeAtIndex(function, FUNCTION, always);
            let number = LLVMConstInt(word.as_type_ref(), number, 0);
            for instruction in all_instructions(function) {
                let name = called_name(instruction);
                if name == Some(symbols::PUSH_FRAME.as_bytes()) {
                    let arguments = [
                        number,
                        LLVMGetOperand(instruction, 0),
                        LLVMGetOperand(instruction, 1),
                    ];
                    replace(builder, instruction, open, &arguments);
                } else if name == Some(symbols::POP_FRAME.as_bytes()) {
                    replace(builder, instruction, close, &[number]);
                }
            }
        }

        let outcome = module
            .run_passes("always-inline", machine, PassBuilderOptions::create())
            .map_err(|error| error.to_string());

        let push = module
            .get_function(symbols::PUSH_FRAME)
            .expect("a frame was opened")
            .as_value_ref();
        let pop = module
            .get_function(symbols::POP_FRAME)
            .expect("a frame was closed")
            .as_value_ref();
        for function in waiting {
            LLVMAddAttributeAtIndex(function, FUNCTION, always);
        }
        let mut lost = None;
        for function in functions_of(module) {
            let own = numbers.get(name_of(function)).copied();
            if let Some((_, false)) = own {
                LLVMRemoveEnumAttributeAtIndex(function, FUNCTION, kind("alwaysinline"));
            }
            for instruction in all_instructions(function) {
                let Some(name) = called_name(instruction) else {
                    continue;
                };
                let opens = name == OPEN.as_bytes();
                if opens || name == CLOSE.as_bytes() {
                    let number = LLVMConstIntGetZExtValue(LLVMGetOperand(instruction, 0));
                    if own.is_none_or(|(own, _)| own != number) {
                        LLVMInstructionEraseFromParent(instruction);
                    } else if opens {
                        let arguments =
                            [1, 2].map(|argument| LLVMGetOperand(instruction, argument));
                        replace(builder, instruction, push, &arguments);
                    } else {
                        replace(builder, instruction, pop, &[]);
                    }
                } else if name.starts_with(b"llvm.lifetime.") {
                    // A slot that ends up in the frame is read at any call.
                    LLVMInstructionEraseFromParent(instruction);
                }
            }
            if framed.contains(name_of(function))
                && (frame_push(function).is_none() || !keeps_its_arguments(function))
            {
                lost = Some(String::from_utf8_lossy(name_of(function)).into_owned());
            }
        }
        LLVMDeleteFunction(open);
        LLVMDeleteFunction(close);
        LLVMDisposeBuilder(builder);
        outcome?;
        match lost {
            Some(name) => Err(format!("`{name}` has no single frame after inlining")),
            None => Ok(()),
        }
    }
}

/// Puts a call to `callee` where `instruction` was.
unsafe fn replace(
    builder: LLVMBuilderRef,
    instruction: LLVMValueRef,
    callee: LLVMValueRef,
    arguments: &[LLVMValueRef],
) {
    unsafe {
        LLVMPositionBuilderBefore(builder, instruction);
        LLVMSetCurrentDebugLocation2(builder, LLVMInstructionGetDebugLoc(instruction));
        let mut arguments = arguments.to_vec();
        LLVMBuildCall2(
            builder,
            LLVMGlobalGetValueType(callee),
            callee,
            arguments.as_mut_ptr(),
            arguments.len() as u32,
            c"".as_ptr(),
        );
        LLVMInstructionEraseFromParent(instruction);
    }
}
