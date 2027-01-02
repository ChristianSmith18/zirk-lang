//! The functions of HTTP routes that a server may run on other threads.
//!
//! The function a route is given is wrapped in one with the same signature.
//! The wrapper asks the runtime where each request runs: at once, as the
//! program wrote it, or on a thread of the route workers while this task waits.
//! Whichever it is, the runtime learns how long the function takes, which is
//! what its next answers depend on.

use super::*;

const PLACE: &str = "zirk_rt_route_place";
/// As [`PLACE`], for a route that only the thread of the program may run.
const PLACE_IN_PROGRAM: &str = "zirk_rt_route_place_in_program";
const SERVER_IS_SHARED: &str = "zirk_rt_server_is_shared";
const PATTERN: &str = "zirk_rt_route_pattern";
const IN_PROGRAM: &str = "zirk_rt_route_in_program";
const STARTED: &str = "zirk_rt_route_started";
const ENDED: &str = "zirk_rt_route_ended";
/// The number of a route whose time nobody asks for.
const UNTIMED: u64 = u32::MAX as u64;
/// The answer of [`PLACE`] that sends the request to another thread. Any other
/// one is when the function started, or zero to leave it untimed.
const ELSEWHERE: i128 = 1;

const WORD: IrType = IrType::Int(IntWidth::U64);

impl<'a> FunctionLowering<'a> {
    /// `handler`, or its wrapper when the checker found that several threads
    /// may run it and this build lets them.
    pub(super) fn share_route(&mut self, handler: Operand, span: Span) -> Operand {
        let (route, place_of) = match self.checked.shared_routes.get(&span) {
            Some(&route) => (route, PLACE),
            None if self.checked.program_routes.contains(&span) => (UNTIMED, PLACE_IN_PROGRAM),
            None if self.checked.program_patterns.contains(&span) => {
                self.declare_route_runtime(PATTERN, vec![IrType::String], IrType::Void);
                self.call_route_runtime(PATTERN, vec![handler], IrType::Void, span);
                return handler;
            }
            None => return handler,
        };
        if place_of == PLACE_IN_PROGRAM {
            self.declare_route_runtime(IN_PROGRAM, Vec::new(), IrType::Void);
            self.call_route_runtime(IN_PROGRAM, Vec::new(), IrType::Void, span);
        }
        let IrType::Callable(shape) = self.type_of_operand(handler) else {
            return handler;
        };
        for (name, params, return_type) in [
            (place_of, vec![WORD], WORD),
            (STARTED, Vec::new(), WORD),
            (ENDED, vec![WORD, WORD], IrType::Void),
        ] {
            self.declare_route_runtime(name, params, return_type);
        }
        let ClosureLayout {
            params, returns, ..
        } = self.module.closures[shape as usize].clone();
        let elsewhere = self.route_elsewhere(route, shape, &params, returns, span);
        let layout = self.module.closures.len() as u32;
        self.module.closures.push(ClosureLayout {
            captures: vec![IrType::Callable(shape)],
            params: params.clone(),
            returns,
            variadic: None,
        });
        let target = self.lifted_name("route", span);
        let types: Vec<IrType> = std::iter::once(IrType::Callable(shape))
            .chain(params)
            .collect();
        let wrapper = self.route_function(&target, &types, returns, span, |inner, given| {
            let number = inner.const_int_at(i128::from(route), WORD, span);
            let place = inner.call_route_runtime(place_of, vec![number], WORD, span);
            let place_slot = inner.spill(place, WORD, span);
            let other = inner.const_int_at(ELSEWHERE, WORD, span);
            let is_elsewhere = inner.emit(
                InstKind::Binary {
                    op: BinaryOp::Eq,
                    left: place,
                    right: other,
                },
                IrType::Boolean,
                span,
            );
            let away = inner.new_block();
            let here = inner.new_block();
            inner.terminate(Terminator::Branch {
                condition: is_elsewhere,
                then_block: away,
                else_block: here,
            });

            inner.current = away;
            let captures = inner.load_route(given, span);
            let (target, layout) = elsewhere;
            let job = inner.emit(
                InstKind::MakeCallable { target, captures },
                IrType::Callable(layout),
                span,
            );
            let result = inner.lower_thread_run(job, span);
            inner.return_from_route(result, returns);

            inner.current = here;
            let started = inner.emit(InstKind::Load(place_slot), WORD, span);
            inner.call_route(route, given, started, returns, span);
        });
        self.lifted.push(wrapper);
        self.emit(
            InstKind::MakeCallable {
                target,
                captures: vec![handler],
            },
            IrType::Callable(layout),
            span,
        )
    }

