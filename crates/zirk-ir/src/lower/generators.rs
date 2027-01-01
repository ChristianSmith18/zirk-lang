//! `fn gen` as an object that remembers where its body stopped.
//!
//! A `fn gen` becomes four functions over one object, the frame:
//!
//! ```text
//!   name(params)     allocates the frame and keeps the arguments in it
//!   name$next        runs the body up to the next `yield`
//!   name$iterator    answers the generator itself
//!   name$close       leaves the body where it stopped, running its cleanup
//! ```
//!
//! The body is lowered as any other, with each `yield` ending its block. Once
//! every value crosses blocks through a slot, [`split_at_yields`] makes each
//! of those blocks return, after saving the slots that are read later, and
//! makes the entry go back to the one where the body stopped. A generator is
//! then ordinary code for every engine: no stack of its own, and the collector
//! sees what it keeps as the fields of an object.

use std::collections::{BTreeMap, BTreeSet};

use super::*;

/// Where the body is. From one on, the `yield` it stopped at.
const STATE: u32 = 0;
/// Whether the next step leaves the body instead of going on.
const CLOSING: u32 = 1;
const FIRST_SAVED: u32 = 2;
const NOT_STARTED: i128 = 0;
const FINISHED: i128 = -1;
const RUNNING: i128 = -2;
const STATE_TYPE: IrType = IrType::Int(IntWidth::I32);

/// The contract method that finishes an iterator left before its end, for a
/// class that has nothing to finish.
pub(super) const NOTHING_TO_CLOSE: &str = "zk.nothing_to_close";

/// The generators of a module while it is being lowered.
#[derive(Debug, Clone, Default)]
pub struct Generators {
    /// Whether the program declares any, or may be handed one by code compiled
    /// apart, so its loops close what they leave.
    pub(super) present: bool,
    bodies: Vec<GeneratorBody>,
}

/// What [`split_at_yields`] needs to know about a lowered body.
#[derive(Debug, Clone)]
struct GeneratorBody {
    function: String,
    frame: u32,
    this: SlotId,
    yielded: SlotId,
    /// The arguments, in the order of the fields the call wrote.
    parameters: Vec<SlotId>,
    /// Ends the entry, which goes to where the body stopped.
    dispatch: BlockId,
    start: BlockId,
    /// Each `yield`: the block it ends and the one that goes on after it.
    yields: Vec<(BlockId, BlockId)>,
}

/// The generator whose body is being lowered.
pub(super) struct OpenGenerator {
    this: SlotId,
    yielded: SlotId,
    iteration: u32,
    yields: Vec<(BlockId, BlockId)>,
}

fn next_symbol(name: &str) -> String {
    format!("{name}$next")
}

fn iterator_symbol(name: &str) -> String {
    format!("{name}$iterator")
}

fn close_symbol(name: &str) -> String {
    format!("{name}$close")
}

/// Whether any loop of the program may hold a generator.
pub(super) fn has_generators(program: &ast::Program) -> bool {
    program.functions.iter().any(|f| f.is_generator)
}

/// The body of [`NOTHING_TO_CLOSE`].
pub(super) fn nothing_to_close() -> Function {
    let span = Span::empty(0);
    Function {
        name: NOTHING_TO_CLOSE.to_string(),
        params: vec![SlotId(0)],
        return_type: IrType::Void,
        slots: vec![Slot {
            name: "this".into(),
            ty: IrType::ObjectAny,
            span,
        }],
        blocks: vec![Block {
            id: BlockId(0),
            instructions: Vec::new(),
            terminator: Some(Terminator::Return(None)),
        }],
        entry: BlockId(0),
        span,
        gc_roots: vec![SlotId(0)],
    }
}

/// The `Iteration<T>` each `next()` of a `fn gen` answers, as the checker
/// interned it for its signature.
pub(super) fn iteration_of(checked: &CheckedProgram, returns: Type) -> Option<Type> {
    let Base::ContractInstance(instance) = returns.base else {
        return None;
    };
    let element = *checked.contract_instances[instance as usize].args.first()?;
    checked
        .enum_instances
        .iter()
        .position(|candidate| {
            checked.enums[candidate.enum_id as usize].name == "Iteration"
                && checked.enums[candidate.enum_id as usize].span == Span::empty(0)
                && candidate.args == [element]
        })
        .map(|id| Type::of(Base::EnumInstance(id as u32)))
}

