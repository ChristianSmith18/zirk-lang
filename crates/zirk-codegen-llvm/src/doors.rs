//! Lets the code of a function be replaced while the program runs.
//!
//! What others know as the function is its door, which jumps to the address in
//! a slot of its own. The door never moves, so a call, a table of a class or a
//! closure that has its address needs no correction: writing the slot is
//! enough. The code has a name made from what it says, and two versions of a
//! function are two names.
//!
//! An object can be loaded when another with the same functions already is:
//! everything here is weak, so what is there stays.
//!
//! A door is in assembly because it must leave every argument as it is,
//! whatever the signature. It only uses the registers that a linker may use
//! between a call and the function.

use inkwell::AddressSpace;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::values::{AsValueRef, FunctionValue};
use llvm_sys::core::{LLVMAppendModuleInlineAsm, LLVMGetGlobalParent};

use crate::scan::Hash;

/// Whether functions have doors on this system: where programs are loaded
/// without an executable.
pub(crate) const SUPPORTED: bool = cfg!(all(
    target_os = "macos",
    any(target_arch = "aarch64", target_arch = "x86_64")
));

/// What the runtime says the program is doing. A door keeps what it was when
/// the function first ran.
const PHASE: &str = "ZIRK_PROGRAM_PHASE";

/// Where the address of the code of `function` is, and after it the phase in
/// which it first ran, or zero.
pub(crate) fn slot_name(function: &str) -> String {
    format!("{function}..door")
}

pub(crate) fn code_name(function: &str, hash: Hash) -> String {
    format!("{function}..{hash:016x}")
}

/// Defines `function` as a door, and returns the function that has to have its
/// code.
pub(crate) fn code_behind<'ctx>(
    context: &'ctx Context,
    llvm: &Module<'ctx>,
    function: FunctionValue<'ctx>,
    hash: Hash,
) -> FunctionValue<'ctx> {
    let name = function.get_name().to_string_lossy();
    let code = llvm.add_function(
        &code_name(&name, hash),
        function.get_type(),
        Some(Linkage::WeakAny),
    );
    crate::emit::set_uwtable(context, code);

    let pointer = context.ptr_type(AddressSpace::default());
    let phase = context.i8_type();
    let content = context.struct_type(&[pointer.into(), phase.into()], false);
    let slot = llvm.add_global(content, None, &slot_name(&name));
    slot.set_linkage(Linkage::WeakAny);
    slot.set_initializer(&content.const_named_struct(&[
        code.as_global_value().as_pointer_value().into(),
        phase.const_zero().into(),
    ]));

    let door = door(&name);
    // SAFETY: the function belongs to this module, which copies the text.
    unsafe {
        let module = LLVMGetGlobalParent(function.as_value_ref());
        LLVMAppendModuleInlineAsm(module, door.as_ptr().cast(), door.len());
    }
    code
}

fn door(function: &str) -> String {
    let quoted = |name: &str| {
        let name = name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"_{name}\"")
    };
    let (slot, phase) = (quoted(&slot_name(function)), quoted(PHASE));
    let name = quoted(function);
    let jump = if cfg!(target_arch = "aarch64") {
        format!(
            "adrp x16, {slot}@GOTPAGE
             ldr x16, [x16, {slot}@GOTPAGEOFF]
             ldrb w17, [x16, #8]
             cbnz w17, 1f
             adrp x17, {phase}@GOTPAGE
             ldr x17, [x17, {phase}@GOTPAGEOFF]
             ldrb w17, [x17]
             strb w17, [x16, #8]
             1:
             ldr x16, [x16]
             br x16"
        )
    } else {
        format!(
            "movq {slot}@GOTPCREL(%rip), %r11
             cmpb $0, 8(%r11)
             jne 1f
             movq {phase}@GOTPCREL(%rip), %r10
             movb (%r10), %r10b
             movb %r10b, 8(%r11)
             1:
             jmpq *(%r11)"
        )
    };
    format!(
        ".section __TEXT,__text,regular,pure_instructions
         .globl {name}
         .weak_definition {name}
         .p2align 4
         {name}:
         {jump}
         "
    )
}
