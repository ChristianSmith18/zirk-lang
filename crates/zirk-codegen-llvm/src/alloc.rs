//! Allocates small objects in the generated code.
//!
//! The collector gives each thread a run of free, zeroed slots of each size
//! class, and taking the next one is a few instructions: see
//! [`zirk_runtime_core::heap_abi`]. The runtime is called only when the run is
//! used up, and for large objects. A runtime whose runs hold a single slot, as
//! under a collection threshold of one byte, is so called for every object.
//!
//! Every call to the allocator is pointed at a function with the same signature
//! that does this and that LLVM inlines, where a constant size leaves only the
//! fast path of its class.

use std::collections::HashMap;

use inkwell::IntPredicate;
use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::builder::{Builder, BuilderError};
use inkwell::context::ContextRef;
use inkwell::module::{Linkage, Module};
use inkwell::values::{BasicValue, CallSiteValue, FunctionValue, IntValue, PointerValue};
use zirk_runtime_core::heap_abi as heap;

use crate::runtime::symbols;

pub(crate) fn inline_allocation(module: &Module<'_>) {
    let used = |name| {
        module
            .get_function(name)
            .filter(|function| function.as_global_value().get_first_use().is_some())
    };
    let allocate = used(symbols::ALLOC);
    let allocate_callable = used(symbols::ALLOC_CALLABLE);
    if allocate.is_none() && allocate_callable.is_none() {
        return;
    }
    let runtime_alloc = module
        .get_function(symbols::ALLOC)
        .expect("the allocator is declared with the other runtime functions");

    let inline = internal(module, "zirk.alloc", runtime_alloc);
    // Before the body below, which calls the runtime itself.
    runtime_alloc.replace_all_uses_with(inline);
    small_object(module, inline, runtime_alloc).expect("build the inline allocator");

    if let Some(runtime_callable) = allocate_callable {
        let callable = internal(module, "zirk.alloc.callable", runtime_callable);
        runtime_callable.replace_all_uses_with(callable);
        capture_block(module, callable, inline).expect("build the inline capture allocator");
    }
}

/// An always-inlined function of the signature of `like`.
fn internal<'ctx>(
    module: &Module<'ctx>,
    name: &str,
    like: FunctionValue<'ctx>,
) -> FunctionValue<'ctx> {
    let function = module.add_function(name, like.get_type(), Some(Linkage::Internal));
    add_attribute(&module.get_context(), function, "alwaysinline");
    function
}

fn add_attribute<'ctx>(context: &ContextRef<'ctx>, function: FunctionValue<'ctx>, name: &str) {
    let kind = Attribute::get_named_enum_kind_id(name);
    function.add_attribute(
        AttributeLoc::Function,
        context.create_enum_attribute(kind, 0),
    );
}

/// `zirk_rt_thread_heap`. A function activation stays on its OS thread: a task
/// is only resumed by the executor of the thread that started it. So the
/// address is the same all through one, and LLVM may ask for it once.
pub(crate) fn thread_heap<'ctx>(module: &Module<'ctx>) -> FunctionValue<'ctx> {
    const NAME: &str = "zirk_rt_thread_heap";
    if let Some(function) = module.get_function(NAME) {
        return function;
    }
    let context = module.get_context();
    let pointer = context.ptr_type(Default::default());
    let function = module.add_function(NAME, pointer.fn_type(&[], false), None);
    // `memory(none)` is the `memory` attribute with no bit set.
    for attribute in ["memory", "nounwind", "willreturn", "speculatable"] {
        add_attribute(&context, function, attribute);
    }
    function
}

/// The parameter that takes the address [`thread_heap`] returns.
pub(crate) const THREAD_HEAP_PARAMETER: &str = "thread.heap";