impl FunctionLowering<'_> {
    /// Another function of the same generator.
    fn sibling(&mut self) -> FunctionLowering<'_> {
        FunctionLowering::new(
            self.module,
            self.checked,
            self.declarations,
            self.instance_base,
            self.enum_instance_base,
        )
        .with_type_substitution(self.type_substitution.clone())
    }

    fn load_frame(&mut self, this: SlotId, span: Span) -> Operand {
        let ty = self.slot_type(this);
        self.emit(InstKind::Load(this), ty, span)
    }

    fn store_frame(&mut self, this: SlotId, index: u32, value: Operand, span: Span) {
        let object = self.load_frame(this, span);
        self.emit_effect(
            InstKind::StoreField {
                object,
                index,
                value,
            },
            span,
        );
    }

    fn store_state(&mut self, this: SlotId, state: i128, span: Span) {
        let value = self.emit(InstKind::ConstInt(state), STATE_TYPE, span);
        self.store_frame(this, STATE, value, span);
    }

    /// Goes to the answer when the frame is in `state`, and on otherwise.
    fn branch_on_state(&mut self, this: SlotId, state: i128, span: Span) -> BlockId {
        let object = self.load_frame(this, span);
        let held = self.emit(
            InstKind::LoadField {
                object,
                index: STATE,
            },
            STATE_TYPE,
            span,
        );
        let wanted = self.emit(InstKind::ConstInt(state), STATE_TYPE, span);
        let same = self.emit(
            InstKind::Binary {
                op: BinaryOp::Eq,
                left: held,
                right: wanted,
            },
            IrType::Boolean,
            span,
        );
        let matched = self.new_block();
        let other = self.new_block();
        self.terminate(Terminator::Branch {
            condition: same,
            then_block: matched,
            else_block: other,
        });
        self.current = other;
        matched
    }

    fn finish(
        mut self,
        name: String,
        params: Vec<SlotId>,
        span: Span,
    ) -> (Function, Vec<Function>) {
        self.scopes.clear();
        let lifted = std::mem::take(&mut self.lifted);
        let gc_roots = gc_roots(self.module, &self.slots);
        (
            Function {
                name,
                params,
                return_type: self.return_type,
                slots: self.slots,
                blocks: self.blocks,
                entry: BlockId(0),
                span,
                gc_roots,
            },
            lifted,
        )
    }

    /// The functions of one `fn gen`: the one its name calls, then the rest.
    pub(super) fn run_generator(
        mut self,
        function: &ast::FnDecl,
        returns: Type,
        params: Vec<(String, IrType, Span)>,
    ) -> (Function, Vec<Function>) {
        let span = function.span;
        let name = self.standard_stream_function_symbol(function);
        let iteration = iteration_of(self.checked, returns)
            .expect("the checker interned the `Iteration<T>` of every generator");
        let iteration_ty = self.ir_type(iteration);
        let IrType::Enum(iteration) = iteration_ty else {
            unreachable!("`Iteration<T>` is an enum")
        };
        let generator = self.native_contract_id("Generator");
        let iterator = self.native_contract_id("Iterator");
        let iterable = self.native_contract_id("Iterable");
        let frame = self.module.objects.len() as u32;
        let field = |name: &str, ty| ObjectField {
            name: name.to_string(),
            ty,
            unlisted: true,
            json_name: None,
        };
        let table = |contract, methods| ContractTable {
            contract,
            methods,
            specializations: Vec::new(),
        };
        self.module.objects.push(ObjectLayout {
            name: "Generator".to_string(),
            fields: [
                field("state", STATE_TYPE),
                field("closing", IrType::Boolean),
            ]
            .into_iter()
            .chain(params.iter().map(|(name, ty, _)| field(name, *ty)))
            .collect(),
            methods: Vec::new(),
            contracts: vec![
                table(iterator, vec![next_symbol(&name), close_symbol(&name)]),
                table(iterable, vec![iterator_symbol(&name)]),
                table(generator, vec![close_symbol(&name)]),
            ],
            ancestors: vec![frame],
            abstracts: Vec::new(),
        });

        let created = self.sibling().run_generator_call(
            name.clone(),
            frame,
            IrType::Contract(generator),
            &params,
            span,
        );
        let itself =
            self.sibling()
                .run_generator_iterator(&name, frame, IrType::Contract(iterator), span);
        let closed = self
            .sibling()
            .run_generator_close(&name, frame, iteration_ty, span);
        let (body, mut lifted) = self.run_generator_body(function, name, frame, iteration, &params);
        lifted.extend([itself, closed, body]);
        (created, lifted)
    }

    fn run_generator_call(
        mut self,
        name: String,
        frame: u32,
        returns: IrType,
        params: &[(String, IrType, Span)],
        span: Span,
    ) -> Function {
        self.return_type = returns;
        self.current = self.new_block();
        let slots: Vec<SlotId> = params
            .iter()
            .map(|(name, ty, span)| self.declare_slot(name, *ty, *span))
            .collect();
        self.lower_stack_check(span);
        let object = self.emit(InstKind::Alloc(frame), IrType::Object(frame), span);
        let this = self.declare_slot("this", IrType::Object(frame), span);
        self.emit_effect(InstKind::Store(this, object), span);
        self.store_state(this, NOT_STARTED, span);
        let open = self.emit(InstKind::ConstBool(false), IrType::Boolean, span);
        self.store_frame(this, CLOSING, open, span);
        for (index, (slot, (_, ty, _))) in slots.iter().zip(params).enumerate() {
            let value = self.emit(InstKind::Load(*slot), *ty, span);
            self.store_frame(this, FIRST_SAVED + index as u32, value, span);
        }
        let object = self.load_frame(this, span);
        let generator = self.emit(InstKind::Retype(object), returns, span);
        self.terminate(Terminator::Return(Some(generator)));
        self.finish(name, slots, span).0
    }

    fn run_generator_iterator(
        mut self,
        name: &str,
        frame: u32,
        returns: IrType,
        span: Span,
    ) -> Function {
        self.return_type = returns;
        self.current = self.new_block();
        let this = self.declare_slot("this", IrType::Object(frame), span);
        let object = self.load_frame(this, span);
        let itself = self.emit(InstKind::Retype(object), returns, span);
        self.terminate(Terminator::Return(Some(itself)));
        self.finish(iterator_symbol(name), vec![this], span).0
    }

    /// One that never started has nothing to clean up, and one that finished
    /// already did. Otherwise the body goes on once, straight to its exit.
    fn run_generator_close(
        mut self,
        name: &str,
        frame: u32,
        iteration: IrType,
        span: Span,
    ) -> Function {
        self.return_type = IrType::Void;
        self.current = self.new_block();
        let this = self.declare_slot("this", IrType::Object(frame), span);
        let finished = self.branch_on_state(this, FINISHED, span);
        let not_started = self.branch_on_state(this, NOT_STARTED, span);
        let running = self.branch_on_state(this, RUNNING, span);
        let closing = self.emit(InstKind::ConstBool(true), IrType::Boolean, span);
        self.store_frame(this, CLOSING, closing, span);
        let object = self.load_frame(this, span);
        let left = self.emit(
            InstKind::Call {
                callee: next_symbol(name),
                args: vec![object],
            },
            iteration,
            span,
        );
        self.lower_throws_check(left, iteration, span);
        self.terminate(Terminator::Return(None));

        self.current = running;
        self.refuse_running(span);
        self.current = not_started;
        self.store_state(this, FINISHED, span);
        self.terminate(Terminator::Return(None));
        self.current = finished;
        self.terminate(Terminator::Return(None));
        self.finish(close_symbol(name), vec![this], span).0
    }

    fn run_generator_body(
        mut self,
        function: &ast::FnDecl,
        name: String,
        frame: u32,
        iteration: u32,
        params: &[(String, IrType, Span)],
    ) -> (Function, Vec<Function>) {
        let span = function.span;
        self.return_type = IrType::Enum(iteration);
        self.current = self.new_block();
        self.scopes.push(HashMap::new());
        let this = self.declare_slot("<generator>", IrType::Object(frame), span);
        let yielded = self.declare_slot("<yielded>", self.return_type, span);

        self.lower_stack_check(span);
        let finished = self.branch_on_state(this, FINISHED, span);
        let running = self.branch_on_state(this, RUNNING, span);
        let dispatch = self.current;
        self.current = finished;
        self.finish_iteration(iteration, span);
        self.current = running;
        self.refuse_running(span);

        // The blocks from here on are the body's.
        let start = self.new_block();
        self.current = dispatch;
        self.terminate(Terminator::Jump(start));
        self.current = start;
        let parameters = params
            .iter()
            .map(|(name, ty, span)| self.declare_slot(name, *ty, *span))
            .collect();
        self.generator = Some(OpenGenerator {
            this,
            yielded,
            iteration,
            yields: Vec::new(),
        });
        if self.awaits_generated_member(span) {
            self.terminate(Terminator::Unreachable);
        } else {
            self.lower_block(&function.body);
            self.finish_iteration(iteration, span);
        }

        let open = self.generator.take().expect("opened above");
        let symbol = next_symbol(&name);
        self.module.generators.bodies.push(GeneratorBody {
            function: symbol.clone(),
            frame,
            this,
            yielded,
            parameters,
            dispatch,
            start,
            yields: open.yields,
        });
        self.finish(symbol, vec![this], span)
    }

    /// A generator that asks itself for a value would wait for itself.
    fn refuse_running(&mut self, span: Span) {
        if let Some(native) = self.checked.native_exceptions {
            self.throw_native_failure(
                native.iterator_invalidated,
                "a generator was used from its own body while it was running",
                span,
            );
        }
        self.terminate(Terminator::Unreachable);
    }

    fn variant(&self, iteration: u32, name: &str) -> u32 {
        self.checked.enums[iteration as usize]
            .discriminant(name)
            .expect("the native `Iteration<T>` declares it")
    }

    fn finish_iteration(&mut self, iteration: u32, span: Span) {
        let done = self.emit(
            InstKind::BuildEnum {
                enum_id: iteration,
                variant: self.variant(iteration, "Done"),
                fields: Vec::new(),
            },
            IrType::Enum(iteration),
            span,
        );
        self.terminate(Terminator::Return(Some(done)));
    }

    /// Ends the body of a generator at `return;`, once its cleanup ran.
    /// Answers whether a generator was being lowered.
    pub(super) fn end_generator(&mut self, span: Span) -> bool {
        let Some(open) = &self.generator else {
            return false;
        };
        self.finish_iteration(open.iteration, span);
        true
    }

    pub(super) fn lower_yield(&mut self, stmt: &ast::YieldStmt) {
        let span = stmt.span;
        let open = self
            .generator
            .as_ref()
            .expect("a verified program yields only in a `fn gen`");
        let (this, yielded, iteration) = (open.this, open.yielded, open.iteration);
        let item = self.variant(iteration, "Item");
        let layout = &self.module.enums[iteration as usize];
        let element = layout.fields[layout.variants[item as usize][0] as usize].ty;
        let value = self.lower_expr_as(&stmt.value, element);
        let answer = self.emit(
            InstKind::BuildEnum {
                enum_id: iteration,
                variant: item,
                fields: vec![value],
            },
            IrType::Enum(iteration),
            span,
        );
        self.emit_effect(InstKind::Store(yielded, answer), span);
        let resumed = self.new_block();
        let stopped = self.current;
        self.terminate(Terminator::Jump(resumed));
        self.generator
            .as_mut()
            .expect("read above")
            .yields
            .push((stopped, resumed));

        self.current = resumed;
        let object = self.load_frame(this, span);
        let closing = self.emit(
            InstKind::LoadField {
                object,
                index: CLOSING,
            },
            IrType::Boolean,
            span,
        );
        let leave = self.new_block();
        let go_on = self.new_block();
        self.terminate(Terminator::Branch {
            condition: closing,
            then_block: leave,
            else_block: go_on,
        });
        self.current = leave;
        self.lower_return(&ast::ReturnStmt { value: None, span });
        self.current = go_on;
    }

    /// Whether an iterator of this type can hold a generator.
    pub(super) fn may_have_to_close(&self, iterator: IrType) -> bool {
        if !self.module.generators.present || self.checked.native_exceptions.is_none() {
            return false;
        }
        let IrType::Object(class) = iterator else {
            return true;
        };
        let contract = self.native_contract_id("Iterator");
        (self.module.objects[class as usize].contracts.iter())
            .find(|table| table.contract == contract)
            .is_some_and(|table| table.methods[1] != NOTHING_TO_CLOSE)
    }

    /// Finishes the iterator in `slot`, which a loop leaves before its end.
    pub(super) fn close_iterator(&mut self, slot: SlotId, span: Span) {
        let contract = self.native_contract_id("Iterator");
        let ty = self.slot_type(slot);
        let object = self.emit(InstKind::Load(slot), ty, span);
        let closed = self.emit(
            InstKind::CallContract {
                object,
                contract,
                index: 1,
                specialization: None,
                args: Vec::new(),
            },
            IrType::Void,
            span,
        );
        self.lower_throws_check(closed, IrType::Void, span);
    }
}

