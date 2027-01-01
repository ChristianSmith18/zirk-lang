//! Which instantiations a program reaches.
//!
//! The checker records a call inside a generic body against the parameters of
//! that body. One worklist of `(body, substitution)` reads every body under
//! each concrete set of arguments it is compiled with, whatever kind of body
//! it is, and collects the concrete calls made there. The specializations are
//! then emitted from that one list.

use super::*;
use zirk_sema::{GenericCallInfo, GenericInstance};

/// A method name and the arguments of its own type parameters.
pub(super) type ClassMethodArguments = (u32, String, Vec<Type>);

#[derive(Default)]
pub(super) struct Instantiations {
    /// Methods with own type parameters asked of a generic class: each
    /// instance of the class has its own body for each.
    pub(super) class_methods: Vec<ClassMethodArguments>,
    /// The program reaches more instantiations than lowering will emit.
    pub(super) too_many: bool,
}

struct Worklist<'p> {
    program: &'p ast::Program,
    classes: BTreeMap<u32, &'p ast::ClassDecl>,
    /// By the place where each one is now.
    calls: Vec<(Span, GenericCallInfo)>,
    bodies: VecDeque<(Span, HashMap<u32, Type>)>,
    seen_bodies: HashSet<(Span, Vec<(u32, Type)>)>,
    seen_calls: HashSet<CallKey>,
    seen_class_methods: HashSet<ClassMethodArguments>,
    /// Defaults with own type parameters asked of a generic contract, by
    /// contract: each adopting class has its own body for each.
    defaults: Vec<ClassMethodArguments>,
    seen_defaults: HashSet<ClassMethodArguments>,
    /// The classes that adopt them, with the arguments of an instance.
    adopters: Vec<(u32, HashMap<u32, Type>)>,
    /// How many of `defaults` every adopter seen so far has read.
    crossed_defaults: usize,
    found: Instantiations,
}

type CallKey = (String, Option<u32>, Option<u32>, bool, Vec<(u32, Type)>);

/// Fills `checked.instantiated_calls`.
pub(super) fn instantiate(program: &ast::Program, checked: &mut CheckedProgram) -> Instantiations {
    let calls: Vec<(Span, GenericCallInfo)> = generic_calls(checked)
        .into_iter()
        .map(|(span, call)| (checked.places.now(span), call.clone()))
        .collect();
    let mut work = Worklist {
        program,
        classes: class_decls(program, checked),
        calls,
        bodies: VecDeque::new(),
        seen_bodies: HashSet::new(),
        seen_calls: HashSet::new(),
        seen_class_methods: HashSet::new(),
        defaults: Vec::new(),
        seen_defaults: HashSet::new(),
        adopters: Vec::new(),
        crossed_defaults: 0,
        found: Instantiations::default(),
    };
    for index in 0..work.calls.len() {
        let call = work.calls[index].1.clone();
        work.call(checked, call, &HashMap::new());
    }
    // A class that is not generic adopts the defaults of a generic contract
    // under the arguments it names.
    for id in 0..checked.classes.len() {
        if checked.classes[id].type_params.is_empty() {
            work.adopted_defaults(checked, id as u32, &HashMap::new());
        }
    }

    let mut next_instance = 0;
    // How many of the class methods every instance seen so far has read.
    let mut crossed = 0;
    loop {
        if work.found.too_many
            || work.seen_calls.len() > MAX_GENERIC_INSTANCES
            || work.seen_bodies.len() > MAX_GENERIC_INSTANCES
        {
            work.found.too_many = true;
            break;
        }
        if let Some((span, substitution)) = work.bodies.pop_front() {
            work.body(checked, span, &substitution);
        } else if next_instance < checked.generic_instances.len() {
            if beyond_instance_limits(checked, next_instance) {
                break;
            }
            let index = next_instance;
            next_instance += 1;
            if instance_names_parameter(checked, index) {
                continue;
            }
            let instance = checked.generic_instances[index].clone();
            work.instance(checked, &instance, crossed);
        } else if crossed < work.found.class_methods.len() {
            let method = work.found.class_methods[crossed].clone();
            crossed += 1;
            for index in 0..next_instance {
                if checked.generic_instances[index].class == method.0
                    && !instance_names_parameter(checked, index)
                {
                    let instance = checked.generic_instances[index].clone();
                    work.instance_method(checked, &instance, &method);
                }
            }
        } else if work.crossed_defaults < work.defaults.len() {
            let asked = work.defaults[work.crossed_defaults].clone();
            work.crossed_defaults += 1;
            for index in 0..work.adopters.len() {
                let (class, enclosing) = work.adopters[index].clone();
                work.adopted_method(checked, class, &enclosing, &asked);
            }
        } else {
            break;
        }
    }
    work.found
}