/// Makes the functions of a recursion use the address of the thread's storage
/// that they are handed, and whoever starts one hand it down. An activation
/// never changes thread, and neither do those it calls. Where nothing uses it,
/// the optimizer removes the parameter.
///
/// The allocator must be inlined already, for its uses to be found.
pub(crate) fn hand_down_thread_heap(module: &Module<'_>) -> Result<(), BuilderError> {
    let context = module.get_context();
    let builder = context.create_builder();
    let word = context.i64_type();
    let pointer = context.ptr_type(Default::default());
    let taken = module
        .get_functions()
        .filter_map(|function| {
            let at = function.get_param_iter().position(|parameter| {
                parameter.get_name().to_bytes() == THREAD_HEAP_PARAMETER.as_bytes()
            })?;
            Some((function, at as u32))
        })
        .collect::<HashMap<_, _>>();
    if taken.is_empty() {
        return Ok(());
    }
    let source = thread_heap(module);
    for function in module.get_functions() {
        let mut asks = Vec::new();
        for block in function.get_basic_blocks() {
            for instruction in block.get_instructions() {
                let Some(called) = CallSiteValue::try_from(instruction)
                    .ok()
                    .and_then(|call| call.get_called_fn_value())
                else {
                    continue;
                };
                if called == source {
                    asks.push(instruction);
                } else if let Some(&at) = taken.get(&called)
                    && let Some(handed) = instruction.get_operand(at).and_then(|it| it.value())
                    && handed.into_int_value().is_null()
                {
                    builder.position_before(&instruction);
                    let heap = builder
                        .build_call(source, &[], "thread.heap")?
                        .try_as_basic_value()
                        .basic()
                        .expect("the thread's storage has an address")
                        .into_pointer_value();
                    let heap = builder.build_ptr_to_int(heap, word, "thread.heap.address")?;
                    instruction.set_operand(at, heap);
                }
            }
        }
        if let Some(&at) = taken.get(&function)
            && !asks.is_empty()
        {
            let entry = function
                .get_first_basic_block()
                .and_then(|entry| entry.get_first_instruction())
                .expect("a variant has a body");
            builder.position_before(&entry);
            let handed = function
                .get_nth_param(at)
                .expect("the parameter found above")
                .into_int_value();
            let handed = builder.build_int_to_ptr(handed, pointer, "thread.heap.handed")?;
            for ask in asks {
                let asked = CallSiteValue::try_from(ask)
                    .expect("a call")
                    .try_as_basic_value()
                    .basic()
                    .expect("the thread's storage has an address")
                    .into_pointer_value();
                asked.replace_all_uses_with(handed);
                ask.erase_from_basic_block();
            }
        }
    }
    Ok(())
}

/// Keeps what [`thread_heap`] returns in a thread-local of the program, so that
/// only a thread's first function calls the runtime for it and every other one
/// reads it in place.
///
/// Runs after the optimizations: they need the plain call, which they make once
/// per function and which a load could not stand for.
pub(crate) fn cache_thread_heap(module: &Module<'_>) -> Result<(), BuilderError> {
    let Some(runtime) = module
        .get_function("zirk_rt_thread_heap")
        .filter(|function| function.as_global_value().get_first_use().is_some())
    else {
        return Ok(());
    };
    let context = module.get_context();
    let builder = context.create_builder();
    let pointer = context.ptr_type(Default::default());

    let cache = module.add_global(pointer, None, "zk.thread_heap.cache");
    cache.set_linkage(Linkage::Internal);
    cache.set_initializer(&pointer.const_null());
    cache.set_thread_local(true);
    let cache = cache.as_pointer_value();

    let fast = internal(module, "zk.thread_heap", runtime);
    runtime.replace_all_uses_with(fast);
    // The call below happens: nothing may move it above the test.
    for attribute in ["memory", "speculatable"] {
        runtime.remove_enum_attribute(
            AttributeLoc::Function,
            Attribute::get_named_enum_kind_id(attribute),
        );
    }

    let entry = context.append_basic_block(fast, "entry");
    let first = context.append_basic_block(fast, "first");
    let done = context.append_basic_block(fast, "done");
    builder.position_at_end(entry);
    let cached = builder
        .build_load(pointer, cache, "cached")?
        .into_pointer_value();
    let empty = builder.build_is_null(cached, "empty")?;
    builder.build_conditional_branch(empty, first, done)?;

    builder.position_at_end(first);
    let asked = builder
        .build_call(runtime, &[], "asked")?
        .try_as_basic_value()
        .basic()
        .expect("the thread's runs have an address")
        .into_pointer_value();
    builder.build_store(cache, asked)?;
    builder.build_unconditional_branch(done)?;

    builder.position_at_end(done);
    let heap = builder.build_phi(pointer, "heap")?;
    heap.add_incoming(&[(&cached, entry), (&asked, first)]);
    builder.build_return(Some(&heap.as_basic_value()))?;
    Ok(())
}

