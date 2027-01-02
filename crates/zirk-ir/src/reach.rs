//! Leaves out of the method tables what no call through a table can reach.
//!
//! A table names every method of its class, so an object would bring all of
//! them into the program. A call through a table says which method it wants,
//! and a class cannot have two methods with one name: a method whose name no
//! such call uses is only reached by the calls that name its function.

use std::collections::{BTreeSet, HashMap};

use crate::ir::{InstKind, IrType, Module};

/// What generated code calls through the list of methods, without a call in
/// the IR: how two values of a watched global are compared.
const CALLED_BY_GENERATED_CODE: &str = "_equals";

/// The name of a method, without the class and the package it belongs to.
fn method_name(symbol: &str) -> &str {
    symbol.rsplit('$').next().unwrap_or(symbol)
}

/// Every module of one program has to be given: an object made by one of them
/// can be called by another.
pub fn leave_out_uncalled_methods(modules: &mut [&mut Module]) {
    let mut called = BTreeSet::from([CALLED_BY_GENERATED_CODE.to_owned()]);
    for module in modules.iter() {
        add_called_names(module, &mut called);
    }
    for module in modules {
        let Some(nothing) = (module.functions.iter())
            .map(|function| &function.name)
            .find(|name| crate::is_unreachable_method(name))
            .cloned()
        else {
            continue;
        };
        for layout in &mut module.objects {
            let in_abstracts = (layout.abstracts.iter_mut()).flat_map(|table| &mut table.methods);
            for symbol in layout.methods.iter_mut().chain(in_abstracts) {
                if !called.contains(method_name(symbol)) {
                    symbol.clone_from(&nothing);
                }
            }
        }
    }
}

fn add_called_names(module: &Module, called: &mut BTreeSet<String>) {
    let mut calls = BTreeSet::new();
    for function in &module.functions {
        let instructions = || function.blocks.iter().flat_map(|block| &block.instructions);
        if !instructions().any(|it| matches!(it.kind, InstKind::CallVirtual { .. })) {
            continue;
        }
        let types: HashMap<_, _> = instructions()
            .filter_map(|it| it.result.map(|result| (result, it.ty)))
            .collect();
        for instruction in instructions() {
            if let InstKind::CallVirtual { object, index, .. } = &instruction.kind
                && let Some(IrType::Object(class)) = types.get(&object.0)
            {
                calls.insert((*class, *index as usize));
            }
        }
    }
    for (class, index) in calls {
        // An abstract class has no bodies to take the name from, and an
        // override has the name of what it overrides.
        for layout in &module.objects {
            let own = (layout.ancestors.contains(&class))
                .then(|| layout.methods.get(index))
                .flatten();
            let adopted = layout
                .abstract_table(class)
                .and_then(|table| table.methods.get(index));
            let names = own.into_iter().chain(adopted);
            called.extend(names.map(|symbol| method_name(symbol).to_owned()));
        }
    }
}
