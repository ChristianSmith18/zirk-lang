//! Links a function's frame into its thread's chain with plain stores, instead
//! of two or three calls into the runtime. The layout is `heap_abi`'s.

use inkwell::module::Module;
use inkwell::values::{BasicValueEnum, CallSiteValue, FunctionValue, InstructionValue};
use zirk_runtime_core::heap_abi as heap;

use crate::runtime::symbols;

pub(crate) fn inline_frames(module: &Module<'_>) {
    if module.get_function(symbols::PUSH_FRAME).is_none() {
        return;
    }
    for function in module.get_functions() {
        link_frame(module, function).expect("build the inline frame");
    }
}

fn link_frame<'ctx>(
    module: &Module<'ctx>,
    function: FunctionValue<'ctx>,
) -> Result<(), inkwell::builder::BuilderError> {
    let Some(entry) = function.get_first_basic_block() else {
        return Ok(());
    };
    let (mut pushes, mut unions, mut pops) = (Vec::new(), Vec::new(), Vec::new());
    for block in function.get_basic_blocks() {
        for instruction in block.get_instructions() {
            let Some(called) = CallSiteValue::try_from(instruction)
                .ok()
                .and_then(|call| call.get_called_fn_value())
            else {
                continue;
            };
            match called.get_name().to_bytes() {
                name if name == symbols::PUSH_FRAME.as_bytes() => pushes.push(instruction),
                name if name == symbols::PUSH_UNION_ROOTS.as_bytes() => unions.push(instruction),
                name if name == symbols::POP_FRAME.as_bytes() => pops.push(instruction),
                _ => {}
            }
        }
    }
    // Rooting gives a function one frame, opened before anything branches.
    // Anything else keeps calling the runtime.
    let ([push], true) = (pushes.as_slice(), unions.len() <= 1) else {
        return Ok(());
    };
    if push.get_parent() != Some(entry)
        || unions.iter().any(|union| union.get_parent() != Some(entry))
    {
        return Ok(());
    }

    let context = module.get_context();
    let builder = context.create_builder();
    let word = context.i64_type();
    let pointer = context.ptr_type(Default::default());
    let argument = |call: &InstructionValue<'ctx>, at| -> BasicValueEnum<'ctx> {
        call.get_operand(at)
            .and_then(|operand| operand.value())
            .expect("a frame is pushed with its roots and their count")
    };

    builder.position_before(
        &entry
            .get_first_instruction()
            .expect("the frame is pushed in the entry block"),
    );
    let record =
        builder.build_alloca(pointer.array_type(heap::LINKED_WORDS as u32), "frame.link")?;
    // The union table is filled between the two pushes, so the frame is linked
    // where the later one was.
    let union = unions.first();
    builder.position_before(union.unwrap_or(push));
    let thread = builder
        .build_call(crate::alloc::thread_heap(module), &[], "thread.heap")?
        .try_as_basic_value()
        .basic()
        .expect("the thread's storage has an address")
        .into_pointer_value();
    let field = |base, at: u64| {
        // SAFETY: a constant offset inside the record or the thread's storage.
        unsafe {
            builder.build_in_bounds_gep(context.i8_type(), base, &[word.const_int(at, false)], "")
        }
    };
    let head = builder
        .build_load(pointer, field(thread, heap::FRAME_HEAD_SLOT)?, "frame.head")?
        .into_pointer_value();
    let previous = builder.build_load(pointer, head, "frame.previous")?;
    let store = |at: u64, value: BasicValueEnum<'ctx>| {
        builder
            .build_store(field(record, at * 8)?, value)
            .map(|_| ())
    };
    store(heap::LINKED_PREV, previous)?;
    store(heap::LINKED_ROOTS, argument(push, 0))?;
    store(heap::LINKED_COUNT, argument(push, 1))?;
    // The runtime reads no unions in a frame that holds its roots itself.
    let direct = argument(push, 1)
        .into_int_value()
        .get_sign_extended_constant()
        .is_some_and(|count| count < 0);
    if !direct || union.is_some() {
        store(
            heap::LINKED_UNION_ROOTS,
            union.map_or(pointer.const_null().into(), |union| argument(union, 0)),
        )?;
        store(
            heap::LINKED_UNION_COUNT,
            union.map_or(word.const_zero().into(), |union| argument(union, 1)),
        )?;
    }
    builder.build_store(head, record)?;

    for pop in &pops {
        builder.position_before(pop);
        let previous = builder.build_load(pointer, record, "frame.previous")?;
        builder.build_store(head, previous)?;
    }
    for call in pushes.iter().chain(&unions).chain(&pops) {
        call.erase_from_basic_block();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use inkwell::context::Context;
    use inkwell::memory_buffer::MemoryBuffer;

    #[test]
    fn a_frame_is_linked_without_calling_the_runtime() {
        let ir = "declare void @zirk_rt_push_frame(ptr, i64)\n\
             declare void @zirk_rt_push_union_roots(ptr, i64)\n\
             declare void @zirk_rt_pop_frame()\n\
             declare void @work()\n\
             define void @f(i1 %which) {\n\
             entry:\n\
             %roots = alloca [1 x ptr]\n\
             %unions = alloca [3 x ptr]\n\
             call void @zirk_rt_push_frame(ptr %roots, i64 1)\n\
             store ptr null, ptr %unions\n\
             call void @zirk_rt_push_union_roots(ptr %unions, i64 1)\n\
             br i1 %which, label %one, label %two\n\
             one:\n\
             call void @work()\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             two:\n\
             call void @zirk_rt_pop_frame()\n\
             ret void\n\
             }\n";
        let context = Context::create();
        let buffer = MemoryBuffer::create_from_memory_range_copy(ir.as_bytes(), "frames");
        let module = context.create_module_from_ir(buffer).expect("valid IR");
        super::inline_frames(&module);
        module.verify().expect("still valid");
        let text = module.print_to_string().to_string();
        assert!(!text.contains("call void @zirk_rt_p"), "{text}");
        assert_eq!(text.matches("call ptr @zirk_rt_thread_heap()").count(), 1);
        // One store links the frame and one on each way out unlinks it.
        let links = text
            .lines()
            .filter(|line| line.contains("store ") && line.contains(", ptr %frame.head,"));
        assert_eq!(links.count(), 3, "{text}");
    }
}