/// The body of the replacement of `zirk_rt_alloc(size, align)`.
fn small_object<'ctx>(
    module: &Module<'ctx>,
    function: FunctionValue<'ctx>,
    runtime_alloc: FunctionValue<'ctx>,
) -> Result<(), BuilderError> {
    let context = module.get_context();
    let builder = context.create_builder();
    let byte = context.i8_type();
    let word = context.i64_type();
    let pointer = context.ptr_type(Default::default());
    let constant = |value: u64| word.const_int(value, false);

    let classes = heap::CLASS_OF.map(|class| byte.const_int(u64::from(class), false));
    let class_of = table(module, "zirk.alloc.class_of", byte, &classes);
    let slots = heap::CLASS_SIZES.map(|size| word.const_int(size as u64, false));
    let class_sizes = table(module, "zirk.alloc.class_sizes", word, &slots);

    let entry = context.append_basic_block(function, "entry");
    let classify = context.append_basic_block(function, "small");
    let take = context.append_basic_block(function, "take");
    let refill = context.append_basic_block(function, "refill");
    let ready = context.append_basic_block(function, "ready");
    let done = context.append_basic_block(function, "done");

    let requested = function
        .get_nth_param(0)
        .expect("the allocator takes a size")
        .into_int_value();
    let align = function
        .get_nth_param(1)
        .expect("the allocator takes an alignment");

    builder.position_at_end(entry);
    let floor = constant(heap::HEADER_BYTES);
    let below = builder.build_int_compare(IntPredicate::ULT, requested, floor, "below")?;
    let size = builder
        .build_select(below, floor, requested, "size")?
        .into_int_value();
    let small = builder.build_int_compare(
        IntPredicate::ULE,
        size,
        constant(heap::LARGEST_SLOT as u64),
        "small",
    )?;
    builder.build_conditional_branch(small, classify, refill)?;

    builder.position_at_end(classify);
    let granule = constant(heap::CLASS_GRANULE as u64);
    let rounded = builder.build_int_add(size, constant(heap::CLASS_GRANULE as u64 - 1), "up")?;
    let units = builder.build_int_unsigned_div(rounded, granule, "units")?;
    let class = builder
        .build_load(byte, element(&builder, byte, class_of, units)?, "class")?
        .into_int_value();
    let class = builder.build_int_z_extend(class, word, "class.word")?;
    let slot = builder
        .build_load(word, element(&builder, word, class_sizes, class)?, "slot")?
        .into_int_value();
    let runs = builder
        .build_call(thread_heap(module), &[], "thread.heap")?
        .try_as_basic_value()
        .basic()
        .expect("the thread's runs have an address")
        .into_pointer_value();
    let run = builder.build_int_mul(class, constant(heap::RUN_STRIDE), "run")?;
    let run = element(&builder, byte, runs, run)?;
    let cursor_at = element(&builder, byte, run, constant(heap::RUN_CURSOR))?;
    let limit_at = element(&builder, byte, run, constant(heap::RUN_LIMIT))?;
    let cursor = builder
        .build_load(pointer, cursor_at, "cursor")?
        .into_pointer_value();
    let limit = builder
        .build_load(pointer, limit_at, "limit")?
        .into_pointer_value();
    let used_up = builder.build_int_compare(IntPredicate::EQ, cursor, limit, "used.up")?;
    builder.build_conditional_branch(used_up, refill, take)?;

    builder.position_at_end(take);
    let next = element(&builder, byte, cursor, slot)?;
    builder.build_store(cursor_at, next)?;
    builder.build_unconditional_branch(ready)?;

    builder.position_at_end(refill);
    let call = builder.build_call(runtime_alloc, &[size.into(), align.into()], "object")?;
    call.add_attribute(
        AttributeLoc::Function,
        context.create_enum_attribute(Attribute::get_named_enum_kind_id("cold"), 0),
    );
    let object = call
        .try_as_basic_value()
        .basic()
        .expect("the allocator returns a pointer")
        .into_pointer_value();
    builder.build_conditional_branch(small, ready, done)?;

    // A slot holds what its last object left. Zeroing it here, after both ways
    // of getting one, lets LLVM drop the part that the constructor writes.
    builder.position_at_end(ready);
    let fresh = builder.build_phi(pointer, "fresh")?;
    fresh.add_incoming(&[(&cursor, take), (&object, refill)]);
    let fresh = fresh.as_basic_value().into_pointer_value();
    builder.build_memset(fresh, 8, byte.const_zero(), size)?;
    let size_at = element(&builder, byte, fresh, constant(heap::OBJECT_SIZE))?;
    // The size takes the low half of its word, and a new object's other half is
    // zero, so one store writes both.
    builder.build_store(size_at, size)?;
    builder.build_return(Some(&fresh))?;

    builder.position_at_end(done);
    builder.build_return(Some(&object))?;
    Ok(())
}