/// Appends instructions to the blocks of a finished function.
struct Editor<'a> {
    function: &'a mut Function,
    next_value: u32,
    this: SlotId,
    frame: IrType,
}

impl Editor<'_> {
    fn value(&mut self, into: &mut Vec<Instruction>, kind: InstKind, ty: IrType) -> Operand {
        let result = ValueId(self.next_value);
        self.next_value += 1;
        into.push(Instruction {
            result: Some(result),
            kind,
            ty,
            span: self.function.span,
        });
        Operand(result)
    }

    fn effect(&self, into: &mut Vec<Instruction>, kind: InstKind) {
        into.push(Instruction {
            result: None,
            kind,
            ty: IrType::Void,
            span: self.function.span,
        });
    }

    fn store_state(&mut self, into: &mut Vec<Instruction>, state: i128) {
        let object = self.value(into, InstKind::Load(self.this), self.frame);
        let value = self.value(into, InstKind::ConstInt(state), STATE_TYPE);
        let index = STATE;
        self.effect(
            into,
            InstKind::StoreField {
                object,
                index,
                value,
            },
        );
    }

    fn add_block(&mut self, instructions: Vec<Instruction>, terminator: Terminator) -> BlockId {
        let id = BlockId(self.function.blocks.len() as u32);
        self.function.blocks.push(Block {
            id,
            instructions,
            terminator: Some(terminator),
        });
        id
    }
}

