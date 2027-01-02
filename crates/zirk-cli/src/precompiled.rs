//! What the IR of a precompiled package may contain.
//!
//! A sidecar module did not necessarily come from our lowering, so nothing is
//! taken from how lowering would have written it: it holds no raw memory, it
//! declares a runtime symbol only with the compiler's own signature, calls pass
//! the types their target declares, an object is not given another class without
//! the run-time check, and the collector's roots are derived again.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use zirk_ir::{Function, InstKind, IrType, Module, Operand, ValueId};

use crate::driver::PortablePackageLink;

/// Makes every change of an object's class in `module` a checked one.
///
/// Lowering retypes a reference once the program has established its class,
/// which cannot be established again from the IR. The run-time check stays
/// true for such a module and stops any other.
pub(crate) fn check_conversions(module: &mut Module) {
    for function in &mut module.functions {
        let types = value_types(function);
        for instruction in function.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
            let InstKind::Retype(operand) = instruction.kind else {
                continue;
            };
            if let IrType::Object(target_class) = instruction.ty
                && types.get(&operand.0) != Some(&instruction.ty)
            {
                instruction.kind = InstKind::CheckedCast {
                    object: operand,
                    target_class,
                };
            }
        }
    }
}

/// Replaces the collector roots `module` lists with the ones its slot types
/// call for, by the rule lowering follows. Runs on a verified module, whose
/// layout ids are known to exist.
pub(crate) fn recompute_roots(module: &mut Module) {
    for index in 0..module.functions.len() {
        let roots = zirk_ir::gc_roots(module, &module.functions[index].slots);
        module.functions[index].gc_roots = roots;
    }
}

/// Leaves out of a package the parts of the standard library that its own code
/// does not reach. Lowering gives every module all of them, and here no linker
/// follows to drop the rest: whoever installs the package would receive it.
///
/// The functions of the package itself all stay, because a consumer may name
/// any of them, also through a class table. Class layouts stay in their place,
/// since a type is its position in the list; the table of a class that nothing
/// names is emptied.
pub(crate) fn leave_out_unused_library(
    module: &mut Module,
    package: &str,
    exports: &[crate::zpkg::PortableIrExport],
) -> Result<(), serde_json::Error> {
    let prefix = crate::zpkg::portable_ir_function_name(package, "");
    let library: HashSet<&str> = (compiler_module().functions.iter())
        .map(|function| function.name.as_str())
        .collect();
    let exported: HashSet<&str> = exports.iter().map(|it| it.ir_symbol.as_str()).collect();
    let is_root = |name: &str| {
        let own = name.strip_prefix(&prefix).unwrap_or(name);
        exported.contains(name)
            || zirk_ir::is_unreachable_method(name)
            // Generated code looks for some of them by the end of their name.
            || zirk_ir::is_native_raiser(name)
            || !(own.starts_with("std.") || library.contains(own))
    };

    let mut functions = HashMap::new();
    let mut pending = Vec::new();
    for function in &module.functions {
        if is_root(&function.name) {
            pending.push(function.name.clone());
        }
        functions.insert(function.name.clone(), serde_json::to_value(function)?);
    }
    let layouts = (module.objects.iter())
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()?;
    let mut named = Named::default();
    named.read(&serde_json::to_value(&module.contracts)?);
    named.read(&serde_json::to_value(&module.closures)?);
    named.read(&serde_json::to_value(&module.project_globals)?);

    let library_classes: HashSet<&str> = (compiler_module().objects.iter())
        .map(|layout| layout.name.as_str())
        .collect();
    for (class, layout) in module.objects.iter().enumerate() {
        if !library_classes.contains(layout.name.as_str()) {
            named.classes.insert(class as u64);
        }
    }

    let mut kept = HashSet::new();
    let mut read_layouts = BTreeSet::new();
    loop {
        pending.extend(
            (named.words.iter())
                .filter(|it| functions.contains_key(*it))
                .cloned(),
        );
        let mut found = false;
        while let Some(name) = pending.pop() {
            if kept.insert(name.clone()) {
                named.read(&functions[&name]);
                found = true;
            }
        }
        for class in named.classes.clone() {
            if let Some(layout) = layouts.get(class as usize)
                && read_layouts.insert(class as usize)
            {
                named.read(layout);
                found = true;
            }
        }
        if !found {
            break;
        }
    }

    let nothing = (module.functions.iter())
        .map(|function| &function.name)
        .find(|name| zirk_ir::is_unreachable_method(name))
        .cloned();
    // Without the function that fills an empty place, every table stays whole.
    let Some(nothing) = nothing else {
        return Ok(());
    };
    module.functions.retain(|it| kept.contains(&it.name));
    let declared = compiler_declarations();
    (module.externs).retain(|it| named.words.contains(&it.name) || !declared.contains(it));
    for layout in &mut module.objects {
        let in_contracts = (layout.contracts.iter_mut())
            .flat_map(|table| table.methods.iter_mut().chain(&mut table.specializations));
        let in_abstracts = (layout.abstracts.iter_mut()).flat_map(|table| &mut table.methods);
        for symbol in (layout.methods.iter_mut())
            .chain(in_contracts)
            .chain(in_abstracts)
        {
            if functions.contains_key(symbol) && !kept.contains(symbol) {
                symbol.clone_from(&nothing);
            }
        }
    }
    Ok(())
}

/// The runtime functions that mean the same in every module, because no type of
/// theirs is a position in a list. Lowering declares them for every program,
/// and generated code uses some that the IR does not name.
fn compiler_declarations() -> Vec<zirk_ir::ExternFn> {
    fn names_a_list(ty: &serde_json::Value) -> bool {
        match ty {
            serde_json::Value::Number(_) => true,
            serde_json::Value::Array(items) => items.iter().any(names_a_list),
            serde_json::Value::Object(members) => members.values().any(names_a_list),
            _ => false,
        }
    }
    (compiler_module().externs.iter())
        .filter(|it| serde_json::to_value(it).is_ok_and(|it| !names_a_list(&it)))
        .cloned()
        .collect()
}

/// Declares again what [`leave_out_unused_library`] left out of a package.
pub(crate) fn declare_runtime(module: &mut Module) {
    let known: HashSet<String> = (module.externs.iter())
        .map(|external| external.name.clone())
        .collect();
    let missing = compiler_declarations().into_iter();
    (module.externs).extend(missing.filter(|it| !known.contains(&it.name)));
}

/// What a part of a module names: words, which include every symbol, and the
/// positions of classes. Reading more than there is only keeps more.
#[derive(Default)]
struct Named {
    words: HashSet<String>,
    classes: BTreeSet<u64>,
}

