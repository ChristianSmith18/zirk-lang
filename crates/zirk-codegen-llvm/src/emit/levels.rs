//! A self-recursive function running several of its own activations in one
//! frame.
//!
//! `f$passed_limit` calls `f$level1`, which calls `f$level2`, and so on; the
//! last level calls `f$passed_limit` again. The levels are inlined, so only
//! one call in `LEVELS + 1` is a machine call. A level differs from a call in
//! three ways:
//!
//! - it has no stack check of its own: its slots are part of the frame that
//!   `f$passed_limit` checked, and [`plan`] bounds what they add to it;
//! - it reports whether it failed, so its caller does not ask the runtime
//!   about an activation that did nothing to fail;
//! - it does not poll for cancellation until it has done something that can
//!   request or report it, so the next poll is at the next real call.
//!
//! Every level, and the checked body, keeps one flag: whether an exception may be pending. While it
//! is clear, the queries for a pending exception and for cancellation answer
//! "no" without asking. Anything this file does not know to be inert sets it.

use super::*;

/// The most activations one frame holds beyond its own.
const MAX_LEVELS: usize = 3;
/// The most IR instructions a whole frame may be built from.
const INSTRUCTION_BUDGET: usize = 2_000;
/// The most machine words the slots of a whole frame may take. A stack keeps
/// at least a quarter of itself, up to 256 KiB, below its limit, far more
/// than this.
const SLOT_WORD_BUDGET: usize = 512;

/// What a variant does where it differs from an ordinary function.
#[derive(Clone, Copy)]
pub(super) struct Recursive<'ctx> {
    /// The checked variant of the function this body belongs to.
    pub own: FunctionValue<'ctx>,
    /// Where a direct call to itself goes.
    pub next: FunctionValue<'ctx>,
    /// Whether `next` is a level, which returns a pair.
    pub next_is_level: bool,
    /// Whether this body is a level.
    pub is_level: bool,
    /// The flag that says an exception may be pending.
    pub pending: Option<PointerValue<'ctx>>,
}

/// How many levels `function` gets: as many as keep the frame they build
/// within the budgets, counting every copy each self-call adds.
pub(super) fn plan<'ctx>(
    context: &'ctx Context,
    module: &ir::Module,
    function: &ir::Function,
) -> usize {
    let mut instructions = 0;
    let mut self_calls = 0usize;
    for block in &function.blocks {
        instructions += block.instructions.len() + 1;
        self_calls += block
            .instructions
            .iter()
            .filter(|instruction| calls(&instruction.kind, &function.name))
            .count();
    }
    if self_calls == 0 {
        return 0;
    }
    let words = function
        .slots
        .iter()
        .map(|slot| {
            storage_type_in(
                context,
                slot.ty,
                &module.closures,
                &module.values,
                &module.enums,
            )
            .map_or(0, words_of)
        })
        .sum::<usize>()
        .max(1);

    let mut levels = 0;
    let mut copies = 1usize;
    let mut deepest = 1usize;
    while levels < MAX_LEVELS {
        deepest = deepest.saturating_mul(self_calls);
        copies = copies.saturating_add(deepest);
        if copies.saturating_mul(instructions) > INSTRUCTION_BUDGET
            || copies.saturating_mul(words) > SLOT_WORD_BUDGET
        {
            break;
        }
        levels += 1;
    }
    levels
}

fn calls(kind: &ir::InstKind, name: &str) -> bool {
    matches!(kind, ir::InstKind::Call { callee, .. } if callee == name)
}

/// An upper bound on the machine words a value of `ty` takes.
fn words_of(ty: BasicTypeEnum<'_>) -> usize {
    match ty {
        BasicTypeEnum::StructType(ty) => ty.get_field_types().into_iter().map(words_of).sum(),
        BasicTypeEnum::ArrayType(ty) => (ty.len() as usize)
            .saturating_mul(BasicTypeEnum::try_from(ty.get_element_type()).map_or(1, words_of)),
        BasicTypeEnum::IntType(ty) => (ty.get_bit_width() as usize).div_ceil(64),
        _ => 2,
    }
}