/// The body of the replacement of `zirk_rt_alloc_callable(descriptor, size)`:
/// the runtime's header before `size` bytes of captures, or null for none.
fn capture_block<'ctx>(
    module: &Module<'ctx>,
    function: FunctionValue<'ctx>,
    allocate: FunctionValue<'ctx>,
) -> Result<(), BuilderError> {
    let context = module.get_context();
    let builder = context.create_builder();
    let word = context.i64_type();
    let pointer = context.ptr_type(Default::default());

    let entry = context.append_basic_block(function, "entry");
    let empty = context.append_basic_block(function, "empty");
    let filled = context.append_basic_block(function, "filled");
    let descriptor = function
        .get_nth_param(0)
        .expect("a capture block takes a descriptor");
    let size = function
        .get_nth_param(1)
        .expect("a capture block takes a size")
        .into_int_value();

    builder.position_at_end(entry);
    let none =
        builder.build_int_compare(IntPredicate::EQ, size, word.const_zero(), "no.captures")?;
    builder.build_conditional_branch(none, empty, filled)?;

    builder.position_at_end(empty);
    builder.build_return(Some(&pointer.const_null()))?;

    builder.position_at_end(filled);
    let total = builder.build_int_add(size, word.const_int(heap::HEADER_BYTES, false), "total")?;
    let object = builder
        .build_call(
            allocate,
            &[total.into(), word.const_int(8, false).into()],
            "capture_block",
        )?
        .try_as_basic_value()
        .basic()
        .expect("the allocator returns a pointer")
        .into_pointer_value();
    builder.build_store(object, descriptor)?;
    builder.build_return(Some(&object))?;
    Ok(())
}

/// A private constant array of `values`.
fn table<'ctx>(
    module: &Module<'ctx>,
    name: &str,
    element: inkwell::types::IntType<'ctx>,
    values: &[IntValue<'ctx>],
) -> PointerValue<'ctx> {
    let array = element.const_array(values);
    let global = module.add_global(array.get_type(), None, name);
    global.set_linkage(Linkage::Private);
    global.set_constant(true);
    global.set_initializer(&array);
    global.as_pointer_value()
}