impl Named {
    fn read(&mut self, part: &serde_json::Value) {
        match part {
            serde_json::Value::String(word) => {
                self.words.insert(word.clone());
            }
            serde_json::Value::Array(items) => items.iter().for_each(|item| self.read(item)),
            serde_json::Value::Object(members) => {
                for (name, value) in members {
                    if name == "Object" || name.contains("class") {
                        let several = value.as_array().into_iter().flatten();
                        (self.classes)
                            .extend(several.chain([value]).filter_map(serde_json::Value::as_u64));
                    }
                    self.read(value);
                }
            }
            _ => {}
        }
    }
}

/// Every extern of a precompiled module must be a runtime symbol the compiler
/// declares or a link to a function of a package it depends on. Anything else
/// is native code. A consent check cannot be added to compiled IR with the
/// handlers around each call intact, so it is refused rather than run unchecked.
/// Raw memory operations are native code for the same reason.
pub(crate) fn refuse_native_code(
    package: &str,
    module: &Module,
    dependencies: &[&PortablePackageLink],
    declares_native_call: bool,
) -> Result<(), String> {
    let linked = linked_functions(dependencies);

    if let Some(native) = module.externs.iter().find(|external| {
        !zirk_ir::runtime_externs::is_runtime_extern(&external.name)
            && !linked.contains_key(&external.name)
    }) {
        return Err(if declares_native_call {
            format!(
                "package `{package}` cannot call native functions from a precompiled package yet (`{}`); depend on its sources instead",
                native.name
            )
        } else {
            format!(
                "package `{package}` uses native functions without requiring `native.call` (`{}`)",
                native.name
            )
        });
    }
    if let Some(function) = module
        .functions
        .iter()
        .find(|function| accesses_native_memory(module, function))
    {
        return Err(if declares_native_call {
            format!(
                "package `{package}` cannot use unsafe memory operations from a precompiled package yet (`{}`); depend on its sources instead",
                function.name
            )
        } else {
            format!(
                "package `{package}` uses unsafe memory operations without requiring `native.call` (`{}`)",
                function.name
            )
        });
    }
    // Links are compared once the dependencies' identities are known to match.
    if let Some(external) = module.externs.iter().find(|external| {
        let parameters = external.params.iter().copied();
        !linked.contains_key(&external.name)
            && !is_compiler_signature(
                module,
                external,
                &signature_key(module, parameters, external.return_type),
            )
    }) {
        return Err(wrong_signature(package, &external.name));
    }
    for function in &module.functions {
        check_call_arguments(package, module, function)?;
    }
    Ok(())
}

/// The symbol of every function `dependencies` offer to a link.
fn linked_functions<'a>(
    dependencies: &[&'a PortablePackageLink],
) -> HashMap<String, (&'a Module, &'a Function)> {
    dependencies
        .iter()
        .flat_map(|&other| {
            let prefix = crate::zpkg::portable_ir_function_name(&other.package, "");
            other
                .module
                .functions
                .iter()
                .filter(move |function| function.name.starts_with(&prefix))
                .map(move |function| (format!("zk_{}", function.name), (&other.module, function)))
        })
        .collect()
}

/// A link declares the signature of the dependency function it names.
pub(crate) fn check_links(
    package: &str,
    module: &Module,
    dependencies: &[&PortablePackageLink],
) -> Result<(), String> {
    let linked = linked_functions(dependencies);
    for external in &module.externs {
        let Some((other, function)) = linked.get(&external.name) else {
            continue;
        };
        let parameters = function
            .params
            .iter()
            .filter_map(|&slot| function.slot(slot).map(|slot| slot.ty));
        if signature_key(
            module,
            external.params.iter().copied(),
            external.return_type,
        ) != signature_key(other, parameters, function.return_type)
        {
            return Err(wrong_signature(package, &external.name));
        }
    }
    Ok(())
}

fn wrong_signature(package: &str, symbol: &str) -> String {
    format!("package `{package}` declares `{symbol}` with a signature that is not its own")
}

fn value_types(function: &Function) -> HashMap<ValueId, IrType> {
    function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| instruction.result.map(|id| (id, instruction.ty)))
        .collect()
}

fn check_call_arguments(package: &str, module: &Module, function: &Function) -> Result<(), String> {
    let types = value_types(function);
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        let InstKind::Call { callee, args } = &instruction.kind else {
            continue;
        };
        let expected: Vec<IrType> = match module.function(callee) {
            Some(target) => target
                .params
                .iter()
                .filter_map(|&slot| target.slot(slot).map(|slot| slot.ty))
                .collect(),
            // One symbol may be declared once per element type.
            None => match module
                .externs
                .iter()
                .filter(|external| &external.name == callee)
                .find(|external| passes(module, &types, args, &external.params))
                .or_else(|| module.externs.iter().find(|e| &e.name == callee))
            {
                Some(external) => external.params.clone(),
                None => continue, // The verifier reports a missing callee.
            },
        };
        if !passes(module, &types, args, &expected) {
            return Err(format!(
                "portable IR for `{package}` calls `{callee}` from `{}` with other types than it declares",
                function.name
            ));
        }
    }
    Ok(())
}

fn passes(
    module: &Module,
    types: &HashMap<ValueId, IrType>,
    arguments: &[Operand],
    parameters: &[IrType],
) -> bool {
    arguments.len() == parameters.len()
        && arguments
            .iter()
            .zip(parameters)
            .all(|(argument, &expected)| {
                types
                    .get(&argument.0)
                    .is_some_and(|&actual| widens(module, actual, expected, 0))
            })
}

/// Whether a value of `actual` is already a value of `expected`, as the class
/// layouts and signatures of `module` say.
fn widens(module: &Module, actual: IrType, expected: IrType, depth: u8) -> bool {
    if type_key(module, actual) == type_key(module, expected) {
        return true;
    }
    if depth > 16 {
        return false;
    }
    let widens = |actual, expected| widens(module, actual, expected, depth + 1);
    match (actual, expected) {
        // A `Char` is one grapheme held as a string.
        (IrType::Char, IrType::String) => true,
        (IrType::Nullable(actual), IrType::Nullable(expected)) => {
            widens(actual.inner(), expected.inner())
        }
        (actual, IrType::Nullable(expected)) => widens(actual, expected.inner()),
        (IrType::Object(actual), IrType::Object(expected)) => module
            .objects
            .get(actual as usize)
            .is_some_and(|layout| layout.ancestors.contains(&expected)),
        // Dispatch through a contract stops at an object that lacks it.
        (
            IrType::Object(_) | IrType::Contract(_) | IrType::ObjectAny,
            IrType::Contract(_) | IrType::ObjectAny,
        ) => true,
        (
            IrType::Closure(actual) | IrType::Callable(actual),
            IrType::Callable(expected) | IrType::Closure(expected),
        ) => {
            let layout = |id: u32| module.closures.get(id as usize);
            layout(actual)
                .zip(layout(expected))
                .is_some_and(|(actual, expected)| {
                    actual.params.len() == expected.params.len()
                        && expected
                            .params
                            .iter()
                            .zip(&actual.params)
                            .all(|(&from, &to)| widens(from, to))
                        && widens(actual.returns, expected.returns)
                })
        }
        _ => false,
    }
}