/// Declares the `level`th variant of `function`, which takes what `passed`
/// takes and a place to say whether it failed, and returns what it returns.
///
/// The flag goes through memory because the optimizer then splits it from the
/// result once the level is inlined, and drops the caller's test on every path
/// where it is a constant. A pair returned by value stays one value.
pub(super) fn declare<'ctx>(
    context: &'ctx Context,
    llvm: &LlvmModule<'ctx>,
    passed: FunctionValue<'ctx>,
    name: &str,
    level: usize,
) -> FunctionValue<'ctx> {
    let signature = passed.get_type();
    let mut params = signature.get_param_types().into_iter().collect::<Vec<_>>();
    params.push(context.ptr_type(AddressSpace::default()).into());
    let signature = match signature.get_return_type() {
        Some(ty) => ty.fn_type(&params, false),
        None => context.void_type().fn_type(&params, false),
    };
    let variant = llvm.add_function(
        &format!("{FUNCTION_PREFIX}{name}$level{level}"),
        signature,
        Some(Linkage::Internal),
    );
    set_uwtable(context, variant);
    let kind = inkwell::attributes::Attribute::get_named_enum_kind_id("alwaysinline");
    variant.add_attribute(
        inkwell::attributes::AttributeLoc::Function,
        context.create_enum_attribute(kind, 0),
    );
    variant
}