/// Turns each `yield` into a return that a later call goes on from.
pub(super) fn split_at_yields(module: &mut Module) {
    for body in std::mem::take(&mut module.generators.bodies) {
        let Some(at) = module
            .functions
            .iter()
            .position(|function| function.name == body.function)
        else {
            continue;
        };
        let mut function = std::mem::replace(&mut module.functions[at], nothing_to_close());
        split(module, &mut function, &body);
        module.functions[at] = function;
    }
}

fn split(module: &mut Module, function: &mut Function, body: &GeneratorBody) {
    debug_assert!(
        function
            .blocks
            .iter()
            .enumerate()
            .all(|(index, block)| block.id.0 as usize == index)
    );
    let live = live_at_entry(function);
    let stored = stored_at_end(function, body.start);
    // Those fields come first; the other slots that are kept get one each.
    let mut fields: BTreeMap<SlotId, u32> =
        body.parameters.iter().copied().zip(FIRST_SAVED..).collect();
    let of_parameters: BTreeSet<SlotId> = fields.keys().copied().collect();

    let kept: Vec<Vec<SlotId>> = body
        .yields
        .iter()
        .map(|(_, resumed)| {
            live[resumed.0 as usize]
                .iter()
                .copied()
                .filter(|slot| *slot != body.this)
                .collect()
        })
        .collect();
    // A slot that only some paths fill needs something to save on the others.
    let mut blank = BTreeSet::new();
    for ((stopped, _), slots) in body.yields.iter().zip(&kept) {
        for slot in slots {
            // It would name a place of a call that already returned. The
            // checker refuses the ones it sees; a type argument may hide one.
            let ty = function.slots[slot.0 as usize].ty;
            assert!(
                !names_a_frame(module, ty),
                "`{}` keeps a {ty:?} across a `yield`, which may only live in one call",
                function.name
            );
            fields.entry(*slot).or_insert_with(|| {
                let layout = &mut module.objects[body.frame as usize].fields;
                layout.push(ObjectField {
                    name: format!("saved{}", slot.0),
                    ty: function.slots[slot.0 as usize].ty,
                    unlisted: true,
                    json_name: None,
                });
                layout.len() as u32 - 1
            });
            if !of_parameters.contains(slot)
                && !stored[stopped.0 as usize]
                    .as_ref()
                    .is_none_or(|stored| stored.contains(slot))
            {
                blank.insert(*slot);
            }
        }
    }

    let next_value = function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| instruction.result)
        .map(|value| value.0 + 1)
        .max()
        .unwrap_or(0);
    let mut editor = Editor {
        function,
        next_value,
        this: body.this,
        frame: IrType::Object(body.frame),
    };

    // Every other way out of the body finishes it.
    let stops: BTreeSet<BlockId> = body.yields.iter().map(|(stopped, _)| *stopped).collect();
    for index in body.start.0 as usize..editor.function.blocks.len() {
        if !stops.contains(&BlockId(index as u32))
            && matches!(
                editor.function.blocks[index].terminator,
                Some(Terminator::Return(_) | Terminator::Cancel)
            )
        {
            let mut instructions = std::mem::take(&mut editor.function.blocks[index].instructions);
            editor.store_state(&mut instructions, FINISHED);
            editor.function.blocks[index].instructions = instructions;
        }
    }

    let yielded_ty = editor.function.slots[body.yielded.0 as usize].ty;
    for (number, ((stopped, _), slots)) in body.yields.iter().zip(&kept).enumerate() {
        let index = stopped.0 as usize;
        let mut instructions = std::mem::take(&mut editor.function.blocks[index].instructions);
        for slot in slots {
            let ty = editor.function.slots[slot.0 as usize].ty;
            let object = editor.value(&mut instructions, InstKind::Load(body.this), editor.frame);
            let value = editor.value(&mut instructions, InstKind::Load(*slot), ty);
            editor.effect(
                &mut instructions,
                InstKind::StoreField {
                    object,
                    index: fields[slot],
                    value,
                },
            );
        }
        editor.store_state(&mut instructions, number as i128 + 1);
        let answer = editor.value(&mut instructions, InstKind::Load(body.yielded), yielded_ty);
        let block = &mut editor.function.blocks[index];
        block.instructions = instructions;
        block.terminator = Some(Terminator::Return(Some(answer)));
    }

    // The first step reads the arguments, the others what was saved.
    let parameters = of_parameters
        .iter()
        .copied()
        .filter(|slot| live[body.start.0 as usize].contains(slot))
        .collect();
    let steps = std::iter::once((parameters, body.start))
        .chain(
            kept.into_iter()
                .zip(body.yields.iter().map(|(_, resumed)| *resumed)),
        )
        .collect::<Vec<(Vec<SlotId>, BlockId)>>();
    let mut entries = Vec::new();
    for (number, (slots, target)) in steps.into_iter().enumerate() {
        let mut instructions = Vec::new();
        if number == 0 {
            for slot in &blank {
                let ty = editor.function.slots[slot.0 as usize].ty;
                let nothing = editor.value(&mut instructions, InstKind::Undefined, ty);
                editor.effect(&mut instructions, InstKind::Store(*slot, nothing));
            }
        }
        for slot in slots {
            let ty = editor.function.slots[slot.0 as usize].ty;
            let object = editor.value(&mut instructions, InstKind::Load(body.this), editor.frame);
            let value = editor.value(
                &mut instructions,
                InstKind::LoadField {
                    object,
                    index: fields[&slot],
                },
                ty,
            );
            editor.effect(&mut instructions, InstKind::Store(slot, value));
        }
        entries.push(editor.add_block(instructions, Terminator::Jump(target)));
    }

    // The entry holds the state it found before it says the body is running.
    let held = SlotId(editor.function.slots.len() as u32);
    editor.function.slots.push(Slot {
        name: "<state>".to_string(),
        ty: STATE_TYPE,
        span: editor.function.span,
    });
    let index = body.dispatch.0 as usize;
    let mut instructions = std::mem::take(&mut editor.function.blocks[index].instructions);
    let object = editor.value(&mut instructions, InstKind::Load(body.this), editor.frame);
    let state = editor.value(
        &mut instructions,
        InstKind::LoadField {
            object,
            index: STATE,
        },
        STATE_TYPE,
    );
    editor.effect(&mut instructions, InstKind::Store(held, state));
    editor.store_state(&mut instructions, RUNNING);
    editor.function.blocks[index].instructions = instructions;
    let last = entries.pop().expect("the first step is always there");
    let mut next = last;
    for (number, entry) in entries.into_iter().enumerate().rev() {
        let mut instructions = Vec::new();
        let state = editor.value(&mut instructions, InstKind::Load(held), STATE_TYPE);
        let wanted = editor.value(
            &mut instructions,
            InstKind::ConstInt(number as i128),
            STATE_TYPE,
        );
        let condition = editor.value(
            &mut instructions,
            InstKind::Binary {
                op: BinaryOp::Eq,
                left: state,
                right: wanted,
            },
            IrType::Boolean,
        );
        next = editor.add_block(
            instructions,
            Terminator::Branch {
                condition,
                then_block: entry,
                else_block: next,
            },
        );
    }
    editor.function.blocks[index].terminator = Some(Terminator::Jump(next));
}