/// The declarations lowering gives every program, read from the module it
/// produces for an empty one.
fn compiler_module() -> &'static Module {
    static MODULE: OnceLock<Module> = OnceLock::new();
    MODULE.get_or_init(|| {
        let mut sources = zirk_diagnostics::SourceMap::new();
        let id = sources.add(zirk_diagnostics::SourceFile::new(
            "compiler-declarations.zrk",
            "fn main(): Void {}\n",
        ));
        let mut sink = zirk_diagnostics::DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(sources.file(id), &mut sink);
        let program = zirk_parser::parse(sources.file(id), &tokens, &mut sink);
        let checked = zirk_sema::check(&mut sources, &program, &mut sink);
        zirk_ir::lower(&program, &checked)
    })
}

fn is_compiler_signature(module: &Module, external: &zirk_ir::ExternFn, declared: &str) -> bool {
    let reference = compiler_module();
    if reference.externs.iter().any(|known| {
        known.name == external.name
            && signature_key(reference, known.params.iter().copied(), known.return_type) == declared
    }) {
        return true;
    }
    // The declarations lowering adds only when a program has the types they take.
    let element = |list: u32| module.list_types.get(list as usize).copied();
    match (external.name.as_str(), external.params.as_slice()) {
        ("zirk_rt_array_from_list", &[IrType::List(list), from, count, IrType::Boolean]) => {
            let word = IrType::Int(zirk_ir::IntWidth::U64);
            let IrType::Array(array) = external.return_type else {
                return false;
            };
            from == word
                && count == word
                && element(list)
                    .zip(module.array_types.get(array as usize).copied())
                    .is_some_and(|(left, right)| left == right)
        }
        ("zirk_str_byte_array", &[IrType::String]) => {
            matches!(external.return_type, IrType::Array(array)
                if module.array_types.get(array as usize) == Some(&IrType::Int(zirk_ir::IntWidth::U8)))
        }
        ("zirk_regex_split", &[IrType::Regex, IrType::String]) => {
            matches!(external.return_type, IrType::List(list) if element(list) == Some(IrType::String))
        }
        ("zirk_regex_find_all", &[IrType::Regex, IrType::String]) => {
            matches!(external.return_type, IrType::List(list)
                if element(list).is_some_and(|item| type_key(module, item) == "Object(RegexMatch)"))
        }
        _ => false,
    }
}

fn signature_key(
    module: &Module,
    parameters: impl Iterator<Item = IrType>,
    returns: IrType,
) -> String {
    spelled_signature(module, parameters, returns, &mut None)
}

fn spelled_signature(
    module: &Module,
    parameters: impl Iterator<Item = IrType>,
    returns: IrType,
    within: &mut Option<Vec<IrType>>,
) -> String {
    let parameters: Vec<String> = parameters.map(|ty| spelled(module, ty, within)).collect();
    format!(
        "({}) -> {}",
        parameters.join(", "),
        spelled(module, returns, within)
    )
}

/// A type written so that two modules, each with its own layout tables, agree
/// on it.
pub(crate) fn type_key(module: &Module, ty: IrType) -> String {
    spelled(module, ty, &mut None)
}

/// Like [`type_key`], with what each type that a module calls by a number of
/// its own holds: the instances of generic declarations, tuples and objects
/// without a class.
pub(crate) fn layout_key(module: &Module, ty: IrType) -> String {
    spelled(module, ty, &mut Some(Vec::new()))
}

/// The declaration that `name` is an instance of, as in `Option$5`.
pub(crate) fn instance_of(name: &str) -> Option<&str> {
    let end = name.trim_end_matches(|it: char| it.is_ascii_digit());
    (end.len() < name.len()).then(|| end.strip_suffix('$').or(end.strip_prefix('$')))?
}

/// What a type of a numbered name holds, or `None` for one of another kind.
/// `within` has the types that this one is part of.
fn spelled_layout(module: &Module, ty: IrType, within: &mut Option<Vec<IrType>>) -> Option<String> {
    let (kind, fields, rest) = match ty {
        IrType::Object(id) => {
            let layout = module.objects.get(id as usize)?;
            let methods = layout.methods.len().to_string();
            (instance_of(&layout.name)?, &layout.fields, methods)
        }
        IrType::Enum(id) => {
            let layout = module.enums.get(id as usize)?;
            let variants = format!("{:?}", layout.variants);
            (instance_of(&layout.name)?, &layout.fields, variants)
        }
        IrType::Value(id) => {
            let layout = module.values.get(id as usize)?;
            ("Value", &layout.fields, String::new())
        }
        _ => return None,
    };
    // A module that has another type of this name puts the package before it.
    let kind = zirk_ast::declared_name(kind);
    let outer = within.as_mut()?;
    if let Some(at) = outer.iter().rposition(|it| *it == ty) {
        // How far out it is: two that hold each other are not the same as one
        // that holds itself.
        return Some(format!("{kind} {} out", outer.len() - at));
    }
    outer.push(ty);
    let fields: Vec<String> = (fields.iter())
        .map(|field| format!("{}: {}", field.name, spelled(module, field.ty, within)))
        .collect();
    within.as_mut()?.pop();
    Some(format!("{kind}{{{}; {rest}}}", fields.join(", ")))
}