impl Worklist<'_> {
    fn push(&mut self, span: Span, substitution: HashMap<u32, Type>) {
        if self
            .seen_bodies
            .insert((span, specialization_key(&substitution)))
        {
            self.bodies.push_back((span, substitution));
        }
    }

    /// Reads a declaration, and its body when a decorator wrote it elsewhere.
    fn push_all(
        &mut self,
        spans: impl IntoIterator<Item = Span>,
        substitution: &HashMap<u32, Type>,
    ) {
        for span in spans {
            self.push(span, substitution.clone());
        }
    }

    /// Reads one body under `substitution`: its types and its calls.
    fn body(
        &mut self,
        checked: &mut CheckedProgram,
        span: Span,
        substitution: &HashMap<u32, Type>,
    ) {
        if substitution.is_empty() {
            return;
        }
        for ty in types_within(checked, span) {
            materialize_specialized_type(checked, ty, substitution);
        }
        let span = checked.places.now(span);
        let first = self
            .calls
            .partition_point(|(at, _)| (at.file, at.start) < (span.file, span.start));
        let mut index = first;
        while let Some((at, call)) = self.calls.get(index) {
            if at.file != span.file || at.start > span.end {
                break;
            }
            index += 1;
            if at.end <= span.end {
                let call = call.clone();
                self.call(checked, call, substitution);
            }
        }
    }

    /// Records `call`, written in a body compiled under `enclosing`, and reads
    /// the bodies it reaches once all of its type arguments are concrete.
    fn call(
        &mut self,
        checked: &mut CheckedProgram,
        mut call: GenericCallInfo,
        enclosing: &HashMap<u32, Type>,
    ) {
        for argument in call.substitutions.values_mut() {
            *argument = materialize_specialized_type(checked, *argument, enclosing);
        }
        for argument in &mut call.argument_types {
            *argument = materialize_specialized_type(checked, *argument, enclosing);
        }
        let method = call
            .owner_class
            .and_then(|class| checked.classes[class as usize].method(&call.callable))
            .cloned();
        let parameters = if let Some(contract) = call.owner_contract {
            checked.contracts[contract as usize]
                .method(&call.callable)
                .map(|method| method.type_params.clone())
        } else if call.owner_class.is_some() {
            method.as_ref().map(|method| method.type_params.clone())
        } else {
            checked
                .functions
                .get(&call.callable)
                .map(|signature| signature.type_params.clone())
        };
        let Some(parameters) = parameters else {
            return;
        };
        let Some(arguments) = parameters
            .iter()
            .map(|parameter| call.substitutions.get(parameter).copied())
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        if arguments
            .iter()
            .any(|argument| type_contains_param(checked, *argument, &mut HashSet::new()))
        {
            // Read again once the enclosing body's arguments are known.
            return;
        }
        if too_deep(checked, &arguments) {
            self.found.too_many = true;
            return;
        }
        if !self.seen_calls.insert((
            call.callable.clone(),
            call.owner_class,
            call.owner_contract,
            call.is_static_method,
            specialization_key(&call.substitutions),
        )) {
            return;
        }
        checked.instantiated_calls.push(call.clone());
        let own: HashMap<u32, Type> = parameters
            .iter()
            .copied()
            .zip(arguments.iter().copied())
            .collect();

        if let Some(contract) = call.owner_contract {
            self.asked_default(checked, contract, &call.callable, &arguments);
            // Every class adopting the contract answers with its own body.
            for id in 0..checked.classes.len() {
                let class = &checked.classes[id];
                if !class.contracts.contains(&contract) {
                    continue;
                }
                let Some(supplied) = class.method(&call.callable).cloned() else {
                    continue;
                };
                if supplied.type_params.len() != arguments.len() {
                    continue;
                }
                if let Some(adopted) = supplied.from_contract {
                    self.asked_default(checked, adopted, &call.callable, &arguments);
                } else {
                    self.class_method(checked, id as u32, &supplied, &arguments);
                }
            }
        } else if let Some(class) = call.owner_class {
            let Some(method) = method else {
                return;
            };
            if let Some(contract) = method.from_contract {
                self.asked_default(checked, contract, &method.name, &arguments);
            } else {
                self.class_method(checked, class, &method, &arguments);
            }
        } else {
            self.function(checked, &call, own);
        }
    }

    /// A trait default with type parameters of its own, asked for with
    /// `arguments`.
    fn asked_default(
        &mut self,
        checked: &CheckedProgram,
        contract: u32,
        method: &str,
        arguments: &[Type],
    ) {
        if arguments.is_empty() {
            return;
        }
        let declared = &checked.contracts[contract as usize];
        if !declared.type_params.is_empty() {
            let asked = (contract, method.to_string(), arguments.to_vec());
            if self.seen_defaults.insert(asked.clone()) {
                self.defaults.push(asked);
            }
            return;
        }
        let substitution = own_substitution(checked, contract, method, arguments);
        self.default_body(checked, contract, method, substitution);
    }

    /// The body `class` has for one default asked of a generic contract.
    fn adopted_method(
        &mut self,
        checked: &mut CheckedProgram,
        class: u32,
        enclosing: &HashMap<u32, Type>,
        (contract, method, arguments): &ClassMethodArguments,
    ) {
        if !checked.classes[class as usize]
            .method(method)
            .is_some_and(|supplied| supplied.from_contract == Some(*contract))
        {
            return;
        }
        let Some(mut substitution) = contract_substitution_for_class(checked, class, *contract)
        else {
            return;
        };
        for argument in substitution.values_mut() {
            *argument = materialize_specialized_type(checked, *argument, enclosing);
        }
        substitution.extend(own_substitution(checked, *contract, method, arguments));
        self.default_body(checked, *contract, method, substitution);
    }

    fn function(
        &mut self,
        checked: &mut CheckedProgram,
        call: &GenericCallInfo,
        own: HashMap<u32, Type>,
    ) {
        let Some(signature) = checked.functions.get(&call.callable) else {
            return;
        };
        let source_name = call.callable.rsplit('.').next().unwrap_or(&call.callable);
        let Some(declaration) = self.program.functions.iter().find(|function| {
            function.name.name == source_name && function.name.span.file == signature.span.file
        }) else {
            return;
        };
        let mut substitution = call.substitutions.clone();
        substitution.extend(own);
        let spans = body_spans(declaration.span, Some(&declaration.body));
        self.push_all(spans, &substitution);
    }

    /// A method written in a class, asked for with `arguments`.
    fn class_method(
        &mut self,
        checked: &CheckedProgram,
        class: u32,
        method: &MethodInfo,
        arguments: &[Type],
    ) {
        if arguments.is_empty() {
            return;
        }
        if !method.is_static && !checked.classes[class as usize].type_params.is_empty() {
            let asked = (class, method.name.clone(), arguments.to_vec());
            if self.seen_class_methods.insert(asked.clone()) {
                self.found.class_methods.push(asked);
            }
            return;
        }
        let substitution = method
            .type_params
            .iter()
            .copied()
            .zip(arguments.iter().copied())
            .collect();
        if let Some(declared) = self.declared(method.owner, &method.name) {
            self.push_all(declared, &substitution);
        }
    }

    fn declared(&self, class: u32, method: &str) -> Option<Vec<Span>> {
        self.classes
            .get(&class)?
            .methods
            .iter()
            .find(|candidate| candidate.name.name == method && candidate.body.is_some())
            .map(|candidate| body_spans(candidate.span, candidate.body.as_ref()).collect())
    }

    fn default_body(
        &mut self,
        checked: &CheckedProgram,
        contract: u32,
        method: &str,
        substitution: HashMap<u32, Type>,
    ) {
        let name = &checked.contracts[contract as usize].name;
        let declared = self
            .program
            .contracts
            .iter()
            .find(|declaration| &declaration.name.name == name)
            .and_then(|declaration| {
                declaration
                    .methods
                    .iter()
                    .find(|candidate| candidate.name.name == method && candidate.body.is_some())
            });
        if let Some(declared) = declared {
            self.push_all(
                body_spans(declared.span, declared.body.as_ref()),
                &substitution,
            );
        }
    }

    /// The defaults the class `class` adopts from generic contracts, under the
    /// arguments it names, themselves read under `enclosing`.
    fn adopted_defaults(
        &mut self,
        checked: &mut CheckedProgram,
        class: u32,
        enclosing: &HashMap<u32, Type>,
    ) {
        self.adopters.push((class, enclosing.clone()));
        for index in 0..self.crossed_defaults {
            let asked = self.defaults[index].clone();
            self.adopted_method(checked, class, enclosing, &asked);
        }
        let adopted: Vec<(u32, String)> = checked.classes[class as usize]
            .methods
            .iter()
            .filter_map(|method| Some((method.from_contract?, method.name.clone())))
            .collect();
        for (contract, method) in adopted {
            let declared = &checked.contracts[contract as usize];
            if declared.type_params.is_empty()
                || declared
                    .method(&method)
                    .is_some_and(|method| !method.type_params.is_empty())
            {
                continue;
            }
            let Some(mut substitution) = contract_substitution_for_class(checked, class, contract)
            else {
                continue;
            };
            for argument in substitution.values_mut() {
                *argument = materialize_specialized_type(checked, *argument, enclosing);
            }
            self.default_body(checked, contract, &method, substitution);
        }
    }

    /// Every body one instance of a generic class is compiled with.
    fn instance(
        &mut self,
        checked: &mut CheckedProgram,
        instance: &GenericInstance,
        crossed: usize,
    ) {
        let substitution = class_instance_substitution(checked, instance);
        if let Some(declaration) = self.classes.get(&instance.class) {
            let spans: Vec<Span> = class_spans(declaration).collect();
            self.push_all(spans, &substitution);
        }
        self.adopted_defaults(checked, instance.class, &substitution);
        for index in 0..crossed {
            let method = self.found.class_methods[index].clone();
            if method.0 == instance.class {
                self.instance_method(checked, instance, &method);
            }
        }
    }

    fn instance_method(
        &mut self,
        checked: &mut CheckedProgram,
        instance: &GenericInstance,
        (class, name, arguments): &ClassMethodArguments,
    ) {
        let mut substitution = class_instance_substitution(checked, instance);
        let Some(method) = checked.classes[*class as usize].method(name) else {
            return;
        };
        let parameters = method.type_params.clone();
        let owner = method.owner;
        for (parameter, argument) in parameters.into_iter().zip(arguments) {
            substitution.insert(parameter, *argument);
        }
        if let Some(declared) = self.declared(owner, name) {
            self.push_all(declared, &substitution);
        }
    }
}

/// The substitution of a contract method's own type parameters.
fn own_substitution(
    checked: &CheckedProgram,
    contract: u32,
    method: &str,
    arguments: &[Type],
) -> HashMap<u32, Type> {
    checked.contracts[contract as usize]
        .method(method)
        .map(|method| {
            method
                .type_params
                .iter()
                .copied()
                .zip(arguments.iter().copied())
                .collect()
        })
        .unwrap_or_default()
}