/// Whether a value of `ty` is only good while the call that made it runs.
fn names_a_frame(module: &Module, ty: IrType) -> bool {
    let within = |id: u32| {
        (module.values[id as usize].fields.iter()).any(|field| names_a_frame(module, field.ty))
    };
    match ty {
        IrType::Pointer(_)
        | IrType::NativeSlice(_)
        | IrType::NativeSliceMut(_)
        | IrType::Dependent(_)
        | IrType::JournalHandle
        | IrType::BorrowedView { .. } => true,
        IrType::Value(id) | IrType::Nullable(Nullable::Value(id)) => within(id),
        _ => false,
    }
}

fn successors(block: &Block) -> Vec<usize> {
    block
        .terminator
        .iter()
        .flat_map(Terminator::successors)
        .map(|id| id.0 as usize)
        .collect()
}

/// The slots each block reads before it writes them, or leaves for a later one
/// to read. Only a whole store ends what a slot held; an instruction that
/// names one in any other way may read it.
fn live_at_entry(function: &Function) -> Vec<BTreeSet<SlotId>> {
    let mut live = vec![BTreeSet::new(); function.blocks.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for (index, block) in function.blocks.iter().enumerate().rev() {
            let mut slots: BTreeSet<SlotId> = successors(block)
                .into_iter()
                .flat_map(|next| live[next].iter().copied().collect::<Vec<_>>())
                .collect();
            for instruction in block.instructions.iter().rev() {
                match &instruction.kind {
                    InstKind::Store(slot, _) => {
                        slots.remove(slot);
                    }
                    kind => slots.extend(kind.slots()),
                }
            }
            if slots != live[index] {
                live[index] = slots;
                changed = true;
            }
        }
    }
    live
}

/// The slots every path from `start` has filled by the end of each block, and
/// `None` for a block no path reaches.
fn stored_at_end(function: &Function, start: BlockId) -> Vec<Option<BTreeSet<SlotId>>> {
    let mut entry: Vec<Option<BTreeSet<SlotId>>> = vec![None; function.blocks.len()];
    let mut end = entry.clone();
    entry[start.0 as usize] = Some(BTreeSet::new());
    let mut pending = vec![start.0 as usize];
    while let Some(index) = pending.pop() {
        let Some(mut stored) = entry[index].clone() else {
            continue;
        };
        let block = &function.blocks[index];
        for instruction in &block.instructions {
            stored.extend(instruction.kind.slots());
        }
        if end[index].as_ref() == Some(&stored) {
            continue;
        }
        for next in successors(block) {
            let joined = match &entry[next] {
                Some(before) => before.intersection(&stored).copied().collect(),
                None => stored.clone(),
            };
            if entry[next].as_ref() != Some(&joined) {
                entry[next] = Some(joined);
                pending.push(next);
            }
        }
        end[index] = Some(stored);
    }
    end
}