fn spelled(module: &Module, ty: IrType, within: &mut Option<Vec<IrType>>) -> String {
    if within.is_some()
        && let Some(layout) = spelled_layout(module, ty, within)
    {
        return layout;
    }
    let mut inner = |table: &[IrType], id: u32| {
        table
            .get(id as usize)
            .map_or_else(|| "?".to_owned(), |&item| spelled(module, item, within))
    };
    let name = |name: Option<&String>| name.map_or("?", String::as_str).to_owned();
    let declared = |origins: &[String], id: u32, name: Option<&String>| {
        name.map_or_else(
            || "?".to_owned(),
            |name| crate::program_types::written_name(origins.get(id as usize), name),
        )
    };
    match ty {
        IrType::Object(id) => format!(
            "Object({})",
            declared(
                &module.origins.objects,
                id,
                module.objects.get(id as usize).map(|o| &o.name)
            )
        ),
        IrType::Contract(id) => format!(
            "Contract({})",
            declared(
                &module.origins.contracts,
                id,
                module.contracts.get(id as usize).map(|c| &c.name)
            )
        ),
        IrType::Value(id) => format!(
            "Value({})",
            name(module.values.get(id as usize).map(|v| &v.name))
        ),
        IrType::Enum(id) => format!(
            "Enum({})",
            declared(
                &module.origins.enums,
                id,
                module.enums.get(id as usize).map(|e| &e.name)
            )
        ),
        IrType::Closure(id) | IrType::Callable(id) => match module.closures.get(id as usize) {
            Some(layout) => format!(
                "Fn{}{:?}",
                spelled_signature(
                    module,
                    layout.params.iter().copied(),
                    layout.returns,
                    within
                ),
                layout.variadic
            ),
            None => "Fn(?)".to_owned(),
        },
        IrType::Union(id) => match module.union_types.get(id as usize) {
            Some(layout) => {
                let alternatives: Vec<String> = layout
                    .alternatives
                    .iter()
                    .map(|&item| spelled(module, item, within))
                    .collect();
                format!("Union({})", alternatives.join(" | "))
            }
            None => "Union(?)".to_owned(),
        },
        IrType::Nullable(value) => format!("{}?", spelled(module, value.inner(), within)),
        IrType::Array(id) => format!("Array({})", inner(&module.array_types, id)),
        IrType::List(id) => format!("List({})", inner(&module.list_types, id)),
        IrType::Set(id) => format!("Set({})", inner(&module.set_types, id)),
        IrType::Map(id) => match module.map_types.get(id as usize) {
            Some(&(key, value)) => {
                format!(
                    "Map({}, {})",
                    spelled(module, key, within),
                    spelled(module, value, within)
                )
            }
            None => "Map(?)".to_owned(),
        },
        IrType::Channel(id) => format!("Channel({})", inner(&module.channel_types, id)),
        IrType::Mutex(id) => format!("Mutex({})", inner(&module.mutex_types, id)),
        IrType::Weak(id) => format!("Weak({})", inner(&module.weak_types, id)),
        IrType::Pin(id) => format!("Pin({})", inner(&module.pin_types, id)),
        IrType::Dependent(id) => format!("Dependent({})", inner(&module.dependent_types, id)),
        IrType::Pointer(id) => format!("Pointer({})", inner(&module.pointer_types, id)),
        IrType::NativeSlice(id) => {
            format!("NativeSlice({})", inner(&module.native_slice_types, id))
        }
        IrType::NativeSliceMut(id) => {
            format!(
                "NativeSliceMut({})",
                inner(&module.native_slice_mut_types, id)
            )
        }
        IrType::BorrowedView { mutex_type, .. } => {
            format!("View({})", inner(&module.mutex_types, mutex_type))
        }
        IrType::Void
        | IrType::Never
        | IrType::Int(_)
        | IrType::Float(_)
        | IrType::Decimal
        | IrType::Boolean
        | IrType::String
        | IrType::Regex
        | IrType::Char
        | IrType::Job
        | IrType::Atomic(_)
        | IrType::ObjectAny
        | IrType::Dynamic
        | IrType::JournalHandle
        | IrType::Range => format!("{ty:?}"),
    }
}

/// Whether a value of `ty` is, or holds, a raw pointer or a view of raw memory.
fn holds_pointer(module: &Module, ty: IrType, seen: &mut HashSet<IrType>) -> bool {
    if !seen.insert(ty) {
        return false;
    }
    let of = |table: &[IrType], id: u32| table.get(id as usize).copied().into_iter().collect();
    let held: Vec<IrType> = match ty {
        IrType::Pointer(_) | IrType::NativeSlice(_) | IrType::NativeSliceMut(_) => return true,
        IrType::Object(id) => module
            .objects
            .get(id as usize)
            .map(|layout| layout.fields.iter().map(|field| field.ty).collect())
            .unwrap_or_default(),
        IrType::Value(id) => module
            .values
            .get(id as usize)
            .map(|layout| layout.fields.iter().map(|field| field.ty).collect())
            .unwrap_or_default(),
        IrType::Enum(id) => module
            .enums
            .get(id as usize)
            .map(|layout| layout.fields.iter().map(|field| field.ty).collect())
            .unwrap_or_default(),
        IrType::Closure(id) | IrType::Callable(id) => module
            .closures
            .get(id as usize)
            .map(|layout| {
                let mut types = layout.captures.clone();
                types.extend(&layout.params);
                types.push(layout.returns);
                types
            })
            .unwrap_or_default(),
        IrType::Union(id) => module
            .union_types
            .get(id as usize)
            .map(|layout| layout.alternatives.clone())
            .unwrap_or_default(),
        IrType::Nullable(value) => vec![value.inner()],
        IrType::Array(id) => of(&module.array_types, id),
        IrType::List(id) => of(&module.list_types, id),
        IrType::Set(id) => of(&module.set_types, id),
        IrType::Map(id) => module
            .map_types
            .get(id as usize)
            .map(|&(key, value)| vec![key, value])
            .unwrap_or_default(),
        IrType::Channel(id) => of(&module.channel_types, id),
        IrType::Mutex(id) => of(&module.mutex_types, id),
        IrType::Weak(id) => of(&module.weak_types, id),
        IrType::Pin(id) => of(&module.pin_types, id),
        IrType::Dependent(id) => of(&module.dependent_types, id),
        IrType::BorrowedView { mutex_type, .. } => of(&module.mutex_types, mutex_type),
        IrType::Void
        | IrType::Never
        | IrType::Int(_)
        | IrType::Float(_)
        | IrType::Decimal
        | IrType::Boolean
        | IrType::String
        | IrType::Regex
        | IrType::Char
        | IrType::Job
        | IrType::Atomic(_)
        | IrType::Contract(_)
        | IrType::ObjectAny
        | IrType::Dynamic
        | IrType::JournalHandle
        | IrType::Range => Vec::new(),
    };
    held.into_iter().any(|ty| holds_pointer(module, ty, seen))
}

/// Whether `function` forms, moves, or follows a raw pointer, or holds one.
fn accesses_native_memory(module: &Module, function: &Function) -> bool {
    let mut types: BTreeSet<String> = BTreeSet::new();
    let mut holds = |ty: IrType| {
        types.insert(format!("{ty:?}")) && holds_pointer(module, ty, &mut HashSet::new())
    };
    holds(function.return_type)
        || function.slots.iter().any(|slot| holds(slot.ty))
        || function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| {
                holds(instruction.ty) || is_native_memory_operation(&instruction.kind)
            })
}