    /// Tells the runtime that the server it starts next may answer on any thread.
    pub(super) fn say_server_is_shared(&mut self, span: Span) {
        self.declare_route_runtime(SERVER_IS_SHARED, Vec::new(), IrType::Void);
        self.call_route_runtime(SERVER_IS_SHARED, Vec::new(), IrType::Void, span);
    }

    fn declare_route_runtime(&mut self, name: &str, params: Vec<IrType>, return_type: IrType) {
        if !self.module.externs.iter().any(|known| known.name == name) {
            self.module.externs.push(ExternFn {
                name: name.to_owned(),
                params,
                return_type,
            });
        }
    }

    /// The function without parameters that a worker runs, which captures the
    /// route's function and what it is called with.
    fn route_elsewhere(
        &mut self,
        route: u64,
        shape: u32,
        params: &[IrType],
        returns: IrType,
        span: Span,
    ) -> (String, u32) {
        let captures: Vec<IrType> = std::iter::once(IrType::Callable(shape))
            .chain(params.iter().copied())
            .collect();
        let layout = self.module.closures.len() as u32;
        self.module.closures.push(ClosureLayout {
            captures: captures.clone(),
            params: Vec::new(),
            returns,
            variadic: None,
        });
        let name = self.lifted_name("route.elsewhere", span);
        let body = self.route_function(&name, &captures, returns, span, |inner, given| {
            let started = inner.call_route_runtime(STARTED, Vec::new(), WORD, span);
            inner.call_route(route, given, started, returns, span);
        });
        self.lifted.push(body);
        (name, layout)
    }

    /// Calls the route's function, the first of `given`, with the others, and
    /// returns what it returns.
    fn call_route(
        &mut self,
        route: u64,
        given: &[SlotId],
        started: Operand,
        returns: IrType,
        span: Span,
    ) {
        let started = self.spill(started, WORD, span);
        let mut values = self.load_route(given, span);
        let callable = values.remove(0);
        let result = self.emit(
            InstKind::CallCallable {
                callable,
                args: values,
            },
            returns,
            span,
        );
        let number = self.const_int_at(i128::from(route), WORD, span);
        let started = self.emit(InstKind::Load(started), WORD, span);
        self.call_route_runtime(ENDED, vec![number, started], IrType::Void, span);
        let result = self.lower_throws_check(result, returns, span);
        self.return_from_route(result, returns);
    }

    fn load_route(&mut self, slots: &[SlotId], span: Span) -> Vec<Operand> {
        slots
            .iter()
            .map(|&slot| self.emit(InstKind::Load(slot), self.slot_type(slot), span))
            .collect()
    }

    fn call_route_runtime(
        &mut self,
        callee: &str,
        args: Vec<Operand>,
        returns: IrType,
        span: Span,
    ) -> Operand {
        self.emit(
            InstKind::Call {
                callee: callee.to_owned(),
                args,
            },
            returns,
            span,
        )
    }

    fn return_from_route(&mut self, result: Operand, returns: IrType) {
        let result = (!matches!(returns, IrType::Void | IrType::Never)).then_some(result);
        self.terminate(Terminator::Return(result));
    }

    /// A function made here, whose `body` gets the slots of its parameters.
    fn route_function(
        &mut self,
        name: &str,
        params: &[IrType],
        returns: IrType,
        span: Span,
        body: impl FnOnce(&mut FunctionLowering<'_>, &[SlotId]),
    ) -> Function {
        let mut inner = FunctionLowering::new(
            self.module,
            self.checked,
            self.declarations,
            self.instance_base,
            self.enum_instance_base,
        )
        .with_type_substitution(self.type_substitution.clone());
        inner.return_type = returns;
        let entry = inner.new_block();
        inner.current = entry;
        inner.scopes.push(HashMap::new());
        let slots: Vec<SlotId> = params
            .iter()
            .enumerate()
            .map(|(index, &ty)| inner.declare_slot(&format!("$route_{index}"), ty, span))
            .collect();
        body(&mut inner, &slots);
        inner.scopes.pop();
        Function {
            name: name.to_owned(),
            params: slots,
            return_type: returns,
            gc_roots: gc_roots(inner.module, &inner.slots),
            slots: inner.slots,
            blocks: inner.blocks,
            entry,
            span,
        }
    }
}