/// The address `index` elements of `element` after `base`.
fn element<'ctx>(
    builder: &Builder<'ctx>,
    element: inkwell::types::IntType<'ctx>,
    base: PointerValue<'ctx>,
    index: IntValue<'ctx>,
) -> Result<PointerValue<'ctx>, BuilderError> {
    // SAFETY: the tables are indexed within their bounds, and the runs and
    // slots are memory the runtime laid out for these offsets.
    unsafe { builder.build_in_bounds_gep(element, base, &[index], "at") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkwell::OptimizationLevel;
    use inkwell::context::Context;
    use inkwell::passes::PassBuilderOptions;
    use inkwell::targets::{CodeModel, InitializationConfig, RelocMode, Target, TargetMachine};

    /// An object of 40 bytes is of the class of 48-byte slots, the second, whose
    /// run is the second 16 bytes of the thread's runs.
    #[test]
    fn a_constant_size_allocates_from_the_run_of_its_class() {
        Target::initialize_native(&InitializationConfig::default()).expect("a native target");
        let context = Context::create();
        let module = context.create_module("allocation");
        let pointer = context.ptr_type(Default::default());
        let word = context.i64_type();
        let allocate = module.add_function(
            symbols::ALLOC,
            pointer.fn_type(&[word.into(), word.into()], false),
            None,
        );
        let program = module.add_function("program", pointer.fn_type(&[], false), None);
        let builder = context.create_builder();
        builder.position_at_end(context.append_basic_block(program, "entry"));
        let object = builder
            .build_call(
                allocate,
                &[
                    word.const_int(40, false).into(),
                    word.const_int(8, false).into(),
                ],
                "object",
            )
            .expect("call the allocator")
            .try_as_basic_value()
            .basic()
            .expect("an object");
        builder
            .build_return(Some(&object))
            .expect("return the object");

        inline_allocation(&module);
        let triple = TargetMachine::get_default_triple();
        let machine = Target::from_triple(&triple)
            .expect("the host target")
            .create_target_machine(
                &triple,
                "generic",
                "",
                OptimizationLevel::Default,
                RelocMode::Default,
                CodeModel::Default,
            )
            .expect("a host machine");
        module.set_data_layout(&machine.get_target_data().get_data_layout());
        module.verify().expect("valid code");
        module
            .run_passes("default<O2>", &machine, PassBuilderOptions::create())
            .expect("optimize");

        let text = module.print_to_string().to_string();
        let body = &text[text.find("@program()").expect("the caller")..];
        let body = &body[..body.find("\n}").expect("its end")];
        assert!(body.contains("call ptr @zirk_rt_thread_heap()"), "{text}");
        assert!(body.contains("i64 16"), "the run of the class: {text}");
        assert!(body.contains("i64 48"), "the slot of the class: {text}");
        assert!(
            body.contains("store i64 40"),
            "the size of the object: {text}"
        );
        assert!(body.contains("@zirk_rt_alloc(i64 40"), "the refill: {text}");
        assert!(!text.contains("zirk.alloc.class_of"), "{text}");
    }

    #[test]
    fn a_thread_asks_the_runtime_for_its_heap_only_the_first_time() {
        let context = Context::create();
        let module = context.create_module("thread");
        let pointer = context.ptr_type(Default::default());
        let program = module.add_function("program", pointer.fn_type(&[], false), None);
        let builder = context.create_builder();
        builder.position_at_end(context.append_basic_block(program, "entry"));
        let heap = builder
            .build_call(thread_heap(&module), &[], "heap")
            .expect("call")
            .try_as_basic_value()
            .basic()
            .expect("an address");
        builder.build_return(Some(&heap)).expect("return");

        cache_thread_heap(&module).expect("cache");
        module.verify().expect("valid code");

        let text = module.print_to_string().to_string();
        assert!(text.contains("thread_local global ptr null"), "{text}");
        let body = &text[text.find("@program()").expect("the caller")..];
        let body = &body[..body.find("\n}").expect("its end")];
        assert!(body.contains("call ptr @zk.thread_heap()"), "{text}");
        assert_eq!(
            text.matches("call ptr @zirk_rt_thread_heap()").count(),
            1,
            "{text}"
        );
    }
}