/// Every instruction is named, so a new one has to be placed on one side.
fn is_native_memory_operation(kind: &InstKind) -> bool {
    match kind {
        InstKind::WordCast(..)
        | InstKind::PointerFromSlot(..)
        | InstKind::PointerFromField { .. }
        | InstKind::PointerRead(..)
        | InstKind::PointerWrite { .. }
        | InstKind::PointerOffset { .. }
        | InstKind::PointerOffsetBytes { .. }
        | InstKind::PointerCast(..)
        | InstKind::PointerIsNull(..)
        | InstKind::NativeSliceValidate { .. }
        | InstKind::NativeSliceValue { .. }
        | InstKind::NativeSliceLength(..)
        | InstKind::NativeSliceLoad { .. }
        | InstKind::NativeSliceStore { .. }
        // Unchecked: only the compiler's own proof may write them.
        | InstKind::ArrayLoadInBounds { .. }
        | InstKind::ScanBlock { .. }
        | InstKind::ScanSelect { .. }
        | InstKind::ArrayPrefetch { .. }
        | InstKind::ArrayStoreInBounds { .. } => true,
        InstKind::NetworkOperation { .. }
        | InstKind::HttpServerApplyLimits { .. }
        | InstKind::ProjectGlobalInit { .. }
        | InstKind::ProjectGlobalGet { .. }
        | InstKind::ProjectGlobalSet { .. }
        | InstKind::ProjectGlobalWatchSubscribe { .. }
        | InstKind::ProjectGlobalWatchNext { .. }
        | InstKind::ProjectGlobalWatchClose { .. }
        | InstKind::MutexAcquire { .. }
        | InstKind::MutexRelease { .. }
        | InstKind::BorrowViewStart { .. }
        | InstKind::BorrowViewEnd { .. }
        | InstKind::BorrowViewLoad { .. }
        | InstKind::BorrowViewStore { .. }
        | InstKind::BorrowViewFieldLoad { .. }
        | InstKind::BorrowViewFieldStore { .. }
        | InstKind::MutexWithCall { .. }
        | InstKind::OnceInit { .. }
        | InstKind::SyncGate { .. }
        | InstKind::MutexNew { .. }
        | InstKind::SafepointPoll
        | InstKind::ConstInt(..)
        | InstKind::ConstBool(..)
        | InstKind::AtomicNew { .. }
        | InstKind::AtomicLoad { .. }
        | InstKind::AtomicStore { .. }
        | InstKind::AtomicExchange { .. }
        | InstKind::AtomicFetchAdd { .. }
        | InstKind::AtomicFetchSub { .. }
        | InstKind::AtomicCompareExchange { .. }
        | InstKind::ConstString(..)
        | InstKind::ConstChar(..)
        | InstKind::FatalError(..)
        | InstKind::Throw(..)
        | InstKind::SetSuppressed { .. }
        | InstKind::StackTrace(..)
        | InstKind::Suppressed(..)
        | InstKind::HasPendingException
        | InstKind::IsCancelled
        | InstKind::StackExhausted
        | InstKind::CancelShieldEnter
        | InstKind::CancelShieldExit
        | InstKind::TakePendingException
        | InstKind::StringGraphemeOffset { .. }
        | InstKind::GraphemeLenAt { .. }
        | InstKind::GraphemeSlice { .. }
        | InstKind::Load(..)
        | InstKind::Store(..)
        | InstKind::Alloc(..)
        | InstKind::BuildValue { .. }
        | InstKind::BuildEnum { .. }
        | InstKind::UnionInject { .. }
        | InstKind::UnionTag(..)
        | InstKind::UnionProject { .. }
        | InstKind::Discriminant(..)
        | InstKind::CheckedCast { .. }
        | InstKind::Undefined
        | InstKind::Keep(..)
        | InstKind::IsInstance { .. }
        | InstKind::ClassIndex { .. }
        | InstKind::Retype(..)
        | InstKind::IntCast(..)
        | InstKind::ConstFloat(..)
        | InstKind::FloatCast(..)
        | InstKind::IntToFloat(..)
        | InstKind::FloatToInt(..)
        | InstKind::ConstDecimal(..)
        | InstKind::IntToDecimal(..)
        | InstKind::DecimalToInt(..)
        | InstKind::DecimalToFloat(..)
        | InstKind::FloatToDecimal(..)
        | InstKind::Concat { .. }
        | InstKind::ConcatParts(_)
        | InstKind::Repeat { .. }
        | InstKind::CallContract { .. }
        | InstKind::CallVirtual { .. }
        | InstKind::LoadField { .. }
        | InstKind::StoreField { .. }
        | InstKind::ObjectNew
        | InstKind::ObjectSeal { .. }
        | InstKind::DynamicObjectUnbox { .. }
        | InstKind::ObjectConform { .. }
        | InstKind::DynamicPack { .. }
        | InstKind::DynamicIsType { .. }
        | InstKind::DynamicUnbox { .. }
        | InstKind::ObjectSet { .. }
        | InstKind::ObjectGet { .. }
        | InstKind::ObjectMerge { .. }
        | InstKind::ObjectRest { .. }
        | InstKind::JsonStringifyDynamic { .. }
        | InstKind::JsonStringifyDynamicPretty { .. }
        | InstKind::JsonCanonicalizeDynamic { .. }
        | InstKind::JsonStringifyDynamicWithLimits { .. }
        | InstKind::JsonNullDynamic
        | InstKind::JsonParseDynamic { .. }
        | InstKind::Json5ParseDynamic { .. }
        | InstKind::JsonParseDynamicWithLimits { .. }
        | InstKind::JsonStreamReaderCreate { .. }
        | InstKind::JsonStreamReaderPush { .. }
        | InstKind::JsonStreamReaderPushBytes { .. }
        | InstKind::JsonStreamReaderFinish { .. }
        | InstKind::JsonStreamReaderCancel { .. }
        | InstKind::JsonStreamWriterCreate { .. }
        | InstKind::JsonStreamWriterNextStatus { .. }
        | InstKind::JsonStreamWriterTake { .. }
        | InstKind::JsonStreamWriterCancel { .. }
        | InstKind::JsonPointerDynamic { .. }
        | InstKind::JsonPointerErrorKind { .. }
        | InstKind::JsonPathDynamic { .. }
        | InstKind::JsonPathErrorKind { .. }
        | InstKind::JsonTape { .. }
        | InstKind::JsonSchemaValidateDynamic { .. }
        | InstKind::Unary { .. }
        | InstKind::Binary { .. }
        | InstKind::CheckedArithmetic { .. }
        | InstKind::Call { .. }
        | InstKind::ToString(..)
        | InstKind::Float128Format { .. }
        | InstKind::Println(..)
        | InstKind::Print(..)
        | InstKind::PrintlnStderr(..)
        | InstKind::PrintStderr(..)
        | InstKind::FlushStdout { .. }
        | InstKind::FlushStderr { .. }
        | InstKind::StdinReadLineResult { .. }
        | InstKind::StdinReadChar { .. }
        | InstKind::StdinReadBytes { .. }
        | InstKind::StdinReadExact { .. }
        | InstKind::EnvironmentGet { .. }
        | InstKind::EnvironmentContains { .. }
        | InstKind::EnvironmentListNames { .. }
        | InstKind::FilesystemCall { .. }
        | InstKind::StreamCall { .. }
        | InstKind::NetworkTcpConnect { .. }
        | InstKind::NetworkDnsResolve { .. }
        | InstKind::NetworkInterfacesSnapshot { .. }
        | InstKind::NetworkIpAddressParse { .. }
        | InstKind::NetworkTcpOriginNormalize { .. }
        | InstKind::NetworkTlsConnect { .. }
        | InstKind::NetworkTlsConnectWithRoots { .. }
        | InstKind::NetworkTlsConnectWithAlpn { .. }
        | InstKind::NetworkTlsConnectWithClientIdentity { .. }
        | InstKind::NetworkTlsUpgradeTcp { .. }
        | InstKind::NetworkTlsListen { .. }
        | InstKind::NetworkTlsListenWithClientAuth { .. }
        | InstKind::NetworkTlsAccept { .. }
        | InstKind::NetworkTlsCloseListener { .. }
        | InstKind::NetworkTlsListenerIsClosed { .. }
        | InstKind::NetworkTlsRead { .. }
        | InstKind::NetworkTlsWriteAll { .. }
        | InstKind::NetworkTlsShutdown { .. }
        | InstKind::NetworkTlsClose { .. }
        | InstKind::NetworkTlsIsClosed { .. }
        | InstKind::NetworkTlsPeerAddress { .. }
        | InstKind::NetworkTlsNegotiatedAlpn { .. }
        | InstKind::NetworkTlsPeerCertificateSha256 { .. }
        | InstKind::NetworkTcpRead { .. }
        | InstKind::NetworkTcpWrite { .. }
        | InstKind::NetworkTcpWriteAll { .. }
        | InstKind::NetworkTcpShutdown { .. }
        | InstKind::NetworkTcpClose { .. }
        | InstKind::NetworkTcpIsClosed { .. }
        | InstKind::NetworkTcpPeerAddress { .. }
        | InstKind::NetworkTcpListen { .. }
        | InstKind::NetworkTcpAccept { .. }
        | InstKind::NetworkTcpCloseListener { .. }
        | InstKind::NetworkTcpListenerIsClosed { .. }
        | InstKind::NetworkUdpConnect { .. }
        | InstKind::NetworkUdpBind { .. }
        | InstKind::NetworkUdpSend { .. }
        | InstKind::NetworkUdpSendTo { .. }
        | InstKind::NetworkUdpSendBroadcast { .. }
        | InstKind::NetworkUdpSendMulticast { .. }
        | InstKind::NetworkUdpJoinMulticast { .. }
        | InstKind::NetworkUdpLeaveMulticast { .. }
        | InstKind::NetworkUdpReceive { .. }
        | InstKind::NetworkUdpClose { .. }
        | InstKind::NetworkUdpLocalAddress { .. }
        | InstKind::NetworkUdpIsClosed { .. }
        | InstKind::NetworkLocalConnect { .. }
        | InstKind::NetworkLocalBind { .. }
        | InstKind::NetworkLocalAccept { .. }
        | InstKind::NetworkLocalRead { .. }
        | InstKind::NetworkLocalWrite { .. }
        | InstKind::NetworkLocalShutdown { .. }
        | InstKind::NetworkLocalClose { .. }
        | InstKind::NetworkLocalIsClosed { .. }
        | InstKind::HttpGet { .. }
        | InstKind::HttpRequest { .. }
        | InstKind::HttpClientCreate { .. }
        | InstKind::HttpClientCreateWithOptions { .. }
        | InstKind::HttpClientCreateWithTrustRoots { .. }
        | InstKind::HttpClientCreateWithProxy { .. }
        | InstKind::HttpClientCreateWithProxyAndTrustRoots { .. }
        | InstKind::HttpClientRequest { .. }
        | InstKind::HttpClientRequestStream { .. }
        | InstKind::HttpClientAction { .. }
        | InstKind::HttpWebSocketConnect { .. }
        | InstKind::HttpWebSocketConnectWithTrustRoots { .. }
        | InstKind::HttpWebSocketSend { .. }
        | InstKind::HttpWebSocketReceive { .. }
        | InstKind::HttpWebSocketClose { .. }
        | InstKind::HttpWebSocketCloseWith { .. }
        | InstKind::HttpRequestSecret { .. }
        | InstKind::HttpHead { .. }
        | InstKind::HttpQuery { .. }
        | InstKind::HttpQueryWithContentType { .. }
        | InstKind::HttpPost { .. }
        | InstKind::HttpPostJson { .. }
        | InstKind::HttpPostBytes { .. }
        | InstKind::HttpGetStream { .. }
        | InstKind::HttpResponseToStream { .. }
        | InstKind::HttpRequestStream { .. }
        | InstKind::HttpRegisterServerResponseProducer { .. }
        | InstKind::HttpResponseReadChunk { .. }
        | InstKind::HttpResponseReadAll { .. }
        | InstKind::HttpResponseReadSseEvent { .. }
        | InstKind::HttpResponseSseHeartbeatCount { .. }
        | InstKind::HttpResponseStreamClose { .. }
        | InstKind::HttpUrlNormalize { .. }
        | InstKind::HttpValueOperation { .. }
        | InstKind::HttpUrlResolve { .. }
        | InstKind::HttpResponseText { .. }
        | InstKind::HttpResponseHeaderValues { .. }
        | InstKind::HttpRouteMatch { .. }
        | InstKind::HttpFormParse { .. }
        | InstKind::HttpMultipartParse { .. }
        | InstKind::HttpServerControlCreate
        | InstKind::HttpServerControlRequestShutdown { .. }
        | InstKind::HttpServerServeOnce { .. }
        | InstKind::HttpServerServeListener { .. }
        | InstKind::HttpServerServeHttp3 { .. }
        | InstKind::HttpServerWebSocketServeOnce { .. }
        | InstKind::HttpServerWebSocketServeHttp3Once { .. }
        | InstKind::NullValue(..)
        | InstKind::Wrap { .. }
        | InstKind::IsNull(..)
        | InstKind::Unwrap(..)
        | InstKind::MakeClosure { .. }
        | InstKind::CallClosure { .. }
        | InstKind::MakeCallable { .. }
        | InstKind::CallCallable { .. }
        | InstKind::ThreadRun { .. }
        | InstKind::ScopeEnter
        | InstKind::ScopeEnterCollectAll
        | InstKind::ScopeExit { .. }
        | InstKind::ScopeExitCollectAll { .. }
        | InstKind::ScopeCancel { .. }
        | InstKind::JobDiscard { .. }
        | InstKind::OfferPendingException
        | InstKind::ScopeOutcomeWaitTake { .. }
        | InstKind::BranchStart { .. }
        | InstKind::BackgroundStart { .. }
        | InstKind::ServiceStart { .. }
        | InstKind::ServiceReady { .. }
        | InstKind::ParallelForStart { .. }
        | InstKind::JobWait { .. }
        | InstKind::BranchJoin { .. }
        | InstKind::ScopeAbandon { .. }
        | InstKind::JobWaitAny { .. }
        | InstKind::JobWaitAnyWithTimer { .. }
        | InstKind::JobOutcomeWaitTake { .. }
        | InstKind::JobOutcomeTake { .. }
        | InstKind::JobResultLoad { .. }
        | InstKind::JobDone { .. }
        | InstKind::JobCancel { .. }
        | InstKind::JobCancelWithCleanupFailure { .. }
        | InstKind::TimerSleep { .. }
        | InstKind::AppSetShutdownGrace { .. }
        | InstKind::AppSetBackgroundError { .. }
        | InstKind::ChannelNew { .. }
        | InstKind::ChannelSend { .. }
        | InstKind::ChannelRecv { .. }
        | InstKind::ChannelTrySend { .. }
        | InstKind::ChannelTryRecv { .. }
        | InstKind::ChannelClose { .. }
        | InstKind::ChannelLength(..)
        | InstKind::ChannelIsClosed(..)
        | InstKind::ChannelCapacity(..)
        | InstKind::ChannelDrain { .. }
        | InstKind::WeakFrom(..)
        | InstKind::WeakUpgrade(..)
        | InstKind::WeakIsAlive(..)
        | InstKind::Clone(..)
        | InstKind::JournalBegin
        | InstKind::JournalRecordSlot { .. }
        | InstKind::JournalRecordField { .. }
        | InstKind::JournalCommit { .. }
        | InstKind::JournalRollback { .. }
        | InstKind::ArrayLength(..)
        | InstKind::ListLength(..)
        | InstKind::DequeLength(..)
        | InstKind::DequeIsEmpty(..)
        | InstKind::DequeVersion(..)
        | InstKind::ListVersion(..)
        | InstKind::SetVersion(..)
        | InstKind::ArrayNew { .. }
        | InstKind::ListNew { .. }
        | InstKind::DequeNew { .. }
        | InstKind::DequePushFront { .. }
        | InstKind::DequePushBack { .. }
        | InstKind::DequeFront(..)
        | InstKind::DequeBack(..)
        | InstKind::DequePopFront(..)
        | InstKind::DequePopBack(..)
        | InstKind::DequeClear(..)
        | InstKind::PriorityQueueNew { .. }
        | InstKind::PriorityQueueEnqueue { .. }
        | InstKind::PriorityQueuePeek(..)
        | InstKind::PriorityQueueDequeue(..)
        | InstKind::PriorityQueueLength(..)
        | InstKind::PriorityQueueIsEmpty(..)
        | InstKind::PriorityQueueVersion(..)
        | InstKind::MapNew { .. }
        | InstKind::SetNew { .. }
        | InstKind::ArrayListLoad { .. }
        | InstKind::IndexOutside { .. }
        | InstKind::ArrayListStore { .. }
        | InstKind::ListAdd { .. }
        | InstKind::ListInsert { .. }
        | InstKind::ListRemove { .. }
        | InstKind::ListRemoveValue { .. }
        | InstKind::ArrayClone { .. }
        | InstKind::ListClone { .. }
        | InstKind::MapLength(..)
        | InstKind::MapVersion(..)
        | InstKind::MapKeys(..)
        | InstKind::MapSortedKeys(..)
        | InstKind::MapValues(..)
        | InstKind::MapEntries(..)
        | InstKind::MapIsEmpty(..)
        | InstKind::MapSet { .. }
        | InstKind::MapContainsKey { .. }
        | InstKind::MapGet { .. }
        | InstKind::MapFind { .. }
        | InstKind::MapRemove { .. }
        | InstKind::MapClear(..)
        | InstKind::SetLength(..)
        | InstKind::SetValues(..)
        | InstKind::SetSortedElements(..)
        | InstKind::SetIsEmpty(..)
        | InstKind::SetAdd { .. }
        | InstKind::SetContains { .. }
        | InstKind::SetRemove { .. }
        | InstKind::SetClear(..)
        | InstKind::SetOperation { .. }
        | InstKind::ArraySlice { .. }
        | InstKind::SliceAssign { .. }
        | InstKind::ResourceTransfer { .. }
        | InstKind::DependentFrom { .. }
        | InstKind::PinObject { .. }
        | InstKind::UnpinObject { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zirk_diagnostics::Span;
    use zirk_ir::{
        Block, BlockId, ExternFn, Instruction, IntWidth, ObjectField, ObjectLayout, Slot, SlotId,
    };

    const WORD: IrType = IrType::Int(IntWidth::I64);

    fn value(result: u32, ty: IrType, kind: InstKind) -> Instruction {
        Instruction {
            result: Some(ValueId(result)),
            kind,
            ty,
            span: Span::new(0, 0),
        }
    }

    /// A module built by hand: one function with the given slots and body.
    fn module(slots: &[IrType], instructions: Vec<Instruction>) -> Module {
        Module {
            functions: vec![Function {
                name: "acme$run".into(),
                params: Vec::new(),
                return_type: IrType::Void,
                slots: slots
                    .iter()
                    .map(|&ty| Slot {
                        name: "value".into(),
                        ty,
                        span: Span::new(0, 0),
                    })
                    .collect(),
                blocks: vec![Block {
                    id: BlockId(0),
                    instructions,
                    terminator: None,
                }],
                entry: BlockId(0),
                span: Span::new(0, 0),
                gc_roots: Vec::new(),
            }],
            ..Module::default()
        }
    }

    fn refusal(module: &Module) -> String {
        refuse_native_code("acme", module, &[], false).expect_err("the module is refused")
    }

    fn declaring(name: &str, params: Vec<IrType>, return_type: IrType) -> Module {
        Module {
            externs: vec![ExternFn {
                name: name.into(),
                params,
                return_type,
            }],
            ..Module::default()
        }
    }

    #[test]
    fn a_native_slice_load_or_store_alone_is_refused() {
        let slice = Operand(ValueId(0));
        for kind in [
            InstKind::NativeSliceLoad {
                receiver: slice,
                index: slice,
            },
            InstKind::NativeSliceStore {
                receiver: slice,
                index: slice,
                value: slice,
            },
        ] {
            let module = module(&[], vec![value(1, IrType::Void, kind)]);
            assert!(refusal(&module).contains("unsafe memory operations"));
        }
    }

    #[test]
    fn an_unchecked_array_access_is_refused() {
        let array = Operand(ValueId(0));
        for kind in [
            InstKind::ArrayLoadInBounds {
                receiver: array,
                index: array,
            },
            InstKind::ArrayStoreInBounds {
                receiver: array,
                index: array,
                value: array,
            },
            InstKind::ArrayPrefetch {
                receiver: array,
                index: array,
            },
        ] {
            let module = module(&[], vec![value(1, IrType::Void, kind)]);
            assert!(refusal(&module).contains("unsafe memory operations"));
        }
    }

    #[test]
    fn a_word_cannot_become_another_value() {
        let module = module(
            &[],
            vec![value(
                1,
                IrType::String,
                InstKind::WordCast(Operand(ValueId(0))),
            )],
        );
        assert!(refusal(&module).contains("unsafe memory operations"));
    }

    #[test]
    fn a_pointer_type_is_refused_at_any_depth() {
        for ty in [
            IrType::Pointer(0),
            IrType::NativeSlice(0),
            IrType::NativeSliceMut(0),
        ] {
            let mut direct = module(&[ty], Vec::new());
            assert!(refusal(&direct).contains("unsafe memory operations"));

            direct.functions[0].slots[0].ty = IrType::List(0);
            direct.list_types = vec![IrType::Object(0)];
            direct.objects = vec![ObjectLayout {
                name: "Holder".into(),
                fields: vec![ObjectField {
                    name: "held".into(),
                    ty,
                    unlisted: false,
                    json_name: None,
                }],
                contracts: Vec::new(),
                methods: Vec::new(),
                ancestors: Vec::new(),
                abstracts: Vec::new(),
            }];
            assert!(refusal(&direct).contains("unsafe memory operations"));
        }
    }

    #[test]
    fn a_runtime_symbol_keeps_the_compilers_signature() {
        let right = declaring("zirk_str_trim", vec![IrType::String], IrType::String);
        refuse_native_code("acme", &right, &[], false).unwrap();
        for (params, returns) in [
            (vec![WORD], IrType::String),
            (vec![IrType::String], WORD),
            (vec![IrType::String, WORD], IrType::String),
        ] {
            let wrong = declaring("zirk_str_trim", params, returns);
            assert!(refusal(&wrong).contains("signature"));
        }
    }

    #[test]
    fn a_runtime_symbol_lowering_never_declares_is_refused() {
        let module = declaring("zirk_rt_atomic_load", vec![WORD], WORD);
        assert!(refusal(&module).contains("signature"));
    }

    #[test]
    fn a_link_to_a_dependency_keeps_the_dependencys_signature() {
        let mut dependency = module(&[IrType::String], Vec::new());
        dependency.functions[0].name = crate::zpkg::portable_ir_function_name("beta", "run");
        dependency.functions[0].params = vec![SlotId(0)];
        let symbol = format!("zk_{}", dependency.functions[0].name);
        let link = PortablePackageLink::for_test("beta", dependency);
        let right = declaring(&symbol, vec![IrType::String], IrType::Void);
        refuse_native_code("acme", &right, &[&link], false).unwrap();
        check_links("acme", &right, &[&link]).unwrap();
        let wrong = declaring(&symbol, vec![WORD], IrType::Void);
        let refused = check_links("acme", &wrong, &[&link]).unwrap_err();
        assert!(refused.contains("signature"), "{refused}");
    }

    #[test]
    fn a_call_passes_the_types_its_target_declares() {
        let mut caller = module(
            &[],
            vec![
                value(0, WORD, InstKind::ConstInt(1)),
                value(
                    1,
                    IrType::Void,
                    InstKind::Call {
                        callee: "acme$print".into(),
                        args: vec![Operand(ValueId(0))],
                    },
                ),
            ],
        );
        let mut target = module(&[IrType::String], Vec::new()).functions.remove(0);
        target.name = "acme$print".into();
        target.params = vec![SlotId(0)];
        caller.functions.push(target);
        assert!(refusal(&caller).contains("other types"));
    }

    #[test]
    fn a_call_passes_a_subclass_where_its_base_is_declared() {
        let layout = |name: &str, ancestors: Vec<u32>| ObjectLayout {
            name: name.into(),
            fields: Vec::new(),
            contracts: Vec::new(),
            methods: Vec::new(),
            ancestors,
            abstracts: Vec::new(),
        };
        for (argument, parameter, accepted) in [(1, 0, true), (0, 1, false)] {
            let mut caller = module(
                &[],
                vec![
                    value(0, IrType::Object(argument), InstKind::ObjectNew),
                    value(
                        1,
                        IrType::Void,
                        InstKind::Call {
                            callee: "acme$take".into(),
                            args: vec![Operand(ValueId(0))],
                        },
                    ),
                ],
            );
            let mut target = module(&[IrType::Object(parameter)], Vec::new())
                .functions
                .remove(0);
            target.name = "acme$take".into();
            target.params = vec![SlotId(0)];
            caller.functions.push(target);
            caller.objects = vec![layout("Base", vec![0]), layout("Child", vec![1, 0])];
            assert_eq!(
                refuse_native_code("acme", &caller, &[], false).is_ok(),
                accepted
            );
        }
    }

    #[test]
    fn every_managed_slot_is_a_collector_root() {
        let mut module = module(&[IrType::String, WORD, IrType::List(0)], Vec::new());
        module.list_types = vec![WORD];
        recompute_roots(&mut module);
        assert_eq!(module.functions[0].gc_roots, [SlotId(0), SlotId(2)]);
    }

    #[test]
    fn a_change_of_class_is_checked_at_run_time() {
        let operand = Operand(ValueId(0));
        let mut module = module(
            &[],
            vec![
                value(0, IrType::Object(0), InstKind::ObjectNew),
                value(1, IrType::Object(1), InstKind::Retype(operand)),
                value(2, IrType::Object(0), InstKind::Retype(operand)),
            ],
        );
        check_conversions(&mut module);
        let kinds: Vec<_> = module.functions[0].blocks[0]
            .instructions
            .iter()
            .map(|instruction| &instruction.kind)
            .collect();
        assert!(matches!(
            kinds[1],
            InstKind::CheckedCast {
                target_class: 1,
                ..
            }
        ));
        assert!(matches!(kinds[2], InstKind::Retype(_)));
    }
}