impl<'ctx> FunctionEmitter<'ctx, '_> {
    /// Creates the flag. A level starts with it clear, as its caller had
    /// nothing pending. The checked body starts with it set, so that its
    /// entry polls, and clears it at [`Self::checked_entry`].
    pub(super) fn open_level(&mut self) {
        let Some(recursive) = self.recursive else {
            return;
        };
        let ty = self.context.bool_type();
        let flag = self.entry_alloca(ty, "maybe_pending");
        let start = if recursive.is_level {
            ty.const_zero()
        } else {
            ty.const_all_ones()
        };
        self.builder
            .build_store(flag, start)
            .expect("what may be pending on entry");
        self.recursive.as_mut().expect("just read").pending = Some(flag);
    }

    /// The stack check follows the cancellation poll of the entry, before
    /// which the body does nothing: nothing is pending here.
    pub(super) fn checked_entry(&self) {
        if !self.is_level() {
            self.set_level_flag(self.context.bool_type().const_zero());
        }
    }

    pub(super) fn is_level(&self) -> bool {
        self.recursive.is_some_and(|recursive| recursive.is_level)
    }

    fn level_flag(&self) -> Option<PointerValue<'ctx>> {
        self.recursive.and_then(|recursive| recursive.pending)
    }

    fn set_level_flag(&self, value: IntValue<'ctx>) {
        if let Some(flag) = self.level_flag() {
            self.builder
                .build_store(flag, value)
                .expect("note what may be pending");
        }
    }

    /// Sets the flag before anything that could leave an exception pending or
    /// run long enough to owe a cancellation poll.
    pub(super) fn note_effects(&self, kind: &ir::InstKind, function: &str) {
        use ir::InstKind as I;
        if self.level_flag().is_none() {
            return;
        }
        let inert = match kind {
            I::ConstInt(_)
            | I::ConstBool(_)
            | I::ConstFloat(..)
            | I::Undefined
            | I::Load(_)
            | I::Store(..)
            | I::Unary { .. }
            | I::Binary { .. }
            | I::CheckedArithmetic { .. }
            | I::IntCast(_)
            | I::WordCast(_)
            | I::FloatCast(_)
            | I::IntToFloat(_)
            | I::FloatToInt(_)
            | I::NullValue(_)
            | I::Wrap { .. }
            | I::IsNull(_)
            | I::Unwrap(_)
            | I::Retype(_)
            | I::LoadField { .. }
            | I::BuildValue { .. }
            | I::BuildEnum { .. }
            | I::Discriminant(_)
            | I::UnionTag(_)
            | I::UnionProject { .. }
            | I::IsCancelled
            | I::HasPendingException
            | I::StackExhausted => true,
            // A level says itself whether it failed.
            _ => {
                calls(kind, function)
                    && self
                        .recursive
                        .is_some_and(|recursive| recursive.next_is_level)
            }
        };
        if !inert {
            self.set_level_flag(self.context.bool_type().const_all_ones());
        }
    }

    /// `query` in a level only while something may be pending.
    pub(super) fn when_maybe_pending(
        &self,
        query: impl FnOnce(&Self) -> IntValue<'ctx>,
    ) -> IntValue<'ctx> {
        let Some(flag) = self.level_flag() else {
            return query(self);
        };
        let ty = self.context.bool_type();
        let maybe = self
            .builder
            .build_load(ty, flag, "maybe_pending")
            .expect("read the level flag")
            .into_int_value();
        let before = self.builder.get_insert_block().expect("inside a block");
        let function = before.get_parent().expect("a block has a function");
        let ask = self.context.append_basic_block(function, "level.ask");
        let done = self.context.append_basic_block(function, "level.done");
        let branch = self
            .builder
            .build_conditional_branch(maybe, ask, done)
            .expect("branch on the level flag");
        self.expect_false(branch);
        self.builder.position_at_end(ask);
        let answer = query(self);
        let asked = self.builder.get_insert_block().expect("inside a block");
        self.builder
            .build_unconditional_branch(done)
            .expect("rejoin after the query");
        self.builder.position_at_end(done);
        let result = self
            .builder
            .build_phi(ty, "level.result")
            .expect("merge the answer");
        result.add_incoming(&[(&ty.const_zero(), before), (&answer, asked)]);
        result.as_basic_value().into_int_value()
    }

    /// The answer to "is an exception pending", after which a level knows
    /// whether one is.
    pub(super) fn has_pending_exception(&self) -> IntValue<'ctx> {
        let pending = self.when_maybe_pending(|emitter| {
            emitter.flag_guarded_query(
                emitter.runtime.pending_threads,
                emitter.runtime.has_pending_exception,
            )
        });
        self.set_level_flag(pending);
        pending
    }

    /// Calls a level and keeps whether it failed for the checks that follow.
    pub(super) fn call_level(
        &self,
        level: FunctionValue<'ctx>,
        arguments: &[BasicMetadataValueEnum<'ctx>],
    ) -> Option<BasicValueEnum<'ctx>> {
        let ty = self.context.bool_type();
        let failed = self.entry_alloca(ty, "level_failed");
        let mut arguments = arguments.to_vec();
        arguments.push(failed.into());
        let result = self
            .builder
            .build_call(level, &arguments, "level")
            .expect("call a level")
            .try_as_basic_value()
            .basic();
        if let Some(flag) = self.level_flag() {
            let [maybe, failed] = [flag, failed].map(|place| {
                self.builder
                    .build_load(ty, place, "maybe_pending")
                    .expect("read what may be pending")
                    .into_int_value()
            });
            let either = self
                .builder
                .build_or(maybe, failed, "maybe_pending")
                .expect("join what may be pending");
            self.set_level_flag(either);
        }
        result
    }

    /// Before a level returns, tells its caller whether it failed. `cancelled`
    /// is the propagation of a cancellation, which leaves nothing pending.
    ///
    /// "Failed" only has to be true when the caller has to ask: whatever left
    /// the flag set is enough, and asking here would cost a query that the
    /// caller repeats.
    pub(super) fn report_failure(&self, cancelled: bool) {
        if !self.is_level() {
            return;
        }
        let failed = match self.level_flag() {
            Some(flag) if !cancelled => self
                .builder
                .build_load(self.context.bool_type(), flag, "maybe_pending")
                .expect("read the level flag")
                .into_int_value(),
            _ => self.context.bool_type().const_all_ones(),
        };
        let place = self
            .builder
            .get_insert_block()
            .and_then(|block| block.get_parent())
            .and_then(|function| function.get_last_param())
            .expect("a level is told where to report")
            .into_pointer_value();
        self.builder
            .build_store(place, failed)
            .expect("report whether the level failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A function with `self_calls` calls to itself and `others` other
    /// instructions.
    fn recursive(self_calls: usize, others: usize) -> ir::Function {
        let instruction = |kind| ir::Instruction {
            result: None,
            kind,
            ty: ir::IrType::Void,
            span: Span::new(0, 1),
        };
        let mut instructions = (0..self_calls)
            .map(|_| {
                instruction(ir::InstKind::Call {
                    callee: "f".into(),
                    args: vec![],
                })
            })
            .collect::<Vec<_>>();
        instructions.extend((0..others).map(|_| instruction(ir::InstKind::Undefined)));
        ir::Function {
            name: "f".into(),
            params: vec![],
            return_type: ir::IrType::Void,
            slots: vec![],
            blocks: vec![ir::Block {
                id: ir::BlockId(0),
                instructions,
                terminator: Some(ir::Terminator::Return(None)),
            }],
            entry: ir::BlockId(0),
            span: Span::new(0, 1),
            gc_roots: vec![],
        }
    }

    #[test]
    fn levels_stop_where_the_frame_would_pass_its_budget() {
        let context = Context::create();
        let module = ir::Module::default();
        let levels = |self_calls, others| plan(&context, &module, &recursive(self_calls, others));
        assert_eq!(levels(0, 10), 0);
        assert_eq!(levels(1, 10), MAX_LEVELS);
        assert_eq!(levels(2, 10), MAX_LEVELS);
        // 1 + 9 copies of 103 instructions fit, 1 + 9 + 81 do not.
        assert_eq!(levels(9, 93), 1);
        assert_eq!(levels(2, INSTRUCTION_BUDGET), 0);
    }
}
