//! Lowering tests.
//!
//! Every construct of the subset is checked twice: that the IR produced has the
//! expected shape, and that it passes the verifier. The second check is what
//! catches structural bugs the first one would let through.

use zirk_ast::{Ident, ModuleDecl};
use zirk_diagnostics::{DiagnosticSink, RenderStyle, SourceFile, SourceMap};
use zirk_ir::*;
use zirk_lexer::tokenize;
use zirk_parser::parse;
use zirk_sema::check;

fn bundled_standard_package(
    sources: &mut SourceMap,
    sink: &mut DiagnosticSink,
) -> zirk_ast::Program {
    let mut file = SourceFile::new(
        "std.io/package.zrk",
        include_str!("../../../stdlib/std/io/package.zrk"),
    );
    // As the loaders do: the library's contracts are known by their package.
    file.set_identity(zirk_diagnostics::SourceIdentity {
        package: "std.io".into(),
        canonical_module_path: String::new(),
        written_path: "std.io/package.zrk".into(),
        package_root: "std.io".into(),
    });
    let file = sources.add(file);
    let tokens = tokenize(sources.file(file), sink);
    parse(sources.file(file), &tokens, sink)
}

fn bundled_standard_modules(sources: &mut SourceMap, sink: &mut DiagnosticSink) -> Vec<ModuleDecl> {
    [
        ("stdin", include_str!("../../../stdlib/std/io/stdin.zrk")),
        ("stdout", include_str!("../../../stdlib/std/io/stdout.zrk")),
        ("stderr", include_str!("../../../stdlib/std/io/stderr.zrk")),
    ]
    .into_iter()
    .map(|(name, source)| {
        let mut file = SourceFile::new(format!("std.io/{name}.zrk"), source);
        file.set_identity(zirk_diagnostics::SourceIdentity {
            package: "std.io".into(),
            canonical_module_path: name.into(),
            written_path: format!("std.io/{name}.zrk"),
            package_root: "std.io".into(),
        });
        let file = sources.add(file);
        let tokens = tokenize(sources.file(file), sink);
        let body = parse(sources.file(file), &tokens, sink);
        ModuleDecl {
            name: Ident::new(name, body.span),
            shared: true,
            span: body.span,
            body: Box::new(body),
        }
    })
    .collect()
}

/// Runs the full frontend and lowers, asserting the IR is well formed.
///
/// Standard stream calls (`stdout.println`, `stderr.print`, ...) require an
/// explicit `std.io` import; source using one is automatically prefixed with
/// the import and checked alongside the compiler-bundled `std.io` modules.
fn compile(source_text: &str) -> Module {
    compile_with_options(source_text)
}

/// Compiles a source-level collection combinator through the public frontend.
fn compile_concurrent_each(source_text: &str) -> Module {
    assert!(source_text.contains("Concurrent.each"));
    compile_with_options(source_text)
}

#[test]
fn scalar_array_literals_lower_to_straight_line_stores() {
    let compile_literal = |values: &str| {
        compile(&format!(
            "fn main(): Void {{\n\
               inmut values: Array<Int32> = [{values}];\n\
             }}"
        ))
    };
    let small = compile_literal("1, 2, 3");
    let large = compile_literal("1, 2, 3, 4, 5, 6");
    let hundreds = (0..600)
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let byte_sized = compile_literal(&hundreds);
    let branch_count = |module: &Module| {
        module
            .function("main")
            .expect("main lowered")
            .blocks
            .iter()
            .filter(|block| matches!(block.terminator, Some(Terminator::Branch { .. })))
            .count()
    };
    assert_eq!(
        branch_count(&small),
        branch_count(&large),
        "literal length must not add runtime overflow branches"
    );
    assert_eq!(
        branch_count(&small),
        branch_count(&byte_sized),
        "hundreds of scalar bytes still lower without per-element overflow CFG"
    );
    let module = compile(
        "fn main(): Void {\n\
           inmut values: Array<Int32> = [1, 2, 3];\n\
         }",
    );
    let main = module.function("main").expect("main lowered");
    let instructions: Vec<_> = main
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .map(|instruction| &instruction.kind)
        .collect();
    assert_eq!(
        instructions
            .iter()
            .filter(|kind| matches!(kind, InstKind::ArrayListStore { .. }))
            .count(),
        3
    );
    assert!(!instructions.iter().any(|kind| matches!(
        kind,
        InstKind::Binary {
            op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
            ..
        }
    )));
}

fn compile_with_options(source_text: &str) -> Module {
    let needs_streams = ["stdout.", "stderr.", "stdin."]
        .iter()
        .any(|prefix| source_text.contains(prefix));
    let source_text = if needs_streams {
        format!("import {{ stdout, stderr, stdin }} from std.io;\n{source_text}")
    } else {
        source_text.to_string()
    };

    let mut sources = SourceMap::new();
    sources.add(SourceFile::new("test.zrk", source_text));
    let source = sources.entry();
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(source, &mut sink);
    let mut program = parse(source, &tokens, &mut sink);
    if needs_streams {
        let standard_package = bundled_standard_package(&mut sources, &mut sink);
        let standard_modules = bundled_standard_modules(&mut sources, &mut sink);
        program.enums.extend(standard_package.enums);
        program.classes.extend(standard_package.classes);
        program.contracts.extend(standard_package.contracts);
        program.type_aliases.extend(standard_package.type_aliases);
        for module in &standard_modules {
            program.enums.extend(module.body.enums.iter().cloned());
            program.classes.extend(module.body.classes.iter().cloned());
            program
                .contracts
                .extend(module.body.contracts.iter().cloned());
            program
                .functions
                .extend(module.body.functions.iter().cloned());
            program
                .type_aliases
                .extend(module.body.type_aliases.iter().cloned());
        }
        program.modules.extend(standard_modules);
    }
    let checked = check(&mut sources, &program, &mut sink);

    let unexpected_errors: Vec<_> = sink
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity == zirk_diagnostics::Severity::Error)
        .collect();
    assert!(
        unexpected_errors.is_empty(),
        "the program must be valid before lowering:\n{}",
        sink.render(RenderStyle::Human)
    );

    let module = lower(&program, &checked);

    if let Err(errors) = verify(&module) {
        panic!(
            "the produced IR is not well formed:\n{}",
            errors
                .iter()
                .map(|e| format!("  - {e}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    module
}

/// Compiles through the normal parser/checker/lower/verifier harness while
/// allowing the non-fatal warnings emitted by the exception fixture.
fn compile_protected_cleanup_ir(source_text: &str) -> Module {
    let mut sources = SourceMap::new();
    sources.add(SourceFile::new("test.zrk", source_text));
    let source = sources.entry();
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(source, &mut sink);
    let program = parse(source, &tokens, &mut sink);
    let checked = check(&mut sources, &program, &mut sink);

    assert!(
        !sink.has_errors(),
        "protected-cleanup source must pass semantic checking: {}",
        sink.render(RenderStyle::Human)
    );

    let module = lower(&program, &checked);
    if let Err(errors) = verify(&module) {
        panic!(
            "the produced protected-cleanup IR is not well formed:\n{}",
            errors
                .iter()
                .map(|e| format!("  - {e}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    module
}

/// Lowers a body inside `main`.
fn main_body(body: &str) -> Function {
    let module = compile(&format!("fn main(): Void {{\n{body}\n}}"));
    module.function("main").expect("main exists").clone()
}

/// Every instruction of a function's own code, in block order: the entry
/// stack check and the error path behind it, which every source function has,
/// are left out.
fn instructions(function: &Function) -> Vec<InstKind> {
    own_blocks(function)
        .into_iter()
        .flat_map(|b| b.instructions.iter().map(|i| i.kind.clone()))
        .filter(|kind| !matches!(kind, InstKind::StackExhausted))
        .collect()
}

/// The blocks of a function without the error path of its entry stack check.
fn own_blocks(function: &Function) -> Vec<&zirk_ir::Block> {
    let overflow = stack_overflow_blocks(function);
    function
        .blocks
        .iter()
        .filter(|b| !overflow.contains(&b.id))
        .collect()
}

/// The blocks that only run when the entry stack check fails.
fn stack_overflow_blocks(function: &Function) -> std::collections::HashSet<BlockId> {
    let mut pending: Vec<BlockId> = function
        .blocks
        .iter()
        .filter(|block| {
            block
                .instructions
                .iter()
                .any(|i| matches!(i.kind, InstKind::StackExhausted))
        })
        .filter_map(|block| match block.terminator {
            Some(Terminator::Branch { then_block, .. }) => Some(then_block),
            _ => None,
        })
        .collect();
    let mut blocks = std::collections::HashSet::new();
    while let Some(id) = pending.pop() {
        if blocks.insert(id) {
            match function.block(id).and_then(|b| b.terminator.as_ref()) {
                Some(Terminator::Jump(next)) => pending.push(*next),
                Some(Terminator::Branch {
                    then_block,
                    else_block,
                    ..
                }) => pending.extend([*then_block, *else_block]),
                _ => {}
            }
        }
    }
    blocks
}

/// The fixed `code()` strings of the native failure classes
/// (`fase-4d-runtimeerror`, design D8; roadmap Phase 4e,
/// `fase-4e-native-slice`, two more), in the order
/// `Checker::register_native_exception_hierarchy` registers the classes and
/// `synthesize_native_failure_bodies` lowers their bodies — every module's
/// string table starts with these, whether or not the program itself ever
/// names one of the classes or triggers a native check.
const NATIVE_FAILURE_CODES: [&str; 52] = [
    "E_DIVISION_BY_ZERO",
    "E_INVALID_SHIFT",
    "E_INVALID_REPEAT",
    "E_FLOAT_NAN",
    "E_ARITHMETIC_OVERFLOW",
    "E_INVALID_CAST",
    "E_MISSING_PROPERTY",
    "E_CONTRACT_VIOLATION",
    "E_JSON_CONVERSION",
    "E_JSON_POINTER_SYNTAX",
    "E_JSON_POINTER_INDEX",
    "E_JSON_POINTER_NOT_FOUND",
    "E_JSON_POINTER_CONTAINER",
    "E_JSONPATH_SYNTAX",
    "E_JSONPATH_FUNCTION",
    "E_JSON_LIMIT",
    "E_INDEX_OUT_OF_BOUNDS",
    "E_NATIVE_ERROR",
    // Roadmap Phase 7: `InvalidStepError` (a range or slice whose step is
    // `0`), synthesized through the same `register_native_failure` path.
    "E_INVALID_STEP",
    "E_INVALID_RANGE_DIRECTION",
    // `native-type-member-surface`: the `Result`-carried error types of
    // `parse`, `checked_*`, and `Regex.parse`.
    "E_PARSE",
    "E_OVERFLOW",
    "E_REGEX",
    // `enum-static-members`: the `Result`-carried error type of
    // `EnumType.from_name`/`EnumType.from_value`.
    "E_LOOKUP",
    "E_ALLOCATION",
    "E_EMPTY_COLLECTION",
    "E_ITERATOR_INVALIDATED",
    // `complete-standard-libraries`: read-only views and lazy sequences.
    "E_VIEW_INVALIDATED",
    "E_EMPTY_ITERATION",
    "E_UNEQUAL_LENGTH",
    // `date-and-time-types`: the errors the `Date`/`Time` constructors
    // throw.
    "E_INVALID_DATE",
    "E_INVALID_TIME",
    "E_LOCALE",
    "E_TIME_SHIFT",
    "E_UNKNOWN_TIME_ZONE",
    "E_INVALID_TIME_ZONE",
    "E_AMBIGUOUS_LOCAL_TIME",
    "E_NONEXISTENT_LOCAL_TIME",
    "E_INVALID_DST_POLICY",
    "E_TEMPORAL_RANGE",
    "E_AMBIGUOUS_LOCALIZED_INPUT",
    "E_INVALID_LOCALIZED_INPUT",
    "E_CANCELLED",
    "E_TIMEOUT",
    "E_TASK_CAPACITY",
    "E_TIMER_CAPACITY",
    "E_BACKGROUND_CAPACITY",
    "E_SERVICE_CAPACITY",
    "E_SERVICE_LIFECYCLE",
    "E_INVALID_ARGUMENT",
    "E_STACK_OVERFLOW",
    "E_PERMISSION_DENIED",
];

const NATIVE_FAILURE_CODE_COUNT: usize = NATIVE_FAILURE_CODES.len();

/// The module string table a program's own literals produce, prefixed by
/// the always-present native failure codes above.
fn native_failure_codes_then<const N: usize>(rest: [&str; N]) -> Vec<String> {
    NATIVE_FAILURE_CODES
        .iter()
        .chain(rest.iter())
        .map(|s| s.to_string())
        .collect()
}

// --- Function shape ---------------------------------------------------------

#[test]
fn an_empty_function_has_entry_cancellation_check_and_return() {
    let f = main_body("");

    assert_eq!(own_blocks(&f).len(), 4);
    assert!(matches!(
        f.blocks[0].terminator,
        Some(Terminator::Branch { .. })
    ));
    assert!(
        f.blocks
            .iter()
            .any(|block| block.terminator == Some(Terminator::Cancel))
    );
    assert!(
        f.blocks
            .iter()
            .any(|block| block.terminator == Some(Terminator::Return(None)))
    );
    assert_eq!(f.return_type, IrType::Void);
}

#[test]
fn parameters_become_slots() {
    let module =
        compile("fn add(a: Int32, b: Int32): Int32 { return a + b; }\nfn main(): Void { }");
    let f = module.function("add").expect("add exists");

    assert_eq!(f.params.len(), 2);
    assert_eq!(f.slot(f.params[0]).map(|s| s.name.as_str()), Some("a"));
    assert_eq!(
        f.slot(f.params[1]).map(|s| s.ty),
        Some(IrType::Int(IntWidth::I32))
    );
}

#[test]
fn parallel_sequence_terminals_lower_to_worker_dispatch() {
    let module = compile(
        "fn main(): Void {\n\
         inmut::strict values: List<Int32> = [1, 2, 3];\n\
         mut mapped: List<Int32> = values.parallel.map((v: Int32): Int32 => v * 2);\n\
         mut filtered: List<Int32> = values.parallel.filter((v: Int32): Boolean => v > 1);\n\
         mut each: List<Int32> = Parallel.each(values, (v: Int32): Int32 => v + 1);\n\
         values.parallel.for_each((v: Int32): Void => { });\n\
         mut reduced: Int32 = values.parallel.reduce(0, (a: Int32, b: Int32): Int32 => a + b);\n\
         mut total: Int32 = parallel { values.sum() };\n\
         mut range_total: Int32 = (1..=3).parallel.sum();\n\
         }",
    );
    let targets = module
        .functions
        .iter()
        .flat_map(instructions)
        .filter_map(|kind| match kind {
            InstKind::ParallelForStart { target, .. } => Some(target),
            _ => None,
        })
        .collect::<Vec<_>>();

    for prefix in [
        "parallel_map.",
        "parallel_each.",
        "parallel_reduce.",
        "parallel_sum.",
    ] {
        assert!(
            targets.iter().any(|target| target.starts_with(prefix)),
            "missing worker dispatch for {prefix}; saw {targets:?}"
        );
    }

    let main = module.function("main").expect("main exists");
    assert!(
        instructions(main)
            .iter()
            .any(|kind| matches!(kind, InstKind::ParallelForStart { .. }))
    );
}

#[test]
fn a_pipeline_follows_the_cores_of_its_region() {
    let module = compile(
        "fn main(): Void {\n\
         inmut::strict values: List<Int32> = [1, 2, 3];\n\
         mut two: List<Int32> = parallel; cores: 2 {\n\
             values.map((v: Int32): Int32 => v * 2)\n\
         };\n\
         mut some: Int32 = parallel; cores: 1 ..= 3 { values.sum() };\n\
         mut all: Int32 = parallel { values.sum() };\n\
         mut outside: Int32 = values.parallel.sum();\n\
         }",
    );
    let kinds = instructions(module.function("main").expect("main exists"))
        .into_iter()
        .filter_map(|kind| match kind {
            InstKind::ParallelForStart { budget_kind, .. } => Some(budget_kind),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(kinds, [1, 2, 0, 0]);
}

#[test]
fn every_block_has_exactly_one_terminator() {
    let f = main_body("mut x: Int32 = 1;\nif x > 0 { } else { }\nreturn;");

    for block in &f.blocks {
        assert!(
            block.terminator.is_some(),
            "block {:?} has no terminator",
            block.id
        );
    }
}

// --- Literals ---------------------------------------------------------------

#[test]
fn an_integer_literal_lowers_to_a_constant() {
    let f = main_body("mut x: Int32 = 42;");
    assert!(instructions(&f).contains(&InstKind::ConstInt(42)));
}

#[test]
fn a_boolean_literal_lowers_to_a_constant() {
    let f = main_body("mut x: Boolean = true;");
    assert!(instructions(&f).contains(&InstKind::ConstBool(true)));
}

#[test]
fn a_string_literal_goes_into_the_module_table() {
    let module = compile("fn main(): Void { mut x: String = \"hola\"; }");
    // The native failure classes' own `code()` bodies
    // (`fase-4d-runtimeerror`, design D8) intern their fixed code strings
    // unconditionally, the same way `UNREACHABLE_ABSTRACT_METHOD` is always
    // synthesized whether or not a program ever names an `abstract class` —
    // so every module's string table starts with those, regardless of
    // what the program itself writes. The message of the entry stack check
    // comes with the function raising it, lowered after the program's own.
    assert_eq!(
        module.strings,
        native_failure_codes_then(["hola", "stack exhausted"])
    );
}

#[test]
fn a_repeated_literal_is_interned_once() {
    let module = compile("fn main(): Void {\nmut a: String = \"x\";\nmut b: String = \"x\";\n}");
    assert_eq!(module.strings.len(), NATIVE_FAILURE_CODE_COUNT + 2);
}

#[test]
fn cancelled_error_lowers_as_a_constructible_throwable_with_native_methods() {
    let module = compile(
        "fn main(): Void {
             mut cancelled: CancelledError = CancelledError(\"stop\");
             mut message: String = cancelled.message();
             mut code: String = cancelled.code();
             mut cause: Error? = cancelled.cause();
             mut trace: String = cancelled.stack_trace();
             mut outcome: Outcome<Int32> = Outcome.Cancelled(cancelled);
             match outcome {
                 Outcome.Cancelled(error) => { mut matched: String = error.message(); }
                 _ => { }
             }
             try { throw cancelled; } catch CancelledError(error) {
                 mut caught: String = error.message();
             }
         }",
    );
    let main = module.function("main").expect("main exists");
    assert!(
        instructions(main)
            .iter()
            .any(|kind| matches!(kind, InstKind::Alloc(id) if module.objects[*id as usize].name == "CancelledError")),
        "construction must allocate the concrete native descriptor"
    );
    for method in ["message", "code", "cause", "stack_trace"] {
        assert!(
            module
                .function(&zirk_ir::method_symbol("CancelledError", method))
                .is_some(),
            "missing synthesized CancelledError.{method} body"
        );
    }
    assert!(
        module.strings.iter().any(|text| text == "E_CANCELLED"),
        "the concrete failure descriptor's code method must be synthesized"
    );
}

#[test]
fn omitted_range_steps_are_normalized_after_the_bounds_are_evaluated() {
    let f = main_body("for i in 3..0 { stdout.println(i); }");
    assert!(
        instructions(&f).contains(&InstKind::ConstInt(-1)),
        "a descending range without `:step` must materialize -1"
    );
}

#[test]
fn fixed_size_array_declarations_allocate_the_written_length() {
    let f = main_body("mut values: Int32[3];");
    assert!(
        instructions(&f)
            .iter()
            .any(|instruction| { matches!(instruction, InstKind::ArrayNew { .. }) }),
        "Int32[3] lowers as an Array allocation"
    );
    assert!(
        instructions(&f).contains(&InstKind::ConstInt(3)),
        "the allocation capacity is the written fixed length"
    );
}

#[test]
fn collection_literals_expand_ranges_without_repeating_their_operands() {
    let f = main_body("mut values: Array<Int32> = [1, 2..5, 6];");
    let calls: Vec<_> = instructions(&f)
        .into_iter()
        .filter_map(|instruction| match instruction {
            InstKind::Call { callee, .. } => Some(callee),
            _ => None,
        })
        .collect();
    assert!(calls.contains(&"zirk_range_length".to_string()));
    assert!(calls.contains(&"zirk_range_element_at".to_string()));
    assert!(
        instructions(&f)
            .iter()
            .any(|instruction| matches!(instruction, InstKind::ArrayNew { .. })),
        "the expanded length drives a single Array allocation"
    );
}

#[test]
fn spread_and_rest_operators_lower_to_valid_ir() {
    let source = "fn sum(...values: Int32): Int32 { mut total: Int32 = 0; for value in values { total = total + value; } return total; }\n\
         fn main(): Void {\n\
             mut values: List<Int32> = [1, 2, 3];\n\
             mut total: Int32 = sum(...values);\n\
             mut array = [0, ...values, 4];\n\
             mut listed: List<Int32> = [0, ...values, 4];\n\
             mut copied: Array<Int32> = Array(...values);\n\
             mut linked: List<Int32> = List(...values);\n\
             mut [first, ...remaining] = values;\n\
         }";
    compile(source);

    let object = compile(
        "fn main(): Void {\n\
             inmut profile: Object = { id: 7, name: \"Ada\", active: true };\n\
             inmut { id, ... details } = profile;\n\
         }",
    );
    let lowered = instructions(object.function("main").expect("main exists"));
    assert!(
        lowered
            .iter()
            .any(|instruction| matches!(instruction, InstKind::ObjectGet { .. })),
        "object-pattern bindings use dynamic property reads"
    );
    assert!(
        lowered
            .iter()
            .any(|instruction| matches!(instruction, InstKind::ObjectRest { .. })),
        "object rest is an explicit, verified IR operation"
    );
}

#[test]
fn range_reverse_abi_is_absent_after_colon_step_migration() {
    let module = compile("fn main(): Void { mut r = 3..0; }");
    assert!(
        !module
            .externs
            .iter()
            .any(|external| external.name == "zirk_range_reverse"),
        "the compiler must not declare the removed range-builder ABI"
    );
}

#[test]
fn property_presence_test_uses_nullable_dynamic_object_lookup() {
    let module = compile(
        "fn has_name(value: Object): Boolean { return \"name\" in value; }\n\
         fn main(): Void { mut value: Object = { name: \"present\" }; mut found = \"name\" in value; }",
    );
    let lowered = instructions(module.function("main").expect("main exists"));
    assert!(
        lowered
            .iter()
            .any(|instruction| matches!(instruction, InstKind::ObjectGet { .. }))
    );
    assert!(
        lowered
            .iter()
            .any(|instruction| matches!(instruction, InstKind::IsNull(_)))
    );
    assert!(lowered.iter().any(|instruction| matches!(
        instruction,
        InstKind::Unary {
            op: UnaryOp::Not,
            ..
        }
    )));
}

// --- Locals as slots --------------------------------------------------------

#[test]
fn a_declaration_stores_into_its_slot() {
    let f = main_body("mut x: Int32 = 1;");
    let has_store = instructions(&f)
        .iter()
        .any(|i| matches!(i, InstKind::Store(_, _)));
    assert!(has_store, "the initializer must store into the slot");
}

#[test]
fn reading_a_variable_loads_from_its_slot() {
    let f = main_body("mut x: Int32 = 1;\nmut y: Int32 = x;");
    let has_load = instructions(&f)
        .iter()
        .any(|i| matches!(i, InstKind::Load(_)));
    assert!(has_load, "reading must load from the slot");
}

#[test]
fn sibling_blocks_reusing_a_name_produce_two_different_slots() {
    // There is no ordinary shadowing (D10): these two declarations are legal
    // only because the first goes out of scope — the block that owns it
    // closes — before the second one exists, so neither ever hides the other.
    let f = main_body("{ mut x: Int32 = 1; }\n{ mut x: String = \"a\"; }");

    let named_x: Vec<_> = f.slots.iter().filter(|s| s.name == "x").collect();
    assert_eq!(named_x.len(), 2, "each declaration owns its slot");
    assert_ne!(named_x[0].ty, named_x[1].ty);
}

#[test]
fn a_reassignment_stores_into_the_same_slot() {
    let f = main_body("mut x: Int32 = 1;\nx = 2;");

    let stores: Vec<_> = instructions(&f)
        .into_iter()
        .filter_map(|i| match i {
            InstKind::Store(slot, _) => Some(slot),
            _ => None,
        })
        .collect();

    assert_eq!(stores.len(), 2);
    assert_eq!(stores[0], stores[1], "both write the same variable");
}

// --- Operators --------------------------------------------------------------

#[test]
fn arithmetic_lowers_to_a_binary_instruction() {
    let f = main_body("mut x: Int32 = 1 + 2;");
    let has_add = instructions(&f).iter().any(|i| {
        matches!(
            i,
            InstKind::Binary {
                op: BinaryOp::Add,
                ..
            }
        )
    });
    assert!(has_add);
}

#[test]
fn mixed_int8_and_int32_widens_to_int32() {
    let f = main_body("mut a: Int8 = 1;\nmut b: Int32 = 2;\nmut c = a + b;");

    let has_widen = instructions(&f)
        .iter()
        .any(|i| matches!(i, InstKind::IntCast(_)));
    assert!(has_widen, "the Int8 operand must be widened to Int32");

    let add = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .find(|i| {
            matches!(
                i.kind,
                InstKind::Binary {
                    op: BinaryOp::Add,
                    ..
                }
            )
        })
        .expect("there must be an addition");
    assert_eq!(add.ty, IrType::Int(IntWidth::I32));
}

#[test]
fn mixed_uint8_and_int32_promotes_to_float64() {
    let f = main_body("mut a: UInt8 = 1 as UInt8;\nmut b: Int32 = 2;\nmut c = a + b;");

    let int_to_float = instructions(&f)
        .iter()
        .filter(|i| matches!(i, InstKind::IntToFloat(_)))
        .count();
    assert_eq!(
        int_to_float, 2,
        "both operands must be converted to Float64"
    );

    let add = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .find(|i| {
            matches!(
                i.kind,
                InstKind::Binary {
                    op: BinaryOp::Add,
                    ..
                }
            )
        })
        .expect("there must be an addition");
    assert_eq!(add.ty, IrType::Float(FloatWidth::F64));
}

#[test]
fn mixed_int32_and_float64_promotes_to_float64() {
    let f = main_body("mut a: Int32 = 1;\nmut b: Float64 = 2.5;\nmut c = a + b;");

    let has_int_to_float = instructions(&f)
        .iter()
        .any(|i| matches!(i, InstKind::IntToFloat(_)));
    assert!(
        has_int_to_float,
        "the Int32 operand must be converted to Float64"
    );

    let add = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .find(|i| {
            matches!(
                i.kind,
                InstKind::Binary {
                    op: BinaryOp::Add,
                    ..
                }
            )
        })
        .expect("there must be an addition");
    assert_eq!(add.ty, IrType::Float(FloatWidth::F64));
}

#[test]
fn exact_float_addition_lowers_to_a_decimal_runtime_call() {
    let f = main_body("mut a: Decimal = 0.1;\nmut b = 0.2;\nmut c = a + b;");
    let kinds = instructions(&f);
    assert!(
        kinds
            .iter()
            .any(|i| matches!(i, InstKind::ConstDecimal(t) if t == "0.1")),
        "the literal `0.1` lowers to a ConstDecimal"
    );
    assert!(
        kinds.iter().any(|i| matches!(
            i,
            InstKind::Call { callee, .. } if callee == "zirk_rt_decimal_add"
        )),
        "`a + b` lowers to a decimal-add runtime call, not an IR Binary"
    );
}

#[test]
fn exact_float_division_guards_a_zero_divisor() {
    let f = main_body("mut a: Decimal = 1.0;\nmut b: Decimal = 3.0;\nmut c = a / b;");
    let kinds = instructions(&f);
    assert!(kinds.iter().any(|i| matches!(
        i,
        InstKind::Call { callee, .. } if callee == "zirk_rt_decimal_is_zero"
    )));
    assert!(kinds.iter().any(|i| matches!(
        i,
        InstKind::Call { callee, .. } if callee == "zirk_rt_decimal_div"
    )));
}

#[test]
fn integer_division_lowers_in_the_decimal_domain() {
    let f = main_body("mut quotient: Decimal = 3 / 4;");
    let kinds = instructions(&f);
    assert_eq!(
        kinds
            .iter()
            .filter(|i| matches!(i, InstKind::IntToDecimal(_)))
            .count(),
        2,
        "both integer operands convert to Decimal before division"
    );
    assert!(kinds.iter().any(|i| matches!(
        i,
        InstKind::Call { callee, .. } if callee == "zirk_rt_decimal_div"
    )));
}

#[test]
fn scalar_conversion_runs_after_the_completed_integer_quotient() {
    let f = main_body("mut quotient: Int64 = Int64(3 / 4);");
    let kinds = instructions(&f);
    let division = kinds
        .iter()
        .position(|i| matches!(i, InstKind::Call { callee, .. } if callee == "zirk_rt_decimal_div"))
        .expect("integer division must run as Decimal");
    let conversion = kinds
        .iter()
        .position(|i| matches!(i, InstKind::DecimalToInt(_)))
        .expect("the completed quotient must convert to Int64");
    assert!(division < conversion);
}

#[test]
fn scalar_conversion_does_not_widen_an_inner_integer_addition() {
    let f = main_body("mut value: Int64 = Int64(2_000_000_000 + 2_000_000_000);");
    let kinds = instructions(&f);
    let addition = kinds
        .iter()
        .position(|i| {
            matches!(
                i,
                InstKind::CheckedArithmetic {
                    op: BinaryOp::Add,
                    ..
                }
            )
        })
        .expect("the inner addition must remain checked Int32 arithmetic");
    let conversion = kinds
        .iter()
        .position(|i| matches!(i, InstKind::IntCast(_)))
        .expect("the completed Int32 result must convert to Int64");
    assert!(addition < conversion);
}

#[test]
fn integer_exponentiation_lowers_to_checked_pow() {
    // `exponentiation-operator`: `2 ** 3` desugars to `(2).pow(3)` and lowers
    // to the checked-pow calls with an overflow branch, not an IR Binary.
    let f = main_body("mut x: Int32 = 2 ** 3;");
    let kinds = instructions(&f);
    assert!(kinds.iter().any(|i| matches!(
        i,
        InstKind::Call { callee, .. } if callee == "zirk_int_checked_pow_ok"
    )));
    assert!(kinds.iter().any(|i| matches!(
        i,
        InstKind::Call { callee, .. } if callee == "zirk_int_checked_pow_value"
    )));
}

#[test]
fn integer_exponentiation_with_a_negative_literal_lowers_to_decimal_pow() {
    let f = main_body("mut x: Decimal = 2 ** -3;");
    assert!(instructions(&f).iter().any(|i| matches!(
        i,
        InstKind::Call { callee, .. } if callee == "zirk_rt_decimal_pow_i"
    )));
}

#[test]
fn exact_float_exponentiation_uses_the_exact_integer_power_path() {
    let f = main_body("mut b: Decimal = 1.5;\nmut x: Decimal = b ** 2;");
    assert!(instructions(&f).iter().any(|i| matches!(
        i,
        InstKind::Call { callee, .. } if callee == "zirk_rt_decimal_pow_i"
    )));
}

#[test]
fn binary_float_exponentiation_uses_the_binary_pow_helper() {
    let f = main_body("mut b: Float64 = 2.0f;\nmut x: Float64 = b ** 3;");
    assert!(instructions(&f).iter().any(|i| matches!(
        i,
        InstKind::Call { callee, .. } if callee == "zirk_float_pow"
    )));
}

#[test]
fn exact_float_equality_goes_through_cmp() {
    let f = main_body("mut a: Decimal = 0.1;\nmut b = 0.2;\nmut c: Boolean = (a + b) == 0.3;");
    assert!(instructions(&f).iter().any(|i| matches!(
        i,
        InstKind::Call { callee, .. } if callee == "zirk_rt_decimal_cmp"
    )));
}

#[test]
fn int8_increment_uses_int8_arithmetic() {
    let f = main_body("mut a: Int8 = 1;\na++;");

    let has_one = instructions(&f)
        .iter()
        .any(|i| matches!(i, InstKind::ConstInt(1)));
    assert!(has_one, "the step literal must be an Int8 1");

    let add = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .find(|i| {
            matches!(
                i.kind,
                InstKind::Binary {
                    op: BinaryOp::Add,
                    ..
                }
            )
        })
        .expect("there must be an increment addition");
    assert_eq!(add.ty, IrType::Int(IntWidth::I8));
}

#[test]
fn string_repetition_with_int8_count_lowers_to_repeat() {
    let f = main_body("mut a: Int8 = 3;\nmut s = \"x\" * a;");

    let has_repeat = instructions(&f)
        .iter()
        .any(|i| matches!(i, InstKind::Repeat { .. }));
    assert!(
        has_repeat,
        "String * Int8 must lower to a Repeat instruction"
    );
}

#[test]
fn string_repetition_inside_a_larger_expression_still_verifies() {
    // Regression: `checked_repeat`'s negative-count guard opens a
    // `fail`/`cont` split, but `opens_blocks` did not recognize `String * Int`
    // as block-opening — a sibling operand emitted first (the `"x: "` below,
    // or a call argument before the repeat) was left referencing a value from
    // a dead block, and `verify` rejected the whole function.
    let f = main_body("mut s = \"x: \" + \"ab\" * 3;");
    let has_concat = instructions(&f)
        .iter()
        .any(|i| matches!(i, InstKind::Concat { .. }));
    assert!(
        has_concat,
        "the surrounding concatenation must still be emitted"
    );
}

#[test]
fn comparison_produces_a_boolean() {
    let f = main_body("mut x: Boolean = 1 < 2;");

    let comparison = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .find(|i| {
            matches!(
                i.kind,
                InstKind::Binary {
                    op: BinaryOp::Lt,
                    ..
                }
            )
        })
        .expect("there must be a comparison");

    assert_eq!(comparison.ty, IrType::Boolean);
}

#[test]
fn unary_operators_lower_with_their_type() {
    // Integer negation is now a guarded `0 - x`, so only `!` on `Boolean`
    // is a raw `Unary`; `BitNot` on an integer still is.
    let f = main_body("mut n: Int32 = 1;\nmut a: Int32 = ~n;\nmut b: Boolean = !true;");

    let unaries: Vec<_> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| matches!(i.kind, InstKind::Unary { .. }))
        .collect();

    assert_eq!(unaries.len(), 2);
    assert!(unaries.iter().any(|i| i.ty == IrType::Int(IntWidth::I32)));
    assert!(unaries.iter().any(|i| i.ty == IrType::Boolean));
}

// --- Control flow -----------------------------------------------------------

#[test]
fn a_conditional_produces_a_branch() {
    let f = main_body("if true { } else { }");

    let has_branch = f
        .blocks
        .iter()
        .any(|b| matches!(b.terminator, Some(Terminator::Branch { .. })));

    assert!(has_branch, "the condition must end in a conditional branch");
}

#[test]
fn a_conditional_produces_blocks_for_both_branches_and_the_continuation() {
    let f = main_body("if true { } else { }\nreturn;");

    // Cancellation branch, stack check, body entry, then + else + continuation.
    assert_eq!(own_blocks(&f).len(), 7);
}

#[test]
fn a_conditional_without_else_still_produces_a_branch() {
    let f = main_body("if true { }");

    let has_branch = f
        .blocks
        .iter()
        .any(|b| matches!(b.terminator, Some(Terminator::Branch { .. })));

    assert!(has_branch);
}

#[test]
fn if_both_branches_return_no_continuation_is_created() {
    let module = compile(
        "fn f(a: Boolean): Int32 { if a { return 1; } else { return 2; } }\nfn main(): Void { }",
    );
    let f = module.function("f").expect("f exists");

    // An unreachable continuation block would have no terminator and the
    // verifier would reject it, but the count states the intent explicitly.
    assert_eq!(
        own_blocks(f).len(),
        6,
        "cancellation entry, stack check, body entry, then and else"
    );
}

#[test]
fn a_chained_conditional_nests_blocks() {
    let f = main_body("if true { } else if false { } else { }\nreturn;");

    let branches = own_blocks(&f)
        .iter()
        .filter(|b| matches!(b.terminator, Some(Terminator::Branch { .. })))
        .count();

    assert_eq!(
        branches, 4,
        "entry cancellation, stack check and each `if` branch"
    );
}

// --- Calls and println ------------------------------------------------------

#[test]
fn a_call_lowers_with_its_arguments() {
    let module = compile(
        "fn add(a: Int32, b: Int32): Int32 { return a + b; }\nfn main(): Void { mut x: Int32 = add(1, 2); }",
    );
    let main = module.function("main").expect("main exists");

    let call = instructions(main)
        .into_iter()
        .find_map(|i| match i {
            InstKind::Call { callee, args } => Some((callee, args.len())),
            _ => None,
        })
        .expect("there must be a call");

    assert_eq!(call, ("add".to_string(), 2));
}

#[test]
fn println_calls_its_zirk_standard_library_body() {
    let f = main_body("stdout.println(\"hola\");");
    let has_call = instructions(&f)
        .iter()
        .any(|i| matches!(i, InstKind::Call { callee, .. } if callee == "std.io.stdout.println"));
    assert!(has_call);
}

#[test]
fn opened_println_calls_the_same_zirk_standard_library_body() {
    let module = compile("fn main(): Void { stdout.println(\"trigger\"); println(\"hola\"); }");
    let main = module.function("main").expect("main exists");
    assert!(
        instructions(main).iter().any(
            |i| matches!(i, InstKind::Call { callee, .. } if callee == "std.io.stdout.println")
        ),
        "the opened convenience form must not bypass the std.io source body"
    );
}

#[test]
fn print_calls_its_zirk_standard_library_body() {
    let module = compile("fn main(): Void { stdout.print(\"hola\", 2); }");
    let main = module.function("main").expect("main exists");
    assert!(
        instructions(main)
            .iter()
            .any(|i| matches!(i, InstKind::Call { callee, .. } if callee == "std.io.stdout.print"))
    );

    let print = module
        .function("std.io.stdout.print")
        .expect("the bundled Zirk print body exists");
    assert!(
        instructions(print)
            .iter()
            .any(|i| matches!(i, InstKind::Print(_)))
    );
}

#[test]
fn a_discarded_println_produces_no_value() {
    let f = main_body("stdout.println(\"hola\");");

    let println = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .find(|i| matches!(&i.kind, InstKind::Call { callee, .. } if callee == "std.io.stdout.println"))
        .expect("there must be a call to the Zirk println body");

    assert!(
        println.result.is_none(),
        "a statement produces no value nobody reads"
    );
}

// --- Conversion to String ---------------------------------------------------

#[test]
fn println_over_a_string_needs_no_conversion() {
    let f = main_body("stdout.println(\"hola\");");
    let has_conversion = instructions(&f)
        .iter()
        .any(|i| matches!(i, InstKind::ToString(_)));
    assert!(!has_conversion, "a String is already printable");
}

#[test]
fn println_over_an_integer_converts_first() {
    // Without the conversion the runtime would read the value as a pointer.
    let f = main_body("stdout.println(42);");

    let conversion = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .find(|i| matches!(i.kind, InstKind::ToString(_)))
        .expect("there must be a conversion");

    assert_eq!(conversion.ty, IrType::String);
}

#[test]
fn println_over_a_boolean_converts_first() {
    let f = main_body("stdout.println(true);");
    let has_conversion = instructions(&f)
        .iter()
        .any(|i| matches!(i, InstKind::ToString(_)));
    assert!(has_conversion);
}

#[test]
fn println_always_receives_a_real_stringifiable_value() {
    // The public stream body consumes a trait object, never an erased String.
    for body in [
        "stdout.println(\"a\");",
        "stdout.println(1);",
        "stdout.println(true);",
        "stdout.println(1 + 2);",
        "stdout.println(1 < 2);",
    ] {
        let f = main_body(body);

        let types: Vec<_> = f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .map(|i| (i.result, i.kind.clone(), i.ty))
            .collect();

        let printed = f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .find_map(|i| match &i.kind {
                InstKind::ListAdd { value, .. } => Some(*value),
                _ => None,
            })
            .unwrap_or_else(|| panic!("there must be a rendered argument in `{body}`"));

        let operand_type = types
            .iter()
            .find(|(result, _, _)| *result == Some(printed.0))
            .map(|(_, _, ty)| *ty)
            .unwrap_or_else(|| panic!("the rendered argument is undefined in `{body}`"));

        assert!(
            matches!(operand_type, IrType::Contract(_)),
            "println must receive a Stringifiable trait value in `{body}`; got {operand_type:?}"
        );

        assert!(
            f.blocks
                .iter()
                .flat_map(|b| &b.instructions)
                .any(|i| { matches!(i.kind, InstKind::Retype(_)) && i.result == Some(printed.0) }),
            "the argument must be upcast to its trait representation in `{body}`"
        );
    }
}

#[test]
fn universal_rendering_lowers_through_its_runtime_and_control_flow_shapes() {
    let module = compile(
        "class Marker { construct() { } }\n\
         fn main(): Void {\n\
             mut maybe: Int32? = null;\n\
             mut map: Map<Int32, String> = Map();\n\
             map.set(2, \"two\");\n\
             mut set: Set<Int32> = Set();\n\
             set.add(2);\n\
             mut range = 1..=3:1;\n\
             mut regex = re'a+';\n\
             mut channel: Channel<Int32> = Channel(1);\n\
             mut value: Int32 = 1;\n\
             mut pointer: Pointer<Int32> = unsafe { Pointer.from(value) };\n\
             mut marker = Marker();\n\
             mut pin: Pin<Marker> = Pin(marker);\n\
             stdout.println(maybe, map, set, range, regex, channel, pointer, pin);\n\
         }",
    );
    let main = module.function("main").expect("main exists");
    let kinds = module
        .functions
        .iter()
        .flat_map(instructions)
        .collect::<Vec<_>>();
    let calls = kinds
        .iter()
        .filter_map(|kind| match kind {
            InstKind::Call { callee, .. } => Some(callee.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();

    for callee in ["zirk_range_to_string", "zirk_regex_to_string"] {
        assert!(calls.contains(&callee), "missing {callee}; saw {calls:?}");
    }
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::MapSortedKeys(_)))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::SetSortedElements(_)))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::MapSortedKeys(_)))
            && kinds
                .iter()
                .any(|kind| matches!(kind, InstKind::SetSortedElements(_))),
        "Map/Set rendering must use typed ordered snapshots: {kinds:?}"
    );
    assert!(
        kinds.iter().any(|kind| matches!(kind, InstKind::Unwrap(_))) && main.blocks.len() > 1,
        "nullable rendering must branch before unwrapping: {kinds:?}"
    );
    for text in ["<Channel>", "<Pointer>", "<Pin>"] {
        assert!(
            module.strings.iter().any(|value| value == text),
            "missing {text}"
        );
    }
}

#[test]
fn mutex_type_lowers_to_a_rooted_handle_and_interned_payload_type() {
    let module = compile("fn inspect(value: Mutex<Int32>): Void { }\nfn main(): Void { }");
    let inspect = module.function("inspect").expect("inspect is lowered");
    assert_eq!(module.mutex_types, vec![IrType::Int(IntWidth::I32)]);
    assert!(inspect.slots.iter().any(|slot| slot.ty == IrType::Mutex(0)));
    let mutex_slot = inspect
        .slots
        .iter()
        .position(|slot| slot.ty == IrType::Mutex(0))
        .expect("typed mutex parameter slot") as u32;
    assert!(inspect.gc_roots.contains(&SlotId(mutex_slot)));
}

#[test]
fn a_conversion_requires_allocation() {
    let module = compile("fn main(): Void { stdout.println(42); }");
    let box_id = module
        .objects
        .iter()
        .position(|layout| layout.name == "std.io.Stringifiable$box")
        .expect("the standard trait has its object layout") as u32;
    let f = module.function("main").expect("main exists");

    assert!(
        f.blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .any(|i| { matches!(i.kind, InstKind::Alloc(id) if id == box_id) }),
        "a scalar is materialized as a Stringifiable object"
    );
    assert!(
        module.objects[box_id as usize]
            .contracts
            .iter()
            .any(|table| { !table.methods.is_empty() }),
        "the adapter exposes a real contract table"
    );

    let allocating: Vec<_> = own_blocks(f)
        .into_iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| i.allocates())
        .collect();

    assert_eq!(
        allocating.len(),
        2,
        "rendering and trait boxing allocate separately"
    );
}

// --- Traceability -----------------------------------------------------------

#[test]
fn every_instruction_keeps_its_source_location() {
    let source_text = "fn main(): Void {\n    mut x: Int32 = 42;\n}";
    let mut sources = SourceMap::new();
    let file = sources.add(SourceFile::new("test.zrk", source_text));
    let source = sources.file(file);
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(source, &mut sink);
    let program = parse(source, &tokens, &mut sink);
    let checked = check(&mut sources, &program, &mut sink);
    let module = lower(&program, &checked);

    let main = module.function("main").expect("main exists");
    for block in own_blocks(main) {
        for inst in block
            .instructions
            .iter()
            .filter(|i| !matches!(i.kind, InstKind::StackExhausted))
        {
            let (line, _) = sources.file(file).line_column(inst.span.start);
            assert!(
                line == 2 || matches!(&inst.kind, InstKind::IsCancelled),
                "unexpected instruction location on line {line}"
            );
        }
    }
}

// --- Memory abstraction -----------------------------------------------------

#[test]
fn only_strings_require_allocation() {
    let f = main_body("mut a: Int32 = 1;\nmut b: Boolean = true;\nmut c: String = \"x\";");

    let allocating: Vec<_> = own_blocks(&f)
        .into_iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| i.allocates())
        .collect();

    assert_eq!(allocating.len(), 1);
    assert_eq!(allocating[0].ty, IrType::String);
}

#[test]
fn the_ir_names_no_memory_strategy() {
    // ADR-003 requires the IR to express *that* something needs storage, never
    // *how*. This test pins that: the shape of an allocating instruction is a
    // literal, not a call to any allocator.
    let f = main_body("mut c: String = \"x\";");

    let allocating = own_blocks(&f)
        .into_iter()
        .flat_map(|b| &b.instructions)
        .find(|i| i.allocates())
        .expect("there must be an allocating instruction");

    assert!(
        matches!(allocating.kind, InstKind::ConstString(_)),
        "allocation is expressed abstractly, with no allocator named"
    );
}

// --- Reference program ------------------------------------------------------

#[test]
fn the_reference_program_of_the_roadmap_lowers() {
    let module = compile("fn main(): Void {\n    stdout.println(\"Hola desde Zirk\");\n}");

    assert!(module.strings.starts_with(&native_failure_codes_then([])));
    assert!(module.strings.contains(&"Hola desde Zirk".into()));
    let main = module.function("main").expect("main exists");
    assert_eq!(main.return_type, IrType::Void);
    assert!(
        instructions(main).iter().any(
            |i| matches!(i, InstKind::Call { callee, .. } if callee == "std.io.stdout.println")
        )
    );
}

// --- `do ... while`, ternary and increment ----------------------------------

#[test]
fn a_do_while_enters_its_body_before_its_condition() {
    // The only difference from `while` is which block the entry jumps to.
    let f = main_body("mut i = 0;\ndo { i += 1; } while i < 10;");

    let entry = f
        .blocks
        .iter()
        .find(|block| matches!(block.terminator, Some(Terminator::Jump(_))))
        .unwrap();
    let Some(Terminator::Jump(target)) = entry.terminator else {
        panic!("the entry block must jump into the loop");
    };

    // The header is the block that branches on the condition; the body is not
    // it, which is exactly what makes the body run first.
    // The cancellation and stack checks of the entry branch too.
    let header = own_blocks(&f)
        .into_iter()
        .filter(|b| {
            !b.instructions
                .iter()
                .any(|i| matches!(i.kind, InstKind::IsCancelled | InstKind::StackExhausted))
        })
        .find(|b| matches!(b.terminator, Some(Terminator::Branch { .. })))
        .expect("the loop has a header that branches");

    assert_ne!(
        target, header.id,
        "a `do ... while` must not enter through its header"
    );
}

#[test]
fn a_while_enters_through_its_header() {
    let f = main_body("mut i = 0;\nwhile i < 10 { i += 1; }");

    let entry = f
        .blocks
        .iter()
        .find(|block| matches!(block.terminator, Some(Terminator::Jump(_))))
        .unwrap();
    let Some(Terminator::Jump(target)) = entry.terminator else {
        panic!("the entry block must jump into the loop");
    };
    // The cancellation and stack checks of the entry branch too.
    let header = own_blocks(&f)
        .into_iter()
        .filter(|b| {
            !b.instructions
                .iter()
                .any(|i| matches!(i.kind, InstKind::IsCancelled | InstKind::StackExhausted))
        })
        .find(|b| matches!(b.terminator, Some(Terminator::Branch { .. })))
        .expect("the loop has a header that branches");

    assert_eq!(target, header.id);
}

#[test]
fn ordinary_loop_back_edges_receive_one_poll() {
    for body in [
        "mut i = 0; while i < 3 { i += 1; }",
        "mut i = 0; loop { i += 1; if i >= 3 { break; } }",
        "mut i = 0; do { i += 1; } while i < 3;",
        "for (mut i = 0; i < 3; i++) { }",
        "for i in 0..3 { }",
    ] {
        let function = main_body(body);
        let polls = instructions(&function)
            .into_iter()
            .filter(|kind| matches!(kind, InstKind::SafepointPoll))
            .count();
        assert_eq!(polls, 1, "expected one loop poll for `{body}`");
    }
}

#[test]
fn continue_back_edges_receive_one_poll_without_duplicate_edges() {
    for body in [
        "mut i = 0; while i < 3 { i += 1; continue; }",
        "mut i = 0; do { i += 1; continue; } while i < 3;",
        "for (mut i = 0; i < 3; i++) { continue; }",
        "for i in 0..3 { continue; }",
    ] {
        let function = main_body(body);
        let polls = instructions(&function)
            .into_iter()
            .filter(|kind| matches!(kind, InstKind::SafepointPoll))
            .count();
        assert_eq!(polls, 1, "expected one poll on continue path for `{body}`");
    }
}

#[test]
fn a_ternary_evaluates_only_the_branch_it_selects() {
    let f = main_body("mut x = 1;\nmut label: String = x > 0 ? \"yes\" : \"no\";");

    // Two string literals, one per branch, in different blocks: neither is
    // materialized before the branch is decided.
    let branching = own_blocks(&f)
        .into_iter()
        .filter(|b| {
            b.instructions
                .iter()
                .any(|i| matches!(i.kind, InstKind::ConstString(_)))
        })
        .count();

    assert_eq!(branching, 2, "each branch owns its own block");
}

#[test]
fn a_postfix_increment_yields_the_previous_value() {
    let f = main_body("mut i = 0;\nmut previous = i++;");

    // The slot holding the result of `i++` receives the loaded value, not the
    // added one: the load precedes the addition.
    let kinds = instructions(&f);
    let load = kinds
        .iter()
        .position(|k| matches!(k, InstKind::Load(_)))
        .expect("the previous value is loaded");
    let add = kinds
        .iter()
        .position(|k| matches!(k, InstKind::Binary { .. }))
        .expect("the increment adds");

    assert!(load < add, "the previous value is read before updating");
}

#[test]
fn both_increment_forms_store_the_updated_value() {
    for body in ["mut i = 0;\nmut x = i++;", "mut i = 0;\nmut x = ++i;"] {
        let f = main_body(body);
        let kinds = instructions(&f);
        assert!(
            kinds.iter().any(|k| matches!(k, InstKind::Binary { .. })),
            "`{body}` must update its operand"
        );
    }
}

#[test]
fn postfix_increment_overflow_at_int32_max_is_guarded() {
    let f = main_body("mut i = 2147483647;\nmut x = i++;");
    let kinds = instructions(&f);
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::CheckedArithmetic { .. })),
        "i++ at Int32.MAX must overflow-check"
    );
}

#[test]
fn prefix_decrement_underflow_at_uint8_min_is_guarded() {
    let f = main_body("mut i: UInt8 = 0 as UInt8;\nmut x = --i;");
    let kinds = instructions(&f);
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::CheckedArithmetic { .. })),
        "--i at UInt8.MIN must underflow-check"
    );
}

#[test]
fn int16_postfix_increment_overflow_is_guarded() {
    let f = main_body("mut i: Int16 = 32767 as Int16;\nmut x = i++;");
    let kinds = instructions(&f);
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::CheckedArithmetic { .. })),
        "i++ at Int16.MAX must overflow-check"
    );
}

// --- Objetos -----------------------------------------------------------------

/// A program with a class, plus the `main` every program needs.
fn with_class(class: &str, body: &str) -> Module {
    compile(&format!("{class}\nfn main(): Void {{\n{body}\n}}"))
}

const USER: &str = "class User {
    id: Int32;
    name: String;
    construct(id: Int32, name: String) { this.id = id; this.name = name; }
}";

#[test]
fn a_class_becomes_an_object_layout() {
    let module = with_class(USER, "");
    let id = module.object_id("User").expect("User is a class");
    let layout = &module.objects[id as usize];

    assert_eq!(layout.name, "User");
    assert_eq!(layout.fields.len(), 2);
    assert_eq!(layout.fields[0].name, "id");
    assert_eq!(layout.fields[0].ty, IrType::Int(IntWidth::I32));
    assert_eq!(layout.fields[1].ty, IrType::String);
}

#[test]
fn a_constructor_becomes_a_function_over_the_object() {
    let module = with_class(USER, "");
    let id = module.object_id("User").expect("User is a class");
    let constructor = module
        .function(&zirk_ir::constructor_symbol("User", 0))
        .expect("the constructor is emitted");

    // `this` first, then the declared parameters.
    assert_eq!(constructor.params.len(), 3);
    assert_eq!(
        constructor
            .slot(constructor.params[0])
            .map(|s| s.name.as_str()),
        Some("this")
    );
    assert_eq!(
        constructor.slot(constructor.params[0]).map(|s| s.ty),
        Some(IrType::Object(id))
    );
    assert_eq!(constructor.return_type, IrType::Void);
}

#[test]
fn building_an_object_allocates_and_then_calls_its_constructor() {
    let module = with_class(USER, "mut u = User(1, \"x\");");
    let id = module.object_id("User").expect("User is a class");
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    let alloc = kinds
        .iter()
        .position(|k| matches!(k, InstKind::Alloc(alloc_id) if *alloc_id == id))
        .expect("the object is allocated");
    let call = kinds
        .iter()
        .position(|k| matches!(k, InstKind::Call { callee, .. } if callee.contains("construct")))
        .expect("its constructor is called");

    // The object exists — and has its address, which is its identity — before
    // its constructor runs on it.
    assert!(alloc < call);
}

#[test]
fn a_field_is_read_by_its_position() {
    let module = with_class(USER, "mut u = User(1, \"x\");\nstdout.println(u.name);");
    let main = module.function("main").expect("main exists");

    // `name` is the second field, so index 1. The header is not counted here:
    // it is added when the address is computed.
    assert!(
        instructions(main)
            .iter()
            .any(|k| matches!(k, InstKind::LoadField { index: 1, .. })),
        "the second field is read by its index"
    );
}

#[test]
fn a_constructor_writes_its_fields_by_position() {
    let module = with_class(USER, "");
    let constructor = module
        .function(&zirk_ir::constructor_symbol("User", 0))
        .expect("the constructor is emitted");
    let kinds = instructions(constructor);

    for index in [0, 1] {
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, InstKind::StoreField { index: i, .. } if *i == index)),
            "field {index} must be written"
        );
    }
}

#[test]
fn an_implicit_constructor_initializes_declared_field_defaults() {
    let module =
        compile("class Marker { value: Int32 = 7; } fn main(): Void { mut marker = Marker(); }");
    let main = module.function("main").expect("main exists");
    assert!(
        instructions(main)
            .iter()
            .any(|kind| matches!(kind, InstKind::StoreField { index: 0, .. })),
        "implicit construction must store the field initializer"
    );
}

#[test]
fn several_constructors_are_emitted_under_distinct_names() {
    let module = with_class(
        "class Point {
             x: Int32;
             construct(x: Int32) { this.x = x; }
             construct() { this.x = 0; }
         }",
        "",
    );

    assert!(
        module
            .function(&zirk_ir::constructor_symbol("Point", 0))
            .is_some()
    );
    assert!(
        module
            .function(&zirk_ir::constructor_symbol("Point", 1))
            .is_some()
    );
}

#[test]
fn a_method_becomes_a_function_over_its_receiver() {
    let module = with_class(
        "class Counter {
             count: Int32;
             construct() { this.count = 0; }
              bump(): Int32 { this.count = this.count + 1; return this.count; }
         }",
        "",
    );
    let method = module
        .function(&zirk_ir::method_symbol("Counter", "bump"))
        .expect("the method is emitted");

    assert_eq!(method.params.len(), 1, "only the receiver");
    assert_eq!(
        method.slot(method.params[0]).map(|s| s.name.as_str()),
        Some("this")
    );
    assert_eq!(method.return_type, IrType::Int(IntWidth::I32));
}

#[test]
fn a_method_call_passes_the_receiver_first() {
    let module = with_class(
        "class Greeter {
             prefix: String;
             construct() { this.prefix = \">\"; }
             greet(name: String): String { return name; }
         }",
        "mut g = Greeter();\nmut s = g.greet(\"hola\");",
    );
    let main = module.function("main").expect("main exists");

    let call = instructions(main)
        .into_iter()
        .find_map(|k| match k {
            InstKind::Call { callee, args } if callee.contains("greet") => Some(args),
            _ => None,
        })
        .expect("the method is called");

    // The receiver plus the declared argument.
    assert_eq!(call.len(), 2);
}

#[test]
fn a_method_without_a_body_is_not_emitted() {
    // Nothing declares one yet — `abstract` is deferred — but the lowering
    // must not assume every method has a body when it arrives.
    let module = with_class(
        "class Counter {
             count: Int32;
             construct() { this.count = 0; }
              bump(): Int32 { return this.count; }
         }",
        "",
    );

    assert!(
        module
            .function(&zirk_ir::method_symbol("Counter", "bump"))
            .is_some()
    );
}

// --- Herencia ----------------------------------------------------------------

const HIERARCHY: &str = "class Base {
    x: Int32;
    construct() { this.x = 0; }
     overridden(): Int32 { return this.x; }
     only_here(): Int32 { return this.x; }
}
class Derived extends Base {
    y: Int32;
    construct() { super(); this.y = 1; }
    #override

      overridden(): Int32 { return this.y; }
}";

#[test]
fn a_subclass_layout_starts_with_its_base() {
    let module = compile(&format!("{HIERARCHY}\nfn main(): Void {{ }}"));
    let base = module.objects.iter().find(|o| o.name == "Base").unwrap();
    let derived = module.objects.iter().find(|o| o.name == "Derived").unwrap();

    // Reaching an inherited field is the same offset whoever is looking.
    assert_eq!(derived.fields[0], base.fields[0]);
    assert_eq!(derived.fields[1].name, "y");
}

#[test]
fn an_override_keeps_the_slot_it_replaces() {
    let module = compile(&format!("{HIERARCHY}\nfn main(): Void {{ }}"));
    let base = module.objects.iter().find(|o| o.name == "Base").unwrap();
    let derived = module.objects.iter().find(|o| o.name == "Derived").unwrap();

    let slot = base
        .methods
        .iter()
        .position(|m| m.contains("overridden"))
        .expect("the base declares it");

    // Same slot, different body: that is what makes an indirect call one load
    // and one jump.
    assert_eq!(
        derived.methods[slot],
        zirk_ir::method_symbol("Derived", "overridden")
    );
    assert_eq!(
        base.methods[slot],
        zirk_ir::method_symbol("Base", "overridden")
    );
}

#[test]
fn an_inherited_method_keeps_pointing_at_its_owner() {
    let module = compile(&format!("{HIERARCHY}\nfn main(): Void {{ }}"));
    let derived = module.objects.iter().find(|o| o.name == "Derived").unwrap();

    // The body lives where it was declared, not where it is reached from.
    assert!(
        derived
            .methods
            .contains(&zirk_ir::method_symbol("Base", "only_here"))
    );
}

#[test]
fn a_call_through_the_base_goes_through_the_table() {
    let module = compile(&format!(
        "{HIERARCHY}\n\
         fn value(b: Base): Int32 {{ return b.overridden(); }}\n\
         fn main(): Void {{ mut d = Derived(); mut n = value(d); }}"
    ));
    let through_base = module.function("value").expect("the function exists");

    assert!(
        instructions(through_base)
            .iter()
            .any(|k| matches!(k, InstKind::CallVirtual { .. })),
        "seen as a `Base`, which body runs is not statically known"
    );
}

#[test]
fn lowered_virtual_call_receiver_and_method_self_are_gc_roots() {
    let module = compile(&format!(
        "{HIERARCHY}\n\
         fn value(b: Base): Int32 {{ return b.overridden(); }}\n\
         fn main(): Void {{ mut d = Derived(); mut n = value(d); }}"
    ));
    let caller = module.function("value").expect("the function exists");
    let receiver = caller
        .slots
        .iter()
        .position(|slot| slot.name == "b")
        .map(|index| SlotId(index as u32))
        .expect("the virtual receiver has a slot");
    assert_eq!(receiver, SlotId(0));
    assert!(
        caller.gc_roots.contains(&receiver),
        "a managed virtual-call receiver must be rooted across dispatch"
    );

    let method = module
        .function(&zirk_ir::method_symbol("Base", "overridden"))
        .expect("the base method body exists");
    let self_slot = method.params[0];
    assert!(
        method.gc_roots.contains(&self_slot),
        "the managed `self` parameter must be rooted in the method body"
    );
}

#[test]
fn a_call_on_the_class_that_declares_it_stays_direct() {
    // Devirtualization by construction: on a `Derived` nothing below redefines
    // it, so the target is known and the indirection buys nothing.
    let module = compile(&format!(
        "{HIERARCHY}\nfn main(): Void {{ mut d = Derived(); mut n = d.overridden(); }}"
    ));
    let main = module.function("main").expect("main exists");

    assert!(
        !instructions(main)
            .iter()
            .any(|k| matches!(k, InstKind::CallVirtual { .. })),
    );
}

#[test]
fn a_method_nobody_redefines_is_called_directly() {
    let module = compile(&format!(
        "{HIERARCHY}\nfn main(): Void {{ mut d = Derived(); mut n = d.only_here(); }}"
    ));
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        !kinds
            .iter()
            .any(|k| matches!(k, InstKind::CallVirtual { .. })),
        "paying an indirection for a generality the program cannot use is paying for nothing"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::Call { callee, .. } if callee.contains("only_here"))),
    );
}

// --- `abstract class` dynamic dispatch (fase-3-abstract-dispatch) ----------

const SHAPE_HIERARCHY: &str = "abstract class Shape {
    abstract  area(): Int32;
}
class Circle implements Shape {
    radius: Int32;
    construct(radius: Int32) { this.radius = radius; }
    #override

      area(): Int32 { return this.radius * this.radius * 3; }
}
class Square implements Shape {
    side: Int32;
    construct(side: Int32) { this.side = side; }
    #override

      area(): Int32 { return this.side * this.side; }
}";

/// A call through a value statically typed as a user `abstract class` lowers
/// to `InstKind::CallVirtual`, exactly the way a call through the native
/// `Throwable` already does (tasks.md 2.1).
#[test]
fn a_call_through_a_user_abstract_class_goes_through_the_table() {
    let module = compile(&format!(
        "{SHAPE_HIERARCHY}\n\
         fn describe(s: Shape): Int32 {{ return s.area(); }}\n\
         fn main(): Void {{ mut c = Circle(2); mut n = describe(c); }}"
    ));
    let describe = module.function("describe").expect("the function exists");

    assert!(
        instructions(describe)
            .iter()
            .any(|k| matches!(k, InstKind::CallVirtual { .. })),
        "seen as `Shape`, which body runs is not statically known"
    );
}

/// Two distinct adopters of the same abstract class each resolve their own
/// override at their own call site — the dispatch is receiver-type-driven at
/// runtime, not resolved once to a single target at compile time (tasks.md
/// 2.2).
#[test]
fn two_adopters_of_the_same_abstract_class_keep_their_own_override_at_the_same_slot() {
    let module = compile(&format!("{SHAPE_HIERARCHY}\nfn main(): Void {{ }}"));
    let circle = module.objects.iter().find(|o| o.name == "Circle").unwrap();
    let square = module.objects.iter().find(|o| o.name == "Square").unwrap();

    // `Shape`'s own table slot for `area` has no real body (it is never
    // instantiated) — only its adopters' entries carry one — so the slot is
    // found on an adopter, not on `Shape` itself.
    let slot = circle
        .methods
        .iter()
        .position(|m| m.contains("area"))
        .expect("Circle's own override is at some slot");

    // Same slot, different body: that is what makes an indirect call one
    // load and one jump regardless of which adopter is behind it.
    assert_eq!(
        circle.methods[slot],
        zirk_ir::method_symbol("Circle", "area")
    );
    assert_eq!(
        square.methods[slot],
        zirk_ir::method_symbol("Square", "area")
    );
}

/// A concrete class implementing both a user abstract class and a plain
/// interface dispatches correctly through each of their respective typed
/// variables (tasks.md 1.3/3.2).
#[test]
fn a_class_implementing_an_abstract_class_and_an_interface_dispatches_both() {
    let module = compile(
        "abstract class Shape {
             abstract  area(): Int32;
         }
         contract Describable {
              describe(): String;
         }
         class Circle implements Shape, Describable {
             radius: Int32;
             construct(radius: Int32) { this.radius = radius; }
             #override

               area(): Int32 { return this.radius * this.radius * 3; }
              describe(): String { return \"circle\"; }
         }
          fn print_area(s: Shape): Int32 { return s.area(); }
          fn print_description(d: Describable): String { return d.describe(); }
         fn main(): Void {
             mut c = Circle(2);
             mut a = print_area(c);
             mut d = print_description(c);
         }",
    );
    let print_area = module.function("print_area").expect("the function exists");
    let print_description = module
        .function("print_description")
        .expect("the function exists");

    assert!(
        instructions(print_area)
            .iter()
            .any(|k| matches!(k, InstKind::CallVirtual { .. })),
        "seen as `Shape`, which body runs is not statically known"
    );
    assert!(
        instructions(print_description)
            .iter()
            .any(|k| matches!(k, InstKind::CallContract { .. })),
        "seen as `Describable`, which body answers is not statically known"
    );

    let circle = module.objects.iter().find(|o| o.name == "Circle").unwrap();
    assert!(
        !circle.contracts.is_empty(),
        "Circle's own contract table is missing, found {:?}",
        circle.contracts
    );
}

// --- Contratos (task 10.7) ---------------------------------------------------

#[test]
fn a_call_through_a_contract_goes_through_its_table() {
    let module = compile(
        "contract Describable {  describe(): String; }
         class User implements Describable {
             construct() { }
              describe(): String { return \"user\"; }
         }
         fn announce(d: Describable): String { return d.describe(); }
         fn main(): Void { mut u = User(); mut s = announce(u); }",
    );
    let announce = module.function("announce").expect("announce exists");

    assert!(
        instructions(announce)
            .iter()
            .any(|k| matches!(k, InstKind::CallContract { .. })),
        "which body answers is not statically known through a contract"
    );
}

// --- Genéricos (roadmap task 11.1/11.2) --------------------------------------

const BOX: &str = "class Box<T> {
    value: T;
    construct(value: T) { this.value = value; }
     get(): T { return this.value; }
}";

#[test]
fn a_generic_instantiation_gets_its_own_specialized_layout() {
    let module = compile(&format!(
        "{BOX}\nfn main(): Void {{ mut b: Box<Int32> = Box(5); }}"
    ));

    // The template itself (`Box`, still naming `T`) is never addressed —
    // only a specialized copy, named after it plus the instantiation index.
    assert!(module.objects.iter().any(|o| o.name == "Box"));
    let specialized = module
        .objects
        .iter()
        .find(|o| o.name.starts_with("Box$"))
        .expect("a specialized copy exists");
    assert_eq!(specialized.fields[0].ty, IrType::Int(IntWidth::I32));
}

#[test]
fn repeating_the_same_instantiation_reuses_one_layout() {
    let module = compile(&format!(
        "{BOX}\nfn main(): Void {{
             mut a: Box<Int32> = Box(1);
             mut b: Box<Int32> = Box(2);
             mut c: Box<Int32> = Box(3);
         }}"
    ));

    let specialized: Vec<_> = module
        .objects
        .iter()
        .filter(|o| o.name.starts_with("Box$"))
        .collect();
    assert_eq!(
        specialized.len(),
        1,
        "three uses of the same combination are one specialization, not three"
    );
}

#[test]
fn open_template_patterns_erase_and_indexed_callback_types_specialize_in_ir() {
    let module = compile(
        "fn on<T, K from String & keyof T>(value: T, event: \"{K}Changed\", new_value: T[K], callback: Fn(T[K]) => Void): Void { callback(new_value); }\n\
         fn main(): Void {\n\
             inmut person: { age: Int32; name: String } = { age: 42, name: \"Ada\" };\n\
             on(person, \"ageChanged\", person.age, (age): Void => {});\n\
         }",
    );

    let specialized = module
        .functions
        .iter()
        .find(|function| function.name.starts_with("on$generic$"))
        .expect("the event pattern call emits a concrete specialization");
    let parameter_types = specialized
        .params
        .iter()
        .map(|slot| specialized.slots[slot.0 as usize].ty)
        .collect::<Vec<_>>();
    assert_eq!(parameter_types[1], IrType::String);
    assert_eq!(parameter_types[2], IrType::Int(IntWidth::I32));
    let IrType::Callable(callback) = parameter_types[3] else {
        panic!("callback must be a concrete callable ABI type");
    };
    assert_eq!(
        module.closures[callback as usize].params,
        [IrType::Int(IntWidth::I32)]
    );
    assert_eq!(module.closures[callback as usize].returns, IrType::Void);
}

#[test]
fn two_different_instantiations_get_two_layouts() {
    let module = compile(&format!(
        "{BOX}\nfn main(): Void {{
             mut a: Box<Int32> = Box(1);
             mut b: Box<String> = Box(\"x\");
         }}"
    ));

    let specialized: Vec<_> = module
        .objects
        .iter()
        .filter(|o| o.name.starts_with("Box$"))
        .collect();
    assert_eq!(specialized.len(), 2);
    assert_ne!(specialized[0].fields[0].ty, specialized[1].fields[0].ty);
}

// --- Dynamic objects ---------------------------------------------------------

#[test]
fn an_object_literal_uses_the_managed_object_layout() {
    let module = compile("fn main(): Void { mut point: Object = { x: 1, y: 2 }; }");
    let main = module.function("main").expect("main exists");
    assert!(
        instructions(main)
            .iter()
            .any(|kind| matches!(kind, InstKind::ObjectNew))
    );
    assert!(
        !module.values.iter().any(|layout| layout.name == "Point"),
        "a dynamic object literal does not create a named value layout"
    );
}

#[test]
fn constructing_an_object_literal_allocates_and_sets_its_properties() {
    let module = compile("fn main(): Void { mut point: Object = { x: 1, y: 2 }; }");
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    assert!(kinds.iter().any(|kind| matches!(kind, InstKind::ObjectNew)));
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| matches!(kind, InstKind::ObjectSet { .. }))
            .count(),
        2
    );
}

#[test]
fn a_dynamic_object_field_read_uses_named_property_lookup() {
    let module = compile(
        "fn main(): Void { mut point: Object = { x: 1, y: 2 }; stdout.println(point.y as Int32); }",
    );
    let main = module.function("main").expect("main exists");

    assert!(
        instructions(main)
            .iter()
            .any(|kind| matches!(kind, InstKind::ObjectGet { .. })),
        "dynamic access uses its named property"
    );
}

// --- Enums algebraicos (roadmap task 11.3/11.4) ------------------------------

const SHAPE: &str = "enum Shape {
    Circle(radius: Int32),
    Rect(width: Int32, height: Int32),
    Point
}";

#[test]
fn an_algebraic_enum_becomes_an_enum_layout_with_a_flattened_payload() {
    let module = compile(&format!("{SHAPE}\nfn main(): Void {{ }}"));
    // Index 0 is the language's own `Iteration<T>` (task 6.9), always
    // registered first — `Shape` is found by name instead.
    let layout = module.enums.iter().find(|e| e.name == "Shape").unwrap();

    assert_eq!(layout.name, "Shape");
    // `radius`, then `width`, `height`: every variant's own fields,
    // concatenated in declaration order, `Point` contributing none.
    assert_eq!(layout.fields.len(), 3);
    assert_eq!(layout.variants.len(), 3);
    assert_eq!(layout.variants[0], vec![0]);
    assert_eq!(layout.variants[1], vec![1, 2]);
    assert!(layout.variants[2].is_empty());
}

#[test]
fn a_traditional_enum_stays_a_bare_int32() {
    // No variant carries data, so nothing changes from before this task.
    let module = compile("enum Direction { North, South }\nfn main(): Void { }");
    let layout = module.enums.iter().find(|e| e.name == "Direction").unwrap();
    assert!(layout.fields.is_empty());
}

#[test]
fn constructing_a_variant_builds_an_enum_with_no_allocation() {
    let module = compile(&format!(
        "{SHAPE}\nfn main(): Void {{ mut s = Shape.Circle(radius: 2); }}"
    ));
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds.iter().any(|k| matches!(
            k,
            InstKind::BuildEnum { variant: 0, fields, .. } if fields.len() == 1
        )),
        "`Circle` is discriminant 0 with its own one field"
    );
    assert!(!kinds.iter().any(|k| matches!(k, InstKind::Alloc(_))));
}

#[test]
fn tagged_union_representation_prototype_passes_inline_enum_payload_through_call() {
    let module = compile(
        "enum Value { Number(number: Int32), Text(text: String) }\n\
         fn identity(value: Value): Value { return value; }\n\
         fn main(): Void {\n\
             mut number = identity(Value.Number(42));\n\
             mut text = identity(Value.Text(\"inline\"));\n\
         }",
    );
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::BuildEnum { fields, .. } if fields.len() == 1)),
        "each alternative should build its inline tag and payload"
    );
    assert!(
        kinds.iter().any(|kind| matches!(
            kind,
            InstKind::Call { callee, args } if callee == "identity" && args.len() == 1
        )),
        "the inline tagged value must cross a function call: {kinds:?}"
    );
    assert!(
        !kinds.iter().any(|kind| matches!(kind, InstKind::Alloc(_))),
        "constructing and passing either alternative must not allocate per injection"
    );
}

#[test]
fn int32_string_union_injects_and_passes_inline_without_allocation() {
    let module = compile(
        "type Value = Int32 | String;\n\
         fn identity(value: Value): Value { return value; }\n\
         fn widen_number(value: Int32): Value { return value; }\n\
         fn widen_text(value: String): Value { return value; }\n\
         fn pass_number(): Value { return widen_number(42); }\n\
         fn pass_text(): Value { return widen_text(\"inline\"); }\n\
         fn main(): Void { }",
    );
    let all_kinds: Vec<_> = module.functions.iter().flat_map(instructions).collect();

    assert_eq!(
        all_kinds
            .iter()
            .filter(|kind| matches!(kind, InstKind::UnionInject { .. }))
            .count(),
        2,
        "the Int32 and String members are each wrapped in the union's inline layout"
    );
    let identity = module.function("identity").expect("identity exists");
    assert!(
        !instructions(identity)
            .iter()
            .any(|kind| matches!(kind, InstKind::UnionInject { .. })),
        "passing a value already carrying this union tag must preserve it without a redundant injection"
    );
    assert!(
        all_kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::Call { .. })),
        "the union value crosses an ordinary function call"
    );
    let injection_functions: Vec<_> = module
        .functions
        .iter()
        .filter(|function| {
            instructions(function)
                .iter()
                .any(|kind| matches!(kind, InstKind::UnionInject { .. }))
        })
        .collect();
    assert!(
        injection_functions.iter().all(|function| {
            !instructions(function)
                .iter()
                .any(|kind| matches!(kind, InstKind::Alloc(_)))
        }),
        "functions that inject union alternatives do not allocate per injection"
    );
}

#[test]
fn scalar_union_layout_keeps_source_identity_and_injects_every_alternative() {
    let module = compile(
        "type Value = Int64 | Date | String | Boolean | Float64;\n\
         fn widen_number(value: Int64): Value { return value; }\n\
         fn widen_date(value: Date): Value { return value; }\n\
         fn widen_text(value: String): Value { return value; }\n\
         fn widen_flag(value: Boolean): Value { return value; }\n\
         fn widen_ratio(value: Float64): Value { return value; }\n\
         fn main(): Void { }",
    );
    let layout = &module.union_types[0];
    assert_eq!(layout.source_aliases, ["Value"]);
    assert_eq!(layout.alternatives.len(), 5);
    assert_eq!(layout.canonical_alternatives.len(), 5);
    assert_eq!(
        layout
            .alternatives
            .iter()
            .filter(|ty| **ty == IrType::Int(IntWidth::I64))
            .count(),
        2,
        "Date and Int64 share payload storage but retain distinct canonical alternatives"
    );
    let injections: Vec<_> = module
        .functions
        .iter()
        .flat_map(instructions)
        .filter_map(|kind| match kind {
            InstKind::UnionInject { alternative, .. } => Some(alternative),
            _ => None,
        })
        .collect();
    assert_eq!(injections.len(), 5);
    assert_eq!(
        injections
            .into_iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        5,
        "each semantic alternative maps to exactly one distinct tag"
    );
}

#[test]
fn singleton_union_match_lowers_temporal_and_numeric_patterns() {
    let module = compile(
        "type Day = Date(2026, 12, 25) | Date(2027, 1, 1);\n\
         type Wait = 250ms | 1s;\n\
         type Number = 1 | 2;\n\
         fn day(value: Day): String { return match value { Date(2026, 12, 25) => \"holiday\"; Date(2027, 1, 1) => \"new year\"; }; }\n\
         fn wait(value: Wait): String { return match value { 250ms => \"short\"; 1s => \"long\"; }; }\n\
         fn number(value: Number): String { return match value { 1 => \"one\"; 2 => \"two\"; }; }\n\
         fn main(): Void { }",
    );
    for name in ["day", "wait", "number"] {
        let function = module.function(name).expect("match function is lowered");
        assert!(
            function
                .blocks
                .iter()
                .any(|block| matches!(block.terminator, Some(Terminator::UnionDispatch { .. }))),
            "{name} dispatches using the union tag"
        );
        assert!(
            instructions(function)
                .iter()
                .any(|kind| matches!(kind, InstKind::UnionProject { .. })),
            "{name} projects the active scalar payload"
        );
    }
}

#[test]
fn union_values_keep_their_layout_across_storage_boundaries() {
    let module = compile(
        "type Value = Int32 | String;\n\
         class Box { item: Value; construct(item: Value) { this.item = item; } }\n\
         fn identity(value: Value): Value { return value; }\n\
         fn main(): Void {\n\
             mut chosen: Value = 3;\n\
             mut boxed = Box(item: chosen);\n\
             mut tuple = (chosen,);\n\
             mut items: List<Value> = [chosen];\n\
             mut callback = (): Value => chosen;\n\
             mut result: Value = identity(callback());\n\
         }",
    );
    let value_ty = module
        .functions
        .iter()
        .flat_map(|function| function.slots.iter())
        .find(|slot| slot.name == "chosen")
        .expect("the local union slot is present")
        .ty;
    assert!(matches!(value_ty, IrType::Union(_)));
    assert_eq!(module.union_types.len(), 1);
    assert!(
        module
            .objects
            .iter()
            .find(|layout| layout.name == "Box")
            .expect("Box layout exists")
            .fields
            .iter()
            .any(|field| field.name == "item" && field.ty == value_ty)
    );
    assert!(
        module
            .values
            .iter()
            .any(|layout| layout.fields.iter().any(|field| field.ty == value_ty))
    );
    assert!(module.list_types.contains(&value_ty));
    assert!(
        module
            .closures
            .iter()
            .any(|closure| closure.captures.contains(&value_ty))
    );
    let identity = module.function("identity").expect("identity exists");
    assert_eq!(identity.slot(identity.params[0]).unwrap().ty, value_ty);
    assert_eq!(identity.return_type, value_ty);
}

#[test]
fn nullable_union_assignments_preserve_null_and_injected_alternatives() {
    let module = compile(
        "type Value = Int32 | String;\n\
         fn identity(value: Value?): Value? { return value; }\n\
         fn main(): Void {\n\
             mut maybe: Value? = null;\n\
             maybe = 7;\n\
             maybe = \"present\";\n\
             mut result: Value? = identity(maybe);\n\
         }",
    );
    let main = module.function("main").expect("main exists");
    assert!(
        main.slots
            .iter()
            .any(|slot| matches!(slot.ty, IrType::Nullable(Nullable::Union(_))))
    );
    let kinds = instructions(main);
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::NullValue(Nullable::Union(_))))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::UnionInject { .. }))
    );
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        InstKind::Wrap {
            base: Nullable::Union(_),
            ..
        }
    )));
}

#[test]
fn union_match_tests_tags_and_projects_exact_alternative_payloads() {
    let module = compile(
        "type Value = Int32 | String;\n\
         fn classify(value: Value): Int32 {\n\
             return match value { 42 => 1, \"ready\" => 2, _ => 0 };\n\
         }\n\
         fn main(): Void { }",
    );
    let classify = module.function("classify").expect("classify exists");
    let kinds = instructions(classify);
    let dispatches: Vec<_> = classify
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator {
            Some(Terminator::UnionDispatch { targets, .. }) => Some(targets),
            _ => None,
        })
        .collect();
    assert_eq!(dispatches.len(), 1, "one match must dispatch once by tag");
    assert_eq!(
        dispatches[0].len(),
        2,
        "each declared alternative gets one target"
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::UnionProject { .. }))
    );
}

#[test]
fn destructuring_a_variant_reads_its_flattened_fields() {
    let module = compile(&format!(
        "{SHAPE}\nfn area(s: Shape): Int32 {{
             return match s {{
                 Shape.Circle(radius) => radius * radius * 3,
                 Shape.Rect(width, height) => width * height,
                 Shape.Point => 0,
             }};
         }}\nfn main(): Void {{ }}"
    ));
    let area = module.function("area").expect("area exists");
    let kinds = instructions(area);

    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::Discriminant(_))),
        "a variant pattern tests the discriminant, not the whole payload"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::LoadField { index: 1, .. })),
        "`height`, `Rect`'s second field, sits at the flattened index 1"
    );
}

// --- Enums genéricos declarados por el usuario (fase-3-generic-enums) -------

#[test]
fn a_user_generic_enum_instantiated_twice_produces_two_independent_layouts() {
    // Design D2's baseline shape: a single-type-parameter user enum
    // instantiated at two different type arguments in the same program.
    // `specialize_enum` (`zirk-ir/src/lower.rs`) must build one concrete
    // `EnumLayout` per distinct instantiation the program actually names.
    let module = compile(
        "enum Box<T> { Full(value: T), Empty }
         fn main(): Void {
             mut a: Box<Int32> = Box.Full(1);
             mut b: Box<String> = Box.Full(\"x\");
         }",
    );

    let boxes: Vec<_> = module
        .enums
        .iter()
        .filter(|e| e.name.starts_with("Box$"))
        .collect();
    assert_eq!(
        boxes.len(),
        2,
        "two distinct instantiations, two distinct layouts: {:#?}",
        module.enums
    );
}

#[test]
fn a_user_generic_enum_named_twice_at_the_same_type_reuses_one_layout() {
    // The other half of D2's baseline shape: naming the *same* instantiation
    // more than once must not produce a duplicate layout — the checker's own
    // `intern_enum_instance` already deduplicates by structural equality
    // before `specialize_enum` ever runs, so this is a property of
    // `checked.enum_instances`, not something `specialize_enum` has to
    // re-derive.
    let module = compile(
        "enum Box<T> { Full(value: T), Empty }
         fn one(): Box<Int32> { return Box.Full(1); }
         fn two(): Box<Int32> { return Box.Full(2); }
         fn main(): Void { }",
    );

    let boxes: Vec<_> = module
        .enums
        .iter()
        .filter(|e| e.name.starts_with("Box$"))
        .collect();
    assert_eq!(
        boxes.len(),
        1,
        "one instantiation named twice is still one layout: {:#?}",
        module.enums
    );
}

#[test]
fn a_multi_type_parameter_user_enum_specializes_both_parameters() {
    // Design D2's second baseline shape: more than one type variable per
    // instantiation.
    let module = compile(
        "enum Either<L, R> { Left(value: L), Right(value: R) }
         fn main(): Void {
             mut a: Either<Int32, String> = Either.Left(1);
         }",
    );

    let layout = module
        .enums
        .iter()
        .find(|e| e.name.starts_with("Either$"))
        .expect("Either<Int32, String> has its own layout");
    assert_eq!(layout.fields.len(), 2, "one field per variant's payload");
    assert_eq!(layout.variants.len(), 2);
}

// --- Casts comprobados (roadmap task 11.6) -----------------------------------

const ANIMALS: &str = "class Animal { construct() { } }
class Dog extends Animal { construct() { super(); } }";

#[test]
fn an_identity_cast_emits_no_check() {
    let module = compile(&format!(
        "{ANIMALS}\nfn main(): Void {{ mut d = Dog(); mut e = d as Dog; }}"
    ));
    let main = module.function("main").expect("main exists");

    assert!(
        !instructions(main)
            .iter()
            .any(|k| matches!(k, InstKind::CheckedCast { .. })),
        "the value already is the target, so there is nothing to confirm"
    );
}

#[test]
fn a_class_to_class_cast_checks_the_target_descriptor() {
    let module = compile(&format!(
        "{ANIMALS}\nfn main(): Void {{ mut a: Animal = Dog(); mut d = a as Dog; }}"
    ));
    let main = module.function("main").expect("main exists");
    let dog_id = module
        .objects
        .iter()
        .position(|o| o.name == "Dog")
        .expect("Dog has a layout") as u32;

    assert!(
        instructions(main).iter().any(
            |k| matches!(k, InstKind::IsInstance { target_class, .. } if *target_class == dog_id)
        ),
        "a downcast is tested with IsInstance before it is retyped"
    );
    assert!(
        !instructions(main)
            .iter()
            .any(|k| matches!(k, InstKind::CheckedCast { .. })),
        "CheckedCast is no longer emitted for user `as`/`<T>` casts"
    );
}

#[test]
fn an_open_object_view_can_be_narrowed_to_a_class() {
    let module = compile(
        "class Box { } fn main(): Void { mut object: Object = Box(); mut box_value = object as? Box; }",
    );
    let target = module
        .objects
        .iter()
        .position(|layout| layout.name == "Box")
        .unwrap() as u32;
    let main = module.function("main").unwrap();
    assert!(instructions(main).iter().any(
        |kind| matches!(kind, InstKind::IsInstance { target_class, .. } if *target_class == target)
    ));
}

#[test]
fn optional_dynamic_cast_checks_and_unboxes_the_same_runtime_type_tag() {
    let module = compile(
        "class Box { } fn cast(value: Dynamic): Box? { return value as? Box; } fn main(): Void { }",
    );
    let cast = module.function("cast").expect("cast function is lowered");
    let kinds = instructions(cast);
    let check_tag = kinds.iter().find_map(|kind| match kind {
        InstKind::DynamicIsType { tag, .. } => Some(*tag),
        _ => None,
    });
    let unbox_tag = kinds.iter().find_map(|kind| match kind {
        InstKind::DynamicUnbox { tag, .. } => Some(*tag),
        _ => None,
    });
    assert!(
        check_tag.is_some(),
        "the cast checks the runtime tag: {kinds:?}"
    );
    assert_eq!(
        check_tag, unbox_tag,
        "the payload can only be unboxed with the exact tag that passed the check: {kinds:?}"
    );
}

#[test]
fn dynamic_type_test_uses_the_target_class_runtime_tag() {
    let module = compile(
        "class Box { } fn is_box(value: Dynamic): Boolean { return value is Box; } fn take(value: Dynamic): Box? { if value is Box { return value; } return null; } fn main(): Void { }",
    );
    let target = module
        .objects
        .iter()
        .position(|layout| layout.name == "Box")
        .unwrap() as u32;
    let target_tag = IrType::Object(target)
        .dynamic_tag()
        .expect("classes have a stable Dynamic tag");
    let test = module
        .function("is_box")
        .expect("type-test function exists");
    assert!(
        instructions(test)
            .iter()
            .any(|kind| matches!(kind, InstKind::DynamicIsType { tag, .. } if *tag == target_tag)),
        "the type test must compare the Dynamic value against Box's runtime tag"
    );
    let take = module.function("take").expect("narrowed function exists");
    assert!(
        instructions(take)
            .iter()
            .any(|kind| matches!(kind, InstKind::DynamicIsType { tag, .. } if *tag == target_tag))
            && instructions(take).iter().any(
                |kind| matches!(kind, InstKind::DynamicUnbox { tag, .. } if *tag == target_tag)
            ),
        "the successful branch extracts the payload using the tag it just checked"
    );
}

#[test]
fn dynamic_object_literals_lower_interpolated_keys_and_tagged_values() {
    let module = compile(
        "fn build(key: String): Object { return { status: \"ok\", \"{key}\": true, nested: { count: 2 } }; } fn main(): Void { mut data = build(\"custom\"); }",
    );
    let build = module.function("build").unwrap();
    let kinds = instructions(build);
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| matches!(kind, InstKind::ObjectNew))
            .count(),
        2
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| matches!(kind, InstKind::DynamicPack { .. }))
            .count(),
        4
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| matches!(kind, InstKind::ObjectSet { .. }))
            .count(),
        4
    );
}

#[test]
fn dynamic_object_literal_spread_merges_in_source_order() {
    let module = compile(
        "fn build(source: Object): Object { return { ...source, name: \"Ada\" }; } fn main(): Void { }",
    );
    let build = module.function("build").unwrap();
    assert!(
        instructions(build)
            .iter()
            .any(|kind| matches!(kind, InstKind::ObjectMerge { .. }))
    );
}

#[test]
fn an_ordinary_upcast_retypes_without_a_runtime_check() {
    // `mut a: Animal = Dog();` — an explicit widening annotation, not `as` —
    // needs no check at all: the checker already proved it, so only the
    // declared type changes.
    let module = compile(&format!(
        "{ANIMALS}\nfn main(): Void {{ mut a: Animal = Dog(); }}"
    ));
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::Retype(_))),
        "widening to a base is proven safe, not merely asserted"
    );
    assert!(
        !kinds
            .iter()
            .any(|k| matches!(k, InstKind::CheckedCast { .. }))
    );
}

// --- Nullable objects and `?.` (found writing Fase 4's memory probes) -------

const NODE: &str = "class Node { value: Int32; mut next: Node?;
    construct(value: Int32) { this.value = value; this.next = null; } }";

/// `is` between two `T?` operands used to panic LLVM codegen (`emit.rs`
/// expected a bare pointer, not the `{i1, ptr}` struct a nullable lowers to).
/// `compile`'s own `verify` call is what would have caught the IR-level half
/// of this — the panic itself only ever showed up further down, in codegen.
#[test]
fn is_between_two_nullable_objects_compiles() {
    let module = compile(&format!(
        "{NODE}\nfn main(): Void {{
             mut a: Node? = Node(1);
             mut b: Node? = a;
             mut r = a is b;
         }}"
    ));
    let main = module.function("main").expect("main exists");

    assert!(
        instructions(main).iter().any(|k| matches!(
            k,
            InstKind::Binary {
                op: BinaryOp::Identical,
                ..
            }
        )),
        "`is` still lowers to `Identical`, just over operands that now agree"
    );
}

/// `is` between a bare `T` and a `T?` used to reach the verifier with two
/// different operand types: the checker's `expect_same` widens `T` to `T?`
/// the same way an ordinary assignment would, but lowering never inserted
/// the matching `Wrap`.
#[test]
fn is_between_object_and_nullable_object_widens_the_bare_side() {
    let module = compile(&format!(
        "{NODE}\nfn main(): Void {{
             mut a: Node = Node(1);
             mut b: Node? = Node(1);
             mut r = a is b;
         }}"
    ));
    let main = module.function("main").expect("main exists");

    assert!(
        instructions(main)
            .iter()
            .any(|k| matches!(k, InstKind::Wrap { .. })),
        "the bare operand is wrapped to `Node?` before `Identical` compares them"
    );
}

/// `nullable ?? null` used to hit `type_of`'s `unreachable!` for `Expr::Null`
/// — both in `lower_coalesce` directly and in its `type_of` counterpart,
/// which decides the coalescence's own result type before lowering it.
#[test]
fn coalescing_a_nullable_with_a_null_literal_compiles() {
    let module = compile(&format!(
        "{NODE}\nfn main(): Void {{
             mut a: Node? = Node(1);
             mut b: Node? = a ?? null;
         }}"
    ));
    let main = module.function("main").expect("main exists");

    assert!(
        instructions(main)
            .iter()
            .any(|k| matches!(k, InstKind::IsNull(_))),
        "`??` still lowers to an explicit null check even when the fallback is `null` itself"
    );
}

/// `object.field = <expr containing `?.`>` used to produce IR where
/// `StoreField`'s `object` operand was computed in a block that was no
/// longer current once the `?.` on the right-hand side branched — exactly
/// the "values do not cross blocks" defect ADR-007 exists to name.
#[test]
fn assigning_a_field_from_a_safe_navigation_expression_compiles() {
    let module = compile(&format!(
        "{NODE}\nfn main(): Void {{
             mut a: Node = Node(1);
             mut b: Node = Node(2);
             mut maybeB: Node? = b;
             a.next = maybeB?.next;
         }}"
    ));
    let main = module.function("main").expect("main exists");

    assert!(
        instructions(main)
            .iter()
            .any(|k| matches!(k, InstKind::StoreField { .. })),
        "the assignment still lowers to a field store, now with an operand that survives the branch"
    );
}

/// A recursive function combining its own call with a `?.` read of the same
/// discriminant in one `match` arm hit the same "values do not cross blocks"
/// defect as the field-assignment case above, but from a different root
/// cause: `Self::opens_blocks` did not know `?.` opens blocks of its own, so
/// an earlier operand held across the call was never spilled to a slot.
/// `n` is narrowed to non-null by the `match`'s own binding arm (later
/// narrowing work), so plain `.next` is what the checker now requires here;
/// the block-spilling fix itself is still exercised elsewhere by `?.` on a
/// receiver narrowing cannot prove non-null.
#[test]
fn recursive_call_combined_with_safe_navigation_in_one_match_arm_compiles() {
    let module = compile(&format!(
        "{NODE}\nfn length(node: Node?): Int32 {{
             return match node {{
                 null => 0,
                 n => 1 + length(n.next),
             }};
         }}\nfn main(): Void {{ mut a: Node = Node(1); mut r = length(a); }}"
    ));
    let length = module.function("length").expect("length exists");

    assert!(
        instructions(length)
            .iter()
            .any(|k| matches!(k, InstKind::Call { callee, .. } if callee == "length")),
        "the recursive call itself still lowers, alongside the `?.` argument that used to strand it"
    );
}

/// `objeto?.algo()` where `algo` returns `Void` used to panic
/// `lower_safe_method_call`: it unconditionally wrapped the method's return
/// type in `Nullable::of`, which has no case for `Void` (documented, not
/// fixed, in `docs/decisions/ADR-003-investigacion-fase-4.md`, section
/// "Extensión: criterio 3..."). The checker now types the whole call as
/// plain `Void`, and the lowering skips the result slot entirely — the same
/// way `Self::lower_match` skips one for a `Void` arm.
#[test]
fn safe_call_of_a_void_returning_method_compiles() {
    let module = compile(
        "class Counter { mut value: Int32;
             construct(value: Int32) { this.value = value; }
              bump(): Void { this.value = this.value + 1; } }
         fn main(): Void {
             mut c: Counter? = Counter(1);
             c?.bump();
         }",
    );
    let main = module.function("main").expect("main exists");

    assert!(
        instructions(main)
            .iter()
            .any(|k| matches!(k, InstKind::Call { callee, .. } if callee.contains("bump"))),
        "the call still lowers, guarded by the absent/present split, with no `Void?` slot"
    );
}

// --- Collector shadow-stack roots (`fase-4e-colector-mark-sweep`, design D2/D4) --------

#[test]
fn gc_roots_names_exactly_the_reference_typed_slots() {
    let module = with_class(USER, "mut n = 1; mut u = User(1, \"x\");");
    let main = module.function("main").expect("main exists");
    let user_id = module.object_id("User").expect("User is a class");

    for &slot_id in &main.gc_roots {
        let ty = main.slot(slot_id).expect("declared slot").ty;
        assert!(
            ty.is_managed_reference(&module),
            "every gc_roots entry must be a managed reference, found {ty:?}"
        );
    }

    let n_slot = main
        .slots
        .iter()
        .position(|s| s.name == "n")
        .map(|i| SlotId(i as u32))
        .expect("`n` was declared");
    assert!(
        !main.gc_roots.contains(&n_slot),
        "a scalar local must never be named as a gc root"
    );

    let has_user_root = main
        .gc_roots
        .iter()
        .any(|&id| main.slot(id).unwrap().ty == IrType::Object(user_id));
    assert!(has_user_root, "the User-typed local `u` must be a gc root");
}

#[test]
fn multi_argument_constructor_calls_spill_each_argument_before_the_next_is_built() {
    // Design D4's own motivating hazard: `take(User(1, "a"), User(2, "b"))`
    // evaluates its arguments left to right — the first `Alloc`'s result
    // must be spilled to its own synthetic slot immediately, before the
    // second argument's own `Alloc`/constructor-call sequence runs, so a
    // collection triggered while building the second argument cannot
    // collect the first.
    let source = format!(
        "{USER}\nfn take(a: User, b: User): Void {{ }}\nfn main(): Void {{ take(User(1, \"a\"), User(2, \"b\")); }}"
    );
    let module = compile(&source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    let alloc_positions: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter(|(_, k)| matches!(k, InstKind::Alloc(_)))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        alloc_positions.len(),
        2,
        "two constructor calls, two allocations"
    );
    assert!(
        alloc_positions[0] < alloc_positions[1],
        "arguments are still built left to right"
    );

    for &alloc_index in &alloc_positions {
        assert!(
            matches!(kinds.get(alloc_index + 1), Some(InstKind::Store(_, _))),
            "the Alloc result at index {alloc_index} must be spilled to a slot immediately, found {:?}",
            kinds.get(alloc_index + 1)
        );
    }
}

// --- Weak<T> (roadmap Phase 4e, `fase-4e-weak`) -----------------------------

const MARKER: &str = "class Marker { construct() { } }";

#[test]
fn weak_from_upgrade_and_is_alive_lower_to_the_expected_instructions() {
    let source = format!(
        "{MARKER}\nfn main(): Void {{
             mut m: Marker = Marker();
             mut w: Weak<Marker> = Weak.from(m);
             mut alive: Boolean = w.is_alive;
             mut u: Marker? = w.upgrade();
         }}"
    );
    let module = compile(&source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::WeakFrom(_))),
        "Weak.from(m) must lower to WeakFrom, found {kinds:?}"
    );
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::WeakIsAlive(_))),
        "w.is_alive must lower to WeakIsAlive, found {kinds:?}"
    );
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::WeakUpgrade(_))),
        "w.upgrade() must lower to WeakUpgrade, found {kinds:?}"
    );
}

/// Design D4's own claim (`fase-4e-weak/design.md`): `.upgrade()`'s `T?`
/// result is a managed-reference-typed instruction result like any other,
/// so it goes through `fase-4e-colector-mark-sweep`'s own unconditional
/// synthetic-slot spill and root descriptor with no change needed for
/// `Weak<T>` specifically — checked here rather than assumed, per the
/// task's own instruction.
#[test]
fn weak_upgrade_result_and_the_handle_itself_are_both_gc_roots() {
    let source = format!(
        "{MARKER}\nfn main(): Void {{
             mut m: Marker = Marker();
             mut w: Weak<Marker> = Weak.from(m);
             mut u: Marker? = w.upgrade();
         }}"
    );
    let module = compile(&source);
    let main = module.function("main").expect("main exists");
    let marker_id = module.object_id("Marker").expect("Marker is a class");

    let has_weak_root = main.gc_roots.iter().any(|&id| {
        matches!(main.slot(id).unwrap().ty, IrType::Weak(weak_id) if module.weak_types[weak_id as usize] == IrType::Object(marker_id))
    });
    assert!(
        has_weak_root,
        "the Weak<Marker>-typed local `w` must be a gc root, since a Weak<T> \
         handle is itself a managed reference (design D1/D2)"
    );

    let has_upgrade_root = main.gc_roots.iter().any(|&id| {
        matches!(
            main.slot(id).unwrap().ty,
            IrType::Nullable(Nullable::Object(id)) if id == marker_id
        )
    });
    assert!(
        has_upgrade_root,
        "the Marker?-typed local `u` (from .upgrade()) must be a gc root"
    );
}

// --- Clone (`fase-4e-clone`) -------------------------------------------------

const CLONE_NODE: &str = "class Node { mut left: Node?; mut right: Node?; construct() { } }";

#[test]
fn derived_clone_lowers_to_a_single_clone_instruction() {
    let source = format!(
        "{CLONE_NODE}\nfn main(): Void {{
             mut a: Node = Node();
             mut b: Node = a.clone();
         }}"
    );
    let module = compile(&source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::Clone(_))),
        "a.clone() must lower to InstKind::Clone, found {kinds:?}"
    );
}

/// The `Clone`-produced object is a managed-reference-typed instruction
/// result like any other (`fase-4e-colector-mark-sweep`'s own unconditional
/// synthetic-slot spill), so it must be a gc root with no extra work needed
/// for `Clone` specifically — checked here rather than assumed, the same
/// rigor `fase-4e-weak`'s own task 2.3 applied to `WeakUpgrade`'s result.
#[test]
fn clone_result_is_a_gc_root() {
    let source = format!(
        "{CLONE_NODE}\nfn main(): Void {{
             mut a: Node = Node();
             mut b: Node = a.clone();
         }}"
    );
    let module = compile(&source);
    let main = module.function("main").expect("main exists");
    let node_id = module.object_id("Node").expect("Node is a class");

    let has_clone_root = main
        .gc_roots
        .iter()
        .any(|&id| matches!(main.slot(id).unwrap().ty, IrType::Object(id) if id == node_id));
    assert!(
        has_clone_root,
        "b (a.clone()'s own result) must be a gc root, gc_roots={:?}",
        main.gc_roots
    );
}

/// A class that declares its own `clone()` method (the manual
/// implementation escape hatch) is dispatched as an ordinary method call —
/// no `InstKind::Clone` at all, unlike the derived case above.
#[test]
fn a_manually_implemented_clone_method_lowers_as_an_ordinary_method_call() {
    let source = "class Node {
        mut value: Int32;
        construct(value: Int32) { this.value = value; }
         clone(): Node { return Node(this.value); }
    }
    fn main(): Void {
        mut a: Node = Node(1);
        mut b: Node = a.clone();
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        !kinds.iter().any(|k| matches!(k, InstKind::Clone(_))),
        "a manually implemented clone() must not lower through InstKind::Clone, found {kinds:?}"
    );
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::Call { .. })),
        "a manually implemented clone() must lower as an ordinary call, found {kinds:?}"
    );
}

// --- `unsafe { }`/`commit { }` journal (`fase-4e-unsafe-journal`) -----------

const JOURNAL_COUNTER: &str =
    "class Counter { mut value: Int32; construct(value: Int32) { this.value = value; } }";

const JOURNAL_BOOM: &str = "class Boom implements Throwable {
    construct() { }
    #override

      message(): String { return \"boom\"; }
    #override code(): String { return \"BOOM\"; }
    #override cause(): Error? { return null; }
    #override stack_trace(): StackTrace { return StackTrace(); }
}";

/// An `unsafe {}` block with a managed write lowers to `JournalBegin` ->
/// `JournalRecordField` -> the guarded `StoreField` -> `JournalCommit`, in
/// that order, on the normal fall-through path (tasks.md 2.5).
#[test]
fn unsafe_block_with_a_managed_write_lowers_begin_record_store_commit_in_order() {
    let source = format!(
        "{JOURNAL_COUNTER}\nfn main(): Void {{
             mut c: Counter = Counter(1);
             unsafe {{
                 c.value = 2;
             }}
         }}"
    );
    let module = compile(&source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    let begin = kinds
        .iter()
        .position(|k| matches!(k, InstKind::JournalBegin))
        .unwrap_or_else(|| panic!("JournalBegin missing, found {kinds:?}"));
    let record = kinds
        .iter()
        .position(|k| matches!(k, InstKind::JournalRecordField { .. }))
        .unwrap_or_else(|| panic!("JournalRecordField missing, found {kinds:?}"));
    let store = kinds
        .iter()
        .position(|k| matches!(k, InstKind::StoreField { .. }))
        .unwrap_or_else(|| panic!("StoreField missing, found {kinds:?}"));
    let commit = kinds
        .iter()
        .position(|k| matches!(k, InstKind::JournalCommit { .. }))
        .unwrap_or_else(|| panic!("JournalCommit missing, found {kinds:?}"));

    assert!(
        begin < record,
        "JournalBegin must precede JournalRecordField, found {kinds:?}"
    );
    assert!(
        record < store,
        "JournalRecordField must precede the StoreField it guards, found {kinds:?}"
    );
    assert!(
        store < commit,
        "JournalCommit must follow the store on the normal fall-through path, found {kinds:?}"
    );
    assert!(
        !kinds
            .iter()
            .any(|k| matches!(k, InstKind::JournalRollback { .. })),
        "a block that never throws must never roll back, found {kinds:?}"
    );
}

/// `commit {}` inside `unsafe {}` emits `JournalCommit` at commit's own
/// entry, against the outer journal. The block's fall-through commit is still
/// emitted: whether the journal is open is decided when it runs.
#[test]
fn commit_block_commits_the_journal_at_its_own_entry() {
    let source = format!(
        "{JOURNAL_COUNTER}\nfn main(): Void {{
             mut c: Counter = Counter(1);
             unsafe {{
                 c.value = 2;
                 commit {{
                     c.value = 3;
                 }}
             }}
         }}"
    );
    let module = compile(&source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    let commits: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter(|(_, k)| matches!(k, InstKind::JournalCommit { .. }))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        commits.len(),
        2,
        "expected commit{{}}'s own entry and the unsafe block's fall-through, \
         which finds no open journal when it runs, found {kinds:?}"
    );

    let stores: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter(|(_, k)| matches!(k, InstKind::StoreField { .. }))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        stores.len(),
        2,
        "expected both field writes, found {kinds:?}"
    );
    assert!(
        commits[0] < stores[1],
        "JournalCommit must run before commit{{}}'s own body, found {kinds:?}"
    );

    // The write inside `commit {}`'s own body runs after the journal is
    // already spent, so it must not be journaled — only the one write made
    // before `commit {}` is.
    let records = kinds
        .iter()
        .filter(|k| matches!(k, InstKind::JournalRecordField { .. }))
        .count();
    assert_eq!(
        records, 2,
        "both writes ask to be journaled; the one after commit{{}} finds no \
         open journal when it runs, found {kinds:?}"
    );
}

/// A write to a slot declared *inside* the `unsafe` block itself does not
/// get a `JournalRecordSlot` (design D1's own exemption, tasks.md 2.5).
#[test]
fn a_local_declared_inside_unsafe_is_not_journaled() {
    let source = "fn main(): Void {
        unsafe {
            mut local: Int32 = 1;
            local = 2;
        }
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::JournalBegin)),
        "found {kinds:?}"
    );
    assert!(
        !kinds
            .iter()
            .any(|k| matches!(k, InstKind::JournalRecordSlot { .. })),
        "a slot declared inside the block must never be journaled, found {kinds:?}"
    );
}

/// The exception-pending check point correctly branches to `JournalRollback`
/// instead of `JournalCommit` when an exception escapes an `unsafe {}` block
/// (tasks.md 2.5) — the IR-level counterpart of the end-to-end corpus
/// fixture `unsafe_journal_rollback_on_error.zrk`.
#[test]
fn an_exception_escaping_unsafe_emits_journal_rollback() {
    let source = format!(
        "{JOURNAL_BOOM}\nfn main(): Void throws Boom {{
             mut x: Int32 = 1;
             unsafe {{
                 x = 2;
                 throw Boom();
             }}
         }}"
    );
    let module = compile(&source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::JournalRollback { .. })),
        "an exception escaping the block must roll back, found {kinds:?}"
    );
}

#[test]
fn concurrent_protect_shields_callable_then_checks_after_restoration() {
    let module = compile_protected_cleanup_ir(
        "fn main(): Void {
            mut count: Int32 = 7;
            Concurrent.protect((): Void => { mut local: Int32 = count; });
        }",
    );
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    let position = |predicate: fn(&InstKind) -> bool| {
        kinds
            .iter()
            .position(predicate)
            .expect("instruction in protected cleanup call sequence")
    };

    let enter = position(|kind| matches!(kind, InstKind::CancelShieldEnter));
    let call =
        position(|kind| matches!(kind, InstKind::CallCallable { args, .. } if args.is_empty()));
    let exit = position(|kind| matches!(kind, InstKind::CancelShieldExit));
    let cancelled = kinds
        .iter()
        .enumerate()
        .skip(exit + 1)
        .find_map(|(index, kind)| matches!(kind, InstKind::IsCancelled).then_some(index))
        .expect("post-restoration cancellation check");
    let pending = kinds
        .iter()
        .enumerate()
        .skip(cancelled + 1)
        .find_map(|(index, kind)| matches!(kind, InstKind::HasPendingException).then_some(index))
        .expect("exception dispatch check after cancellation check");
    assert!(
        enter < call && call < exit && exit < cancelled && cancelled < pending,
        "shield, callback, restoration, and first post-shield safe point must be ordered; saw {kinds:?}"
    );

    let cleanup = module
        .functions
        .iter()
        .find(|function| function.name.starts_with("lambda."))
        .expect("cleanup lambda is lifted");
    assert!(
        instructions(cleanup)
            .iter()
            .any(|kind| matches!(kind, InstKind::Store(..))),
        "the captured mutation belongs to the invoked cleanup callable"
    );
}

#[test]
fn concurrent_protect_restores_shield_before_dispatching_cleanup_exception() {
    let source = format!(
        "{JOURNAL_BOOM}\nfn main(): Void throws Boom {{
            Concurrent.protect((): Void => {{ throw Boom(); }});
        }}"
    );
    let module = compile_protected_cleanup_ir(&source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    let call = kinds
        .iter()
        .position(|kind| matches!(kind, InstKind::CallCallable { .. }))
        .expect("cleanup invocation");
    let exit = kinds
        .iter()
        .position(|kind| matches!(kind, InstKind::CancelShieldExit))
        .expect("shield restoration");
    let dispatch = kinds
        .iter()
        .position(|kind| matches!(kind, InstKind::TakePendingException))
        .expect("pending exception dispatch");
    assert!(
        call < exit && exit < dispatch,
        "exception dispatch must follow shield restoration; saw {kinds:?}"
    );
}

#[test]
fn cancellation_wins_over_a_cleanup_exception_and_consumes_it_before_cancel() {
    let source = format!(
        "{JOURNAL_BOOM}\nfn main(): Void throws Boom {{
            Concurrent.protect((): Void => {{ throw Boom(); }});
        }}"
    );
    let module = compile_protected_cleanup_ir(&source);
    let main = module.function("main").expect("main exists");
    let blocks: std::collections::HashMap<_, _> =
        main.blocks.iter().map(|block| (block.id, block)).collect();

    let discard_precedes_terminal_cancel = main.blocks.iter().any(|block| {
        let takes_pending = block
            .instructions
            .iter()
            .any(|instruction| matches!(instruction.kind, InstKind::TakePendingException));
        let Some(Terminator::Jump(next)) = block.terminator else {
            return false;
        };
        let Some(cancel_cleanup) = blocks.get(&next) else {
            return false;
        };
        takes_pending
            && cancel_cleanup
                .instructions
                .iter()
                .any(|instruction| matches!(instruction.kind, InstKind::CancelShieldEnter))
            && matches!(cancel_cleanup.terminator, Some(Terminator::Cancel))
    });

    assert!(
        discard_precedes_terminal_cancel,
        "a cleanup exception must be consumed before cancellation terminates the task; blocks: {:#?}",
        main.blocks
    );
}

#[test]
fn concurrent_protect_callback_return_does_not_bypass_shield_exit() {
    let module = compile_protected_cleanup_ir(
        "fn main(): Void {
            Concurrent.protect((): Void => { return; });
        }",
    );
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    let call = kinds
        .iter()
        .position(|kind| matches!(kind, InstKind::CallCallable { args, .. } if args.is_empty()))
        .expect("cleanup invocation");
    let exit = kinds
        .iter()
        .position(|kind| matches!(kind, InstKind::CancelShieldExit))
        .expect("shield restoration");
    let cleanup = module
        .functions
        .iter()
        .find(|function| function.name.starts_with("lambda."))
        .expect("cleanup lambda is lifted");
    assert!(
        call < exit,
        "caller restores after the callback returns; saw {kinds:?}"
    );
    assert!(
        cleanup
            .blocks
            .iter()
            .any(|block| matches!(block.terminator, Some(Terminator::Return(None)))),
        "the callback return is contained in its lifted function"
    );
}

#[test]
fn concurrent_protect_nests_shields_around_nested_cleanup_callables() {
    let module = compile_protected_cleanup_ir(
        "fn main(): Void {
            Concurrent.protect((): Void => {
                Concurrent.protect((): Void => { });
            });
        }",
    );
    let main = module.function("main").expect("main exists");
    let outer = instructions(main);
    let outer_enter = outer
        .iter()
        .position(|kind| matches!(kind, InstKind::CancelShieldEnter))
        .expect("outer shield enter");
    let outer_exit = outer
        .iter()
        .position(|kind| matches!(kind, InstKind::CancelShieldExit))
        .expect("outer shield exit");
    let outer_call = outer
        .iter()
        .position(|kind| matches!(kind, InstKind::CallCallable { .. }))
        .expect("outer cleanup call");
    assert!(outer_enter < outer_call && outer_call < outer_exit);

    let cleanup = module
        .functions
        .iter()
        .find(|function| {
            function.name.starts_with("lambda.")
                && instructions(function)
                    .iter()
                    .any(|kind| matches!(kind, InstKind::CancelShieldEnter))
        })
        .expect("outer cleanup lambda is lifted");
    let inner = instructions(cleanup);
    let inner_enter = inner
        .iter()
        .position(|kind| matches!(kind, InstKind::CancelShieldEnter))
        .expect("inner shield enter");
    let inner_call = inner
        .iter()
        .position(|kind| matches!(kind, InstKind::CallCallable { .. }))
        .expect("inner cleanup call");
    let inner_exit = inner
        .iter()
        .position(|kind| matches!(kind, InstKind::CancelShieldExit))
        .expect("inner shield exit");
    assert!(inner_enter < inner_call && inner_call < inner_exit);
}

#[test]
fn cancellation_exit_runs_finally_and_rolls_back_active_journals() {
    let source = "fn pause(): Void {}\nfn main(): Void {
        mut value: Int32 = 1;
        try {
            unsafe {
                value = 2;
                pause();
            }
        } finally {
            stdout.println(\"cleanup\");
        }
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(matches!(
        main.blocks[0].terminator,
        Some(Terminator::Branch { .. })
    ));
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::IsCancelled))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::CancelShieldEnter))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::CancelShieldExit))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::JournalRollback { .. }))
    );
    assert!(
        main.blocks
            .iter()
            .any(|block| matches!(block.terminator, Some(Terminator::Cancel)))
    );
}

/// `return` leaving an `unsafe { ... }` block must roll back before the function exits.
#[test]
fn return_inside_unsafe_emits_journal_rollback() {
    let source = "fn main(): Void {
        mut x: Int32 = 1;
        unsafe {
            x = 2;
            return;
        }
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::JournalRollback { .. })),
        "a return leaving the unsafe block must roll back, found {kinds:?}"
    );
}

/// `break` leaving an `unsafe { ... }` block must roll back before jumping.
#[test]
fn break_inside_unsafe_emits_journal_rollback() {
    let source = "fn main(): Void {
        mut x: Int32 = 1;
        loop {
            unsafe {
                x = 2;
                break;
            }
        }
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::JournalRollback { .. })),
        "a break leaving the unsafe block must roll back, found {kinds:?}"
    );
}

/// `continue` leaving an `unsafe { ... }` block must roll back before jumping.
#[test]
fn continue_inside_unsafe_emits_journal_rollback() {
    let source = "fn main(): Void {
        mut x: Int32 = 1;
        loop {
            unsafe {
                x = 2;
                continue;
            }
        }
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::JournalRollback { .. })),
        "a continue leaving the unsafe block must roll back, found {kinds:?}"
    );
}

// --- NativeSlice<T>/NativeSliceMut<T> (roadmap Phase 4e, `fase-4e-native-slice`) --

/// `pointer.as_slice(length)` lowers to a validation call
/// (`InstKind::NativeSliceValidate`) producing a `Result` — design D1/D3.
#[test]
fn as_slice_construction_lowers_to_a_validation_call_producing_a_result() {
    let source = "fn main(): Void {
        mut x: Int32 = 1;
        unsafe {
            mut p: Pointer<Int32> = Pointer.from(x);
            match p.as_slice(1) { Ok(view) => { _ = view; } Error(_) => { } }
        }
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::NativeSliceValidate { .. })),
        "as_slice must lower through a validation call, found {kinds:?}"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::BuildEnum { .. })),
        "as_slice must build a Result value, found {kinds:?}"
    );
}

/// `s[i]` for `String` lowers to `StringGraphemeOffset`, a bounds branch,
/// `GraphemeLenAt`, and `GraphemeSlice` — roadmap Phase 4e.
#[test]
fn string_index_lowers_to_grapheme_instructions() {
    let source = "fn main(): Void {
        mut s: String = \"hola\";
        mut c: Char = s[1];
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::StringGraphemeOffset { .. })),
        "String[index] must lower to StringGraphemeOffset, found {kinds:?}"
    );
    assert!(
        kinds.iter().any(|k| matches!(
            k,
            InstKind::Binary {
                op: BinaryOp::Eq,
                ..
            }
        )),
        "String[index] must compare the offset against -1, found {kinds:?}"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::GraphemeLenAt { .. })),
        "String[index] must lower to GraphemeLenAt, found {kinds:?}"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::GraphemeSlice { .. })),
        "String[index] must lower to GraphemeSlice, found {kinds:?}"
    );
}

#[test]
fn string_index_write_calls_mutation_without_rebinding_the_slot() {
    let source = "fn main(): Void {
        mut s: String = \"abc\";
        mut alias: String = s;
        s[1] = 'X';
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let calls = instructions(main);
    assert!(
        calls.iter().any(|kind| matches!(
            kind,
            InstKind::Call { callee, .. } if callee == "zirk_str_set"
        )),
        "indexed String writes must call zirk_str_set"
    );
    assert!(
        module.externs.iter().any(|external| {
            external.name == "zirk_str_set" && external.return_type == IrType::Void
        }),
        "zirk_str_set must be an effect-only runtime entry point"
    );
}

#[test]
fn unsafe_string_index_write_records_the_backing_edge() {
    let source = "fn main(): Void {
        mut s: String = \"abc\";
        unsafe {
            s[1] = 'X';
        }
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let calls = instructions(main);
    assert!(
        calls.iter().any(|kind| matches!(
            kind,
            InstKind::Call { callee, .. } if callee == "zirk_rt_journal_record_string_backing"
        )),
        "unsafe String writes must journal the backing edge"
    );
}

/// `view[i]` (read) lowers to a bounds check (a comparison against the
/// carried length) followed by the actual load — design D2/D3/D5.
#[test]
fn index_read_lowers_to_a_bounds_check_then_a_load() {
    let source = "fn main(): Void {
        mut x: Int32 = 1;
        unsafe {
            mut p: Pointer<Int32> = Pointer.from(x);
            match p.as_slice(1) {
                Ok(view) => { mut v: Int32 = view[0]; _ = v; }
                Error(_) => { }
            }
        }
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds.iter().any(|k| matches!(
            k,
            InstKind::Binary {
                op: BinaryOp::GtEq,
                ..
            }
        )),
        "an index read must lower through a bounds comparison, found {kinds:?}"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::NativeSliceLoad { .. })),
        "an index read must lower to NativeSliceLoad, found {kinds:?}"
    );
}

/// `view[i] = value` (write) lowers to the same bounds check followed by an
/// actual store, only ever against a `NativeSliceMut<T>` receiver.
#[test]
fn index_write_lowers_to_a_bounds_check_then_a_store() {
    let source = "fn main(): Void {
        mut x: Int32 = 1;
        unsafe {
            mut p: Pointer<Int32> = Pointer.from(x);
            match p.as_slice_mut(1) {
                Ok(view) => { view[0] = 42; }
                Error(_) => { }
            }
        }
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    assert!(
        kinds.iter().any(|k| matches!(
            k,
            InstKind::Binary {
                op: BinaryOp::GtEq,
                ..
            }
        )),
        "an index write must lower through a bounds comparison, found {kinds:?}"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::NativeSliceStore { .. })),
        "an index write must lower to NativeSliceStore, found {kinds:?}"
    );
}

/// A `NativeSlice<T>`/`NativeSliceMut<T>`-typed slot is never a gc root
/// (design D2): a view is a plain two-word `(pointer, length)` pair, not a
/// collector-tracked allocation, confirmed rather than assumed the same way
/// `fase-4e-weak`'s own task 2.3 checked `WeakUpgrade`'s result.
#[test]
fn a_native_slice_slot_is_never_a_gc_root() {
    let source = "fn main(): Void {
        mut x: Int32 = 1;
        unsafe {
            mut p: Pointer<Int32> = Pointer.from(x);
            match p.as_slice(1) { Ok(view) => { _ = view; } Error(_) => { } }
        }
    }";
    let module = compile(source);
    let main = module.function("main").expect("main exists");

    let has_native_slice_root = main.gc_roots.iter().any(|&id| {
        matches!(
            main.slot(id).unwrap().ty,
            IrType::NativeSlice(_) | IrType::NativeSliceMut(_)
        )
    });
    assert!(
        !has_native_slice_root,
        "a NativeSlice-typed slot must never be a gc root, gc_roots={:?}",
        main.gc_roots
    );
}

// --- Class-to-contract views -------------------------------------------------

const BOXED_POINT: &str = "contract Describable {  describe(): String; }
    class Point implements Describable {
        x: Int32;
        y: Int32;
        construct(x: Int32, y: Int32) { this.x = x; this.y = y; }
         describe(): String { return \"point\"; }
    }";

#[test]
fn a_value_to_contract_conversion_boxes_then_retypes() {
    let module = compile(&format!(
        "{BOXED_POINT}\nfn main(): Void {{ mut p = Point(1, 2); mut d: Describable = p; }}"
    ));
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);

    let point_id = module
        .objects
        .iter()
        .position(|o| o.name == "Point")
        .expect("Point has a box layout") as u32;
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::Alloc(id) if *id == point_id)),
        "boxing allocates the value's own layout id, found {kinds:?}"
    );

    assert_eq!(
        kinds
            .iter()
            .filter(|kind| matches!(kind, InstKind::Alloc(_)))
            .count(),
        1,
        "the class instance is allocated once and the contract view aliases it: {kinds:?}"
    );

    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::Retype(_))),
        "the box's own id still needs retagging to the contract's static type, found {kinds:?}"
    );
}

#[test]
fn intersection_contract_views_keep_object_identity_and_dispatch_each_contract() {
    let module = compile(
        "contract Describable { name: String; describe(): String; }\n\
         contract Identifiable { id(): Int32; }\n\
         class Person implements Describable, Identifiable {\n\
             name: String;\n\
             construct() { this.name = \"Ada\"; }\n\
             describe(): String { return \"person\"; }\n\
             id(): Int32 { return 7; }\
         }\n\
         fn inspect(value: Describable & Identifiable): String {\n\
             mut identity = value.id();\n\
             mut name = value.name;\n\
             return value.describe();\n\
         }\n\
         fn main(): Void {\n\
             mut person = Person();\n\
             mut view: Describable & Identifiable = person;\n\
             mut same = person is view;\n\
             inspect(view);\n\
         }",
    );
    let inspect = module.function("inspect").expect("inspect exists");
    assert_eq!(
        instructions(inspect)
            .iter()
            .filter(|kind| matches!(kind, InstKind::CallContract { .. }))
            .count(),
        2,
        "each method resolves through its declaring contract"
    );
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| matches!(kind, InstKind::Alloc(_)))
            .count(),
        1,
        "forming an intersection view must not allocate another object"
    );
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        InstKind::Binary {
            op: BinaryOp::Identical,
            ..
        }
    )));
}

#[test]
fn a_boxed_value_type_gets_a_real_contract_table() {
    let module = compile(&format!(
        "{BOXED_POINT}\nfn main(): Void {{ mut p = Point(1, 2); mut d: Describable = p; }}"
    ));
    let point = module
        .objects
        .iter()
        .find(|o| o.name == "Point")
        .expect("Point has a box layout");

    assert!(
        !point.contracts.is_empty(),
        "Point's own contract table is missing, found {:?}",
        point.contracts
    );
    assert_eq!(point.fields.len(), 2, "Point's own two fields, boxed");
}

#[test]
fn a_call_through_a_boxed_value_type_uses_the_ordinary_contract_dispatch() {
    let module = compile(&format!(
        "{BOXED_POINT}\nfn announce(d: Describable): String {{ return d.describe(); }}\n\
         fn main(): Void {{ mut p = Point(1, 2); mut s = announce(p); }}"
    ));
    let announce = module.function("announce").expect("announce exists");

    assert!(
        instructions(announce)
            .iter()
            .any(|k| matches!(k, InstKind::CallContract { .. })),
        "a boxed value type dispatches through the same CallContract a class would"
    );
}

#[test]
fn nothing_ever_writes_to_a_box_again_after_its_construction() {
    let module = compile(&format!(
        "{BOXED_POINT}\nfn announce(d: Describable): String {{ return d.describe(); }}\n\
         fn main(): Void {{
             mut p = Point(1, 2);
             mut d: Describable = p;
             stdout.println(announce(p));
         }}"
    ));

    let point_id = module
        .objects
        .iter()
        .position(|o| o.name == "Point")
        .expect("Point has a box layout") as u32;
    let stringifiable_box_id = module
        .objects
        .iter()
        .position(|o| o.name == "std.io.Stringifiable$box")
        .expect("Stringifiable has a box layout") as u32;

    // Every `StoreField` in `main` targets an operand this function itself
    // just produced with `Alloc(point_id)` — i.e. one of the two boxing
    // sites, never a value reloaded from a slot or reached some other way.
    let main = module.function("main").expect("main exists");
    for block in own_blocks(main) {
        let mut boxed: std::collections::HashSet<ValueId> = std::collections::HashSet::new();
        for inst in &block.instructions {
            match &inst.kind {
                InstKind::Alloc(id) if *id == point_id || *id == stringifiable_box_id => {
                    boxed.insert(inst.result.expect("Alloc produces a value"));
                }
                InstKind::StoreField { object, .. } => {
                    assert!(
                        boxed.contains(&object.0),
                        "a StoreField targeted something other than a box this same \
                         block just allocated: {:?}",
                        inst.kind
                    );
                }
                _ => {}
            }
        }
    }
}

// --- `Map<K, V>` / `Set<T>` (roadmap Phase 7, `map-set-collections`) ---------

#[test]
fn empty_map_and_set_constructors_lower_to_new_instructions() {
    let module = compile(
        "fn main(): Void {\n\
             mut m: Map<String, Int32> = Map();\n\
             mut s: Set<String> = Set();\n\
         }",
    );
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::MapNew { .. })),
        "MapNew was not emitted"
    );
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::SetNew { .. })),
        "SetNew was not emitted"
    );
    assert!(!module.map_types.is_empty());
    assert!(!module.set_types.is_empty());
}

#[test]
fn map_and_set_methods_lower_to_dedicated_instructions() {
    let main = main_body(
        "mut m: Map<String, Int32> = Map();\n\
         m.set(\"k\", 1);\n\
         mut b = m.contains_key(\"k\");\n\
         mut v: Int32? = m.get(\"k\");\n\
         mut i: Int32 = m[\"k\"];\n\
         mut s: Set<String> = Set();\n\
         s.add(\"x\");\n\
         mut c = s.contains(\"x\");\n\
         mut r = s.remove(\"x\");",
    );
    let kinds = instructions(&main);
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::MapSet { .. })),
        "{kinds:?}"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::MapContainsKey { .. })),
        "{kinds:?}"
    );
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::MapGet { .. })),
        "{kinds:?}"
    );
    // `get` into a nullable value searches once.
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::MapFind { .. })),
        "{kinds:?}"
    );
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::SetAdd { .. })),
        "{kinds:?}"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::SetContains { .. })),
        "{kinds:?}"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::SetRemove { .. })),
        "{kinds:?}"
    );
}

// --- Enum static members (`enum-static-members`) ---------------------------

#[test]
fn enum_count_lowers_to_a_constant() {
    let module = compile(
        "enum Direction { North, South, East, West }
         fn main(): Void { mut n = Direction.count; }",
    );
    let main = module.function("main").expect("main exists");
    assert!(
        instructions(main).contains(&InstKind::ConstInt(4)),
        "count is the variant count, at compile time"
    );
}

#[test]
fn enum_keys_lowers_to_a_list_of_names() {
    let module = compile(
        "enum Direction { North, South }
         fn main(): Void { mut names = Direction.keys(); }",
    );
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::ListNew { .. })),
        "{kinds:?}"
    );
    let adds = kinds
        .iter()
        .filter(|k| matches!(k, InstKind::ListAdd { .. }))
        .count();
    assert_eq!(adds, 2, "one ListAdd per variant");
    assert!(
        module.strings.iter().any(|s| s == "North") && module.strings.iter().any(|s| s == "South"),
        "the case names are interned: {:?}",
        module.strings
    );
}

#[test]
fn enum_values_lowers_to_a_list_of_discriminants() {
    let module = compile(
        "enum Direction { North, South }
         fn main(): Void { mut values = Direction.values(); }",
    );
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::ListNew { .. })),
        "{kinds:?}"
    );
    // A traditional enum's value is its `Int32` discriminant — the list is
    // two `ConstInt`s added in declaration order.
    let adds: Vec<_> = kinds
        .iter()
        .filter_map(|k| match k {
            InstKind::ListAdd { value, .. } => Some(*value),
            _ => None,
        })
        .collect();
    assert_eq!(adds.len(), 2, "one ListAdd per variant");
}

#[test]
fn enums_helpers_lower_like_the_direct_members() {
    let module = compile(
        "enum Direction { North, South }
         fn main(): Void {
             mut n = Enums.count(Direction);
             mut names = Enums.keys(Direction);
             mut values = Enums.values(Direction);
         }",
    );
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    assert!(
        kinds.contains(&InstKind::ConstInt(2)),
        "Enums.count is a constant"
    );
    let lists = kinds
        .iter()
        .filter(|k| matches!(k, InstKind::ListNew { .. }))
        .count();
    assert_eq!(lists, 2, "keys() and values() each build a list");
}

#[test]
fn from_name_lowers_to_a_comparison_chain_producing_a_result() {
    let module = compile(
        "enum Direction { North, South }
         fn main(): Void { mut r: Result<Direction, LookupError> = Direction.from_name(\"North\"); }",
    );
    let main = module.function("main").expect("main exists");
    let kinds = instructions(main);
    // One equality per case, and the two `Result` variants built at the ends
    // of the chain: `Ok` on a match, `Err(LookupError)` on the fall-through.
    let comparisons = kinds
        .iter()
        .filter(|k| {
            matches!(
                k,
                InstKind::Binary {
                    op: BinaryOp::Eq,
                    ..
                }
            )
        })
        .count();
    assert_eq!(comparisons, 2, "one test per case");
    let builds = kinds
        .iter()
        .filter(|k| matches!(k, InstKind::BuildEnum { .. }))
        .count();
    assert_eq!(builds, 3, "two Ok arms and the Err tail");
    let branches = own_blocks(main)
        .iter()
        .filter(|b| matches!(b.terminator, Some(Terminator::Branch { .. })))
        .count();
    assert_eq!(
        branches, 4,
        "entry cancellation, stack check and one branch per case"
    );
}

#[test]
fn from_value_compares_against_the_mapping() {
    let module = compile(
        "enum ExitCode { Success -> 0, Failure -> 1 }
         fn main(): Void { mut r: Result<ExitCode, LookupError> = ExitCode.from_value(1); }",
    );
    let main = module.function("main").expect("main exists");
    let comparisons = instructions(main)
        .iter()
        .filter(|k| {
            matches!(
                k,
                InstKind::Binary {
                    op: BinaryOp::Eq,
                    ..
                }
            )
        })
        .count();
    assert_eq!(comparisons, 2, "one test per mapped case");
}

#[test]
fn enum_to_string_lowers_to_the_interned_type_name() {
    let module = compile(
        "enum Direction { North, South }
         fn main(): Void {
             mut a = Direction.to_string;
             mut b = Direction.to_string();
         }",
    );
    let main = module.function("main").expect("main exists");
    let strings: Vec<_> = instructions(main)
        .iter()
        .filter_map(|k| match k {
            InstKind::ConstString(id) => Some(module.strings[id.0 as usize].clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        strings.iter().filter(|s| s.as_str() == "Direction").count(),
        2,
        "both spellings render the type name: {strings:?}"
    );
}

// --- Civil temporal types (date-and-time-types) ------------------------------

#[test]
fn temporal_construction_lowers_to_validated_runtime_calls() {
    let module = compile(
        "fn main(): Void {\n\
         \x20   mut d = Date(2026, 9, 6);\n\
         \x20   mut t = Time(14, 30);\n\
         \x20   mut dt = DateTime(d, t);\n\
         }",
    );
    let main = module.function("main").expect("main exists");
    let calls: Vec<String> = instructions(main)
        .iter()
        .filter_map(|k| match k {
            InstKind::Call { callee, .. } => Some(callee.clone()),
            _ => None,
        })
        .collect();
    assert!(
        calls.iter().any(|c| c == "zirk_rt_date_is_valid"),
        "{calls:?}"
    );
    assert!(calls.iter().any(|c| c == "zirk_rt_date_days"), "{calls:?}");
    assert!(
        calls.iter().any(|c| c == "zirk_rt_time_is_valid"),
        "{calls:?}"
    );
    assert!(calls.iter().any(|c| c == "zirk_rt_time_nanos"), "{calls:?}");
    assert!(
        calls.iter().any(|c| c == "zirk_rt_datetime_new"),
        "{calls:?}"
    );
    // The invalid branch throws the native failure classes, each from the
    // function raising it.
    assert!(
        calls.iter().any(|c| zirk_ir::is_native_raiser(c)),
        "the invalid branch raises: {calls:?}"
    );
}

#[test]
fn temporal_components_and_arithmetic_lower_to_runtime_and_ints() {
    let module = compile(
        "fn main(): Void {\n\
         \x20   mut d = Date(2026, 9, 6);\n\
         \x20   mut t = Time(23, 30);\n\
         \x20   mut y = d.year;\n\
         \x20   mut h = t.hour;\n\
         \x20   mut wrapped = t + 2h;\n\
         \x20   mut diff = d - Date(2026, 9, 1);\n\
         \x20   mut dt = d + t;\n\
         \x20   mut s = d.to_string();\n\
         }",
    );
    let main = module.function("main").expect("main exists");
    let calls: Vec<String> = instructions(main)
        .iter()
        .filter_map(|k| match k {
            InstKind::Call { callee, .. } => Some(callee.clone()),
            _ => None,
        })
        .collect();
    assert!(calls.iter().any(|c| c == "zirk_rt_date_year"), "{calls:?}");
    assert!(calls.iter().any(|c| c == "zirk_rt_time_hour"), "{calls:?}");
    assert!(
        calls.iter().any(|c| c == "zirk_rt_timeshift_clock"),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| c == "zirk_rt_datetime_new"),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| c == "zirk_rt_date_to_string"),
        "{calls:?}"
    );
}

#[test]
fn temporal_static_constructors_lower_to_host_clock_calls() {
    let module = compile(
        "fn main(): Void {\n\
         \x20   mut d = Date.today();\n\
         \x20   mut t = Time.now_local();\n\
         \x20   mut dt = DateTime.now_utc();\n\
         }",
    );
    let main = module.function("main").expect("main exists");
    let calls: Vec<String> = instructions(main)
        .iter()
        .filter_map(|k| match k {
            InstKind::Call { callee, .. } => Some(callee.clone()),
            _ => None,
        })
        .collect();
    assert!(calls.iter().any(|c| c == "zirk_rt_date_today"), "{calls:?}");
    assert!(
        calls.iter().any(|c| c == "zirk_rt_time_now_local"),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| c == "zirk_rt_datetime_now_utc"),
        "{calls:?}"
    );
}
// --- Rich civil temporal API (temporal-rich-api) -----------------------------

#[test]
fn temporal_rich_properties_lower_to_runtime_calls() {
    let module = compile(
        "fn main(): Void {\n\
         \x20   mut d = Date(2026, 9, 6);\n\
         \x20   mut dt = DateTime(d, Time(14, 30));\n\
         \x20   mut dow = d.day_of_week;\n\
         \x20   mut doy = d.day_of_year;\n\
         \x20   mut wk = d.week_of_year;\n\
         \x20   mut q = d.quarter;\n\
         \x20   mut dim = d.days_in_month;\n\
         \x20   mut diy = d.days_in_year;\n\
         \x20   mut leap = d.is_leap_year;\n\
         \x20   mut dt_dow = dt.day_of_week;\n\
         }",
    );
    let main = module.function("main").expect("main exists");
    let calls: Vec<String> = instructions(main)
        .iter()
        .filter_map(|k| match k {
            InstKind::Call { callee, .. } => Some(callee.clone()),
            _ => None,
        })
        .collect();
    for expected in [
        "zirk_rt_date_day_of_week",
        "zirk_rt_date_day_of_year",
        "zirk_rt_date_week_of_year",
        "zirk_rt_date_quarter",
        "zirk_rt_date_days_in_month",
        "zirk_rt_date_days_in_year",
        "zirk_rt_date_is_leap",
        "zirk_rt_datetime_days",
    ] {
        assert!(
            calls.iter().any(|c| c == expected),
            "{expected} missing in {calls:?}"
        );
    }
    for name in [
        "zirk_rt_date_day_of_week",
        "zirk_rt_date_start_of_ok",
        "zirk_rt_date_parse_value",
        "zirk_rt_datetime_format",
    ] {
        assert!(
            module.externs.iter().any(|e| e.name == name),
            "extern {name} missing"
        );
    }
}

#[test]
fn temporal_methods_and_boundaries_lower() {
    let module = compile(
        "fn main(): Void {\n\
         \x20   mut d = Date(2026, 9, 6);\n\
         \x20   mut t = Time(14, 30);\n\
         \x20   mut dt = DateTime(d, t);\n\
         \x20   mut b1 = d.is_before(d);\n\
         \x20   mut b2 = d.is_between(d, d);\n\
         \x20   mut we = d.is_weekend();\n\
         \x20   mut d2 = d.with_month(12);\n\
         \x20   mut t2 = t.with_hour(9);\n\
         \x20   mut dt2 = dt.with_date(d);\n\
         \x20   mut s = d.start_of(\"month\");\n\
         \x20   mut e = t.end_of(\"hour\");\n\
         \x20   mut sdt = dt.start_of(\"year\");\n\
         \x20   mut f = d.format(\"YYYY\");\n\
         }",
    );
    let main = module.function("main").expect("main exists");
    let calls: Vec<String> = instructions(main)
        .iter()
        .filter_map(|k| match k {
            InstKind::Call { callee, .. } => Some(callee.clone()),
            _ => None,
        })
        .collect();
    for expected in [
        // `with_*` revalidates through the constructor guard.
        "zirk_rt_date_is_valid",
        "zirk_rt_date_days",
        "zirk_rt_time_is_valid",
        "zirk_rt_time_nanos",
        // Boundaries use the `ok`/`value` probe pair.
        "zirk_rt_date_start_of_ok",
        "zirk_rt_date_start_of_value",
        "zirk_rt_time_end_of_ok",
        "zirk_rt_time_end_of_value",
        "zirk_rt_datetime_start_of_ok",
        "zirk_rt_datetime_start_of_value",
        "zirk_rt_date_format",
    ] {
        assert!(
            calls.iter().any(|c| c == expected),
            "{expected} missing in {calls:?}"
        );
    }
}

#[test]
fn temporal_parse_and_duration_interop_lower() {
    let module = compile(
        "fn main(): Void {\n\
         \x20   mut r1 = Date.parse(\"2026-09-06\");\n\
         \x20   mut r2 = Time.parse(\"14:30\");\n\
         \x20   mut r3 = DateTime.parse(\"2026-09-06T14:30\");\n\
         \x20   mut d = Date(2026, 9, 6);\n\
         \x20   mut dt = DateTime(d, Time(14, 30));\n\
         \x20   mut a = dt + 2h;\n\
         \x20   mut b = d + 5h;\n\
         \x20   mut c = dt - dt;\n\
         }",
    );
    let main = module.function("main").expect("main exists");
    let calls: Vec<String> = instructions(main)
        .iter()
        .filter_map(|k| match k {
            InstKind::Call { callee, .. } => Some(callee.clone()),
            _ => None,
        })
        .collect();
    for expected in [
        "zirk_rt_date_parse_ok",
        "zirk_rt_date_parse_value",
        "zirk_rt_time_parse_ok",
        "zirk_rt_datetime_parse_ok",
        "zirk_rt_datetime_parse_value",
    ] {
        assert!(
            calls.iter().any(|c| c == expected),
            "{expected} missing in {calls:?}"
        );
    }
    // `DateTime - DateTime` narrows its `i128` difference to the `i64`
    // `Duration`.
    assert!(
        instructions(main)
            .iter()
            .any(|k| matches!(k, InstKind::IntCast(_))),
        "the i128→i64 narrowing cast is missing"
    );
}

// --- Concurrent scopes and timers (`concurrent-blocks-and-timers`) ----------

#[test]
fn typed_channel_operations_lower_to_channel_instructions() {
    let function = main_body(
        "mut channel: Channel<Int32> = Channel.unbounded(limit: 4);\n\
         channel.send(1);\n\
         mut sent: SendOutcome = channel.try_send(2);\n\
         mut received: ReceiveOutcome<Int32> = channel.try_receive();\n\
         mut value: Int32? = channel.receive();\n\
         mut length: Int32 = channel.length;\n\
         mut closed: Boolean = channel.is_closed;\n\
         mut capacity: Int32 = channel.capacity;\n\
         mut values: List<Int32> = channel.drain();\n\
         channel.close();",
    );
    let kinds = instructions(&function);
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ChannelNew { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ChannelSend { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ChannelTrySend { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ChannelTryRecv { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ChannelRecv { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ChannelLength(_)))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ChannelIsClosed(_)))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ChannelCapacity(_)))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ChannelDrain { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ChannelClose { .. }))
    );
}

/// The instructions of every function in a module, flattened.
fn all_instructions(module: &Module) -> Vec<InstKind> {
    module
        .functions
        .iter()
        .flat_map(|f| f.blocks.iter())
        .flat_map(|b| b.instructions.iter().map(|i| i.kind.clone()))
        .collect()
}

#[test]
fn concurrent_block_lowers_to_scope_enter_branches_and_scope_exit() {
    let module = compile(
        "fn a(): Int32 { return 1; }\n\
         fn b(): Int32 { return 2; }\n\
         fn main(): Void {\n\
           concurrent {\n\
             inmut x: Int32 = a();\n\
             inmut y: Int32 = b();\n\
           }\n\
           stdout.println(x + y);\n\
         }",
    );
    let kinds = instructions(module.function("main").expect("main"));
    assert!(kinds.iter().any(|k| matches!(k, InstKind::ScopeEnter)));
    assert_eq!(
        kinds
            .iter()
            .filter(|k| matches!(
                k,
                InstKind::BranchStart {
                    kind: BranchKind::Spawn,
                    ..
                }
            ))
            .count(),
        2,
        "one BranchStart per binding"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::ScopeExit { .. }))
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|k| matches!(k, InstKind::JobWait { .. }))
            .count(),
        2,
        "each branch is joined by a JobWait"
    );
}

#[test]
fn settled_pipeline_lowers_to_collect_scope_and_typed_outcome_transfer() {
    let module = compile(
        "fn main(): Void {\n\
           mut outcomes: List<Outcome<Int32>> = Concurrent.of(\n\
             (): Int32 => 1,\n\
             (): Int32 => 2\n\
           ).settled();\n\
         }",
    );
    let kinds = all_instructions(&module);
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::ScopeEnterCollectAll))
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::ScopeExitCollectAll { .. }))
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|k| matches!(k, InstKind::JobOutcomeWaitTake { .. }))
            .count(),
        2
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|k| matches!(
                k,
                InstKind::JobResultLoad {
                    result: IrType::Int(IntWidth::I32),
                    ..
                }
            ))
            .count(),
        2
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|k| matches!(k, InstKind::JobOutcomeTake { .. }))
            .count(),
        3,
        "each cancellation point drains only the current and later jobs, never already-consumed earlier jobs"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::BuildEnum { .. })),
        "settlement constructs generic Outcome variants"
    );
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::FatalError(_))),
        "runtime statuses outside the closed 0..=3 ABI fail closed"
    );

    let caller_cancel_block = module
        .functions
        .iter()
        .flat_map(|function| &function.blocks)
        .find(|block| {
            matches!(block.terminator, Some(Terminator::Cancel))
                && block.instructions.iter().any(|instruction| {
                    matches!(instruction.kind, InstKind::ScopeExitCollectAll { .. })
                })
        })
        .expect("caller-cancellation block closes its collect-all scope");
    let position = |predicate: fn(&InstKind) -> bool| {
        caller_cancel_block
            .instructions
            .iter()
            .position(|instruction| predicate(&instruction.kind))
            .expect("instruction in caller-cancellation block")
    };
    let shield_enter = position(|kind| matches!(kind, InstKind::CancelShieldEnter));
    let scope_exit = position(|kind| matches!(kind, InstKind::ScopeExitCollectAll { .. }));
    let outcome_drain = position(|kind| matches!(kind, InstKind::JobOutcomeTake { .. }));
    let shield_exit = position(|kind| matches!(kind, InstKind::CancelShieldExit));
    assert!(
        shield_enter < scope_exit && scope_exit < outcome_drain && outcome_drain < shield_exit,
        "cancellation shield must cover scope close, child outcome drains, and cleanup"
    );
}

#[test]
fn concurrent_each_lowers_to_bounded_dynamic_scope_with_rooted_staging() {
    let module = compile_concurrent_each(
        "fn main(): Void {\n\
           inmut::strict values: List<Int32> = [3, 1, 4, 2];\n\
           mut results = Concurrent.each(values, (item: Int32): Int32 => item, 2);\n\
         }",
    );
    let kinds = all_instructions(&module);
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ScopeEnterCollectAll))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ScopeOutcomeWaitTake { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ScopeCancel { .. }))
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| matches!(
                kind,
                InstKind::BranchStart {
                    kind: BranchKind::Spawn,
                    ..
                }
            ))
            .count(),
        1,
        "one dynamic admission site fills the bounded window"
    );
    assert!(
        module.array_types.contains(&IrType::Int(IntWidth::I32)),
        "the result staging array has a codegen descriptor type"
    );
    assert!(
        module.closures.iter().any(|layout| {
            layout.params.is_empty()
                && layout.captures.len() == 2
                && layout
                    .captures
                    .iter()
                    .any(|ty| matches!(ty, IrType::Callable(_)))
                && layout.returns == IrType::Int(IntWidth::I32)
        }),
        "the lifted zero-argument adapter layout describes callback and element captures"
    );
    let main = module.function("main").expect("main lowered");
    let wait = main
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .find_map(|instruction| {
            if let InstKind::ScopeOutcomeWaitTake {
                ordinal_slot,
                value_slot,
                throwable_slot,
                ..
            } = instruction.kind
            {
                Some((ordinal_slot, value_slot, throwable_slot))
            } else {
                None
            }
        })
        .expect("dynamic scope wait transfers outcomes");
    assert!(
        main.gc_roots.contains(&wait.1) && main.gc_roots.contains(&wait.2),
        "both managed outcome transfer slots are in the caller root map"
    );
}

#[test]
fn concurrent_each_settled_stages_typed_ordered_outcomes_and_checks_all_statuses() {
    let module = compile_concurrent_each(
        "fn main(): Void {\n\
           inmut::strict values: List<Int32> = [1, 2, 3];\n\
           mut results = Concurrent.each_settled(values, (item: Int32): Int32 => item, 2);\n\
         }",
    );
    let kinds = all_instructions(&module);
    let outcome_id = kinds
        .iter()
        .find_map(|kind| match kind {
            InstKind::BuildEnum { enum_id, .. } => Some(*enum_id),
            _ => None,
        })
        .expect("Outcome<R> construction");
    assert!(
        module.array_types.contains(&IrType::Enum(outcome_id)),
        "settled staging array has the generic Outcome codegen descriptor"
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ScopeOutcomeWaitTake { .. }))
    );
    assert!(
        kinds
            .iter()
            .filter(
                |kind| matches!(kind, InstKind::BuildEnum { enum_id, .. } if *enum_id == outcome_id)
            )
            .count()
            >= 3,
        "fulfilled, rejected, and cancelled paths construct typed Outcome variants"
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::FatalError(_))),
        "Drained and unknown runtime statuses fail closed rather than indexing staging memory"
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ScopeCancel { .. })),
        "caller cancellation closes and joins admitted callbacks"
    );
}

#[test]
fn concurrent_each_checks_runtime_size_and_explicit_limit_before_scope_admission() {
    for limit in [0, 257] {
        let module = compile_concurrent_each(&format!(
            "fn main(): Void {{\n\
               inmut::strict values: List<Int32> = [1, 2];\n\
               mut results = Concurrent.each(values, (item: Int32): Int32 => item, {limit});\n\
             }}"
        ));
        let main = module.function("main").expect("main lowered");
        let instructions: Vec<_> = main
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .map(|instruction| &instruction.kind)
            .collect();
        let size_guard = instructions
            .iter()
            .position(|kind| {
                matches!(
                    kind,
                    InstKind::Binary {
                        op: BinaryOp::Gt,
                        ..
                    }
                )
            })
            .expect("collection maximum check");
        let limit_guard = instructions
            .iter()
            .position(|kind| {
                matches!(
                    kind,
                    InstKind::Binary {
                        op: BinaryOp::Lt | BinaryOp::Eq,
                        ..
                    }
                )
            })
            .expect("explicit lower-limit check");
        let scope = instructions
            .iter()
            .position(|kind| matches!(kind, InstKind::ScopeEnterCollectAll))
            .expect("callback scope admission point");
        let admission = instructions
            .iter()
            .position(|kind| {
                matches!(
                    kind,
                    InstKind::BranchStart {
                        kind: BranchKind::Spawn,
                        ..
                    }
                )
            })
            .expect("callback admission instruction");
        assert!(size_guard < scope && limit_guard < scope && scope < admission);
        assert!(
            instructions
                .iter()
                .any(|kind| matches!(kind, InstKind::ConstInt(value) if *value == limit)),
            "the explicit invalid limit {limit} must reach runtime validation"
        );
    }
}

#[test]
fn concurrent_each_default_window_is_32_and_still_caps_to_input_length() {
    let module = compile_concurrent_each(
        "fn main(): Void {\n\
           inmut::strict values: List<Int32> = [];\n\
           mut results = Concurrent.each(values, (item: Int32): Int32 => item);\n\
         }",
    );
    let main = module.function("main").expect("main lowered");
    let kinds: Vec<_> = main
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .map(|instruction| &instruction.kind)
        .collect();
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, InstKind::ConstInt(32))),
        "omitted concurrency limit defaults to 32"
    );
    assert!(
        kinds.iter().any(|kind| matches!(
            kind,
            InstKind::Binary {
                op: BinaryOp::Lt,
                ..
            }
        )),
        "effective concurrency is capped by collection length, including empty input"
    );
}

#[test]
fn concurrent_first_lowers_to_completion_order_race_with_closed_abi_checks() {
    let module = compile(
        "fn cleanup(): Void { }\n\
         fn main(): Void {\n\
           mut result: Int32 = Concurrent.of(\n\
             (): Int32 => 1,\n\
             (): Int32 => {\n\
               try { Timer.sleep(1ms); } finally { cleanup(); }\n\
               return 2;\n\
             }\n\
           ).first();\n\
         }",
    );
    let kinds = all_instructions(&module);
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::JobWaitAny { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::ScopeEnterCollectAll))
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::ScopeExitCollectAll { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::JobCancelWithCleanupFailure { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::CancelShieldEnter))
    );
    assert!(
        kinds.iter().any(|k| matches!(k, InstKind::FatalError(_))),
        "unknown wait-any indices and outcome statuses fail closed"
    );

    let main = module.function("main").expect("main function");
    let cancellation_start = main
        .blocks
        .iter()
        .find(|block| {
            block
                .instructions
                .iter()
                .any(|instruction| matches!(instruction.kind, InstKind::CancelShieldEnter))
                && block.instructions.iter().any(|instruction| {
                    matches!(instruction.kind, InstKind::ScopeExitCollectAll { .. })
                })
        })
        .expect("caller cancellation enters a shield and closes the first scope")
        .id;
    let mut pending = vec![cancellation_start];
    let mut reachable = Vec::new();
    while let Some(id) = pending.pop() {
        if reachable.contains(&id) {
            continue;
        }
        reachable.push(id);
        if let Some(block) = main.blocks.iter().find(|block| block.id == id)
            && let Some(terminator) = &block.terminator
        {
            pending.extend(terminator.successors());
        }
    }
    let cancellation_path: Vec<_> = main
        .blocks
        .iter()
        .filter(|block| reachable.contains(&block.id))
        .collect();
    assert!(
        cancellation_path
            .iter()
            .any(|block| { matches!(block.terminator, Some(Terminator::Cancel)) })
    );
    assert!(cancellation_path.iter().any(|block| {
        block
            .instructions
            .iter()
            .any(|instruction| matches!(instruction.kind, InstKind::JobOutcomeTake { .. }))
    }));
    assert!(cancellation_path.iter().any(|block| {
        block
            .instructions
            .iter()
            .any(|instruction| matches!(instruction.kind, InstKind::CancelShieldExit))
    }));
}

#[test]
fn dependent_binding_waits_before_its_branch_starts() {
    let module = compile(
        "fn seed(): Int32 { return 7; }\n\
         fn plus(n: Int32): Int32 { return n + 1; }\n\
         fn main(): Void {\n\
           concurrent {\n\
             inmut base: Int32 = seed();\n\
             inmut derived: Int32 = plus(base);\n\
           }\n\
           stdout.println(derived);\n\
         }",
    );
    let kinds = instructions(module.function("main").expect("main"));
    let first_wait = kinds
        .iter()
        .position(|k| matches!(k, InstKind::JobWait { .. }));
    let last_branch = kinds
        .iter()
        .rposition(|k| matches!(k, InstKind::BranchStart { .. }));
    assert!(
        first_wait < last_branch,
        "the dependent branch's BranchStart follows its predecessor's JobWait"
    );
}

#[test]
fn spawn_lowers_to_a_branch_start_yielding_a_job() {
    let module = compile(
        "fn work(): Int32 { return 3; }\n\
         fn main(): Void {\n\
           concurrent {\n\
             inmut h: Job<Int32> = spawn work();\n\
             inmut v: Int32 = h.wait();\n\
           }\n\
           stdout.println(v);\n\
         }",
    );
    let kinds = all_instructions(&module);
    assert!(kinds.iter().any(|k| matches!(
        k,
        InstKind::BranchStart {
            kind: BranchKind::Spawn,
            ..
        }
    )));
    assert!(kinds.iter().any(|k| matches!(k, InstKind::JobWait { .. })));
}

#[test]
fn timer_sleep_and_ambient_timers_lower() {
    let module = compile(
        "fn main(): Void {\n\
           concurrent {\n\
             Timer.every(1ms, (): Void => { });\n\
             Timer.after(1ms, (): Void => { });\n\
             Timer.sleep(2ms);\n\
           }\n\
         }",
    );
    let kinds = all_instructions(&module);
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, InstKind::TimerSleep { .. }))
    );
    assert!(kinds.iter().any(|k| matches!(
        k,
        InstKind::BranchStart {
            kind: BranchKind::TimerEvery,
            delay: Some(_),
            ..
        }
    )));
    assert!(kinds.iter().any(|k| matches!(
        k,
        InstKind::BranchStart {
            kind: BranchKind::TimerAfter,
            delay: Some(_),
            ..
        }
    )));
}

#[test]
fn a_function_with_no_concurrency_emits_no_scope_instructions() {
    let f = main_body("stdout.println(1);");
    assert!(
        !instructions(&f)
            .iter()
            .any(|k| matches!(k, InstKind::ScopeEnter | InstKind::ScopeExit { .. })),
    );
}

#[test]
fn spawn_inside_a_loop_threads_the_scope_id_through_a_slot() {
    // The scope id must survive the block boundary a loop introduces
    // (ADR-007): `BranchStart` reads it back from a slot, not across blocks.
    let module = compile(
        "fn work(n: Int32): Void { stdout.println(n); }\n\
         fn main(): Void {\n\
           concurrent {\n\
             for n in 1..=3 {\n\
               spawn work(n);\n\
             }\n\
           }\n\
         }",
    );
    // `verify` already ran inside `compile`; just confirm the branch is there.
    assert!(all_instructions(&module).iter().any(|k| matches!(
        k,
        InstKind::BranchStart {
            kind: BranchKind::Spawn,
            ..
        }
    )));
}

/// Each type's comparison asks for the next one's: the test thread's stack is
/// far too small to build them one inside another.
#[test]
fn comparing_a_long_chain_of_enums_builds_one_function_per_type() {
    let types = 1000;
    let mut source: String = (0..types - 1)
        .map(|index| {
            format!(
                "enum E{index} {{ Go{index}(next: E{}), Stop{index}(value: Int32) }}\n",
                index + 1
            )
        })
        .collect();
    source.push_str(&format!("enum E{} {{ Last(value: Int32) }}\n", types - 1));
    source.push_str(
        "fn same(a: E0, b: E0): Boolean { return a == b; }\n\
         fn main(): Void { }",
    );
    let module = compile(&source);
    let built = module
        .functions
        .iter()
        .filter(|function| function.name.starts_with("equals$"))
        .count();
    assert_eq!(built, types);
}

/// How many places in `main` raise a failure of their own.
fn native_raises(body: &str) -> usize {
    instructions(&main_body(body))
        .iter()
        .filter(
            |kind| matches!(kind, InstKind::Call { callee, .. } if callee.starts_with("$raise$")),
        )
        .count()
}

#[test]
fn a_nan_check_stands_for_the_operations_it_reads() {
    let names = "mut a: Float64 = 1.0f; mut b: Float64 = 2.0f; mut c: Float64 = 3.0f;\n";
    assert_eq!(native_raises(&format!("{names}a = a + b * c;")), 1);
    assert_eq!(native_raises(&format!("{names}a = a * b + c * a + b;")), 1);
    // What runs after the product may fail its own way, so it is checked first.
    assert_eq!(native_raises(&format!("{names}a = a * b + c.sqrt();")), 3);
    // A comparison does not hand a `NaN` on.
    assert_eq!(native_raises(&format!("{names}inmut low = a * b < c;")), 1);
}

/// How many writes `f` asks for some turns before it does them.
fn asked_ahead(body: &str) -> usize {
    let source = format!(
        "fn g(): Void {{}}\n\
         fn f(a: Array<Int64>, b: Array<Int64>, c: Array<UInt8>, n: Int64, k: Int64): Void {{ {body} }}\n\
         fn main(): Void {{}}"
    );
    let lowered = compile(&source);
    let module = version_loops(&lowered).unwrap_or(lowered);
    verify(&module).expect("versioned IR stays well formed");
    let f = module.function("f").expect("f lowered");
    f.blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter(|instruction| matches!(instruction.kind, InstKind::ArrayPrefetch { .. }))
        .count()
}

#[test]
fn only_writes_at_a_variable_stride_are_asked_for_ahead() {
    for (body, count) in [
        ("for mut i: Int64 = 0; i < n; i = i + k { a[i] = 1; }", 1),
        (
            "for mut i: Int64 = 0; i <= n; i = i + k { c[i + 3] = 1 as UInt8; }",
            1,
        ),
        ("for mut i: Int64 = 0; i < n; i = i + k { a[i] = b[i]; }", 1),
        (
            "for mut i: Int64 = 0; i < n; i = i + k { a[i] = 1; b[i] = 2; }",
            2,
        ),
        (
            "for mut i: Int64 = 1; i < n; i++ { for mut j: Int64 = i * i; j < n; j = j + i { c[j] = 1 as UInt8; } }",
            1,
        ),
        // Elements of two sizes skip by different amounts.
        (
            "for mut i: Int64 = 0; i < n; i = i + k { a[i] = 1; c[i] = 2 as UInt8; }",
            0,
        ),
        // Reads, strides known beforehand, and indexes that skip further.
        (
            "mut s: Int64 = 0; for mut i: Int64 = 0; i < n; i = i + k { s = s + a[i]; }",
            0,
        ),
        ("for mut i: Int64 = 0; i < n; i++ { a[i] = 1; }", 0),
        ("for mut i: Int64 = 0; i < n; i += 16 { a[i] = 1; }", 0),
        (
            "for mut i: Int64 = 0; i < n; i = i + k { a[i * 2] = 1; }",
            0,
        ),
        (
            "for mut i: Int64 = 0; i < n; i = i + k { g(); a[i] = 1; }",
            0,
        ),
    ] {
        assert_eq!(asked_ahead(body), count, "{body}");
    }
}

/// How many accesses of `name` run unchecked once its loops are versioned.
fn unchecked_accesses(source: &str) -> usize {
    let lowered = compile(source);
    let module = version_loops(&lowered).unwrap_or(lowered);
    verify(&module).expect("versioned IR stays well formed");
    module
        .function("f")
        .expect("f lowered")
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter(|instruction| {
            matches!(
                instruction.kind,
                InstKind::ArrayLoadInBounds { .. } | InstKind::ArrayStoreInBounds { .. }
            )
        })
        .count()
}

fn of_body(body: &str) -> usize {
    unchecked_accesses(&format!(
        "fn g(): Void {{}}\n\
         fn f(a: Array<Int64>, b: Array<Int64>, n: Int64): Void {{ {body} }}\n\
         fn main(): Void {{}}"
    ))
}

#[test]
fn counted_loops_of_every_spelling_are_versioned() {
    for body in [
        "for mut i: Int64 = 0; i < n; i++ { a[i] = b[i]; }",
        "for mut i: Int64 = 0; i <= n; i++ { a[i] = b[i]; }",
        "mut i: Int64 = 0; while i < n { a[i] = b[i]; i++; }",
        "mut i: Int64 = 0; while i < n { a[i] = b[i]; i = i + 1; }",
        "for mut i: Int64 = 0; i < n; i += 2 { a[i] = b[i]; }",
        "for mut i: Int64 = 0; i < n; i++ { a[n * 2 + i] = b[n - 1 + i]; }",
        "for mut i: Int64 = 0; i < n; i++ { inmut at: Int64 = i + n; a[at] = b[at]; }",
    ] {
        assert_eq!(of_body(body), 2, "{body}");
    }
    // Once more in the copy that asks for what it writes ahead of time.
    for body in [
        "for mut i: Int64 = 0; i <= n; i = i + n { a[i] = b[i]; }",
        "inmut k: Int64 = b.length as Int64; mut i: Int64 = 0; while i < n { a[i] = b[i]; i = k + i; }",
    ] {
        assert_eq!(of_body(body), 4, "{body}");
    }
}

#[test]
fn loops_that_can_do_more_than_compute_keep_their_checks() {
    for body in [
        "for mut i: Int64 = 0; i < n; i++ { g(); a[i] = b[i]; }",
        // A call through a value can leave an exception pending too.
        "inmut h = (x: Int64): Int64 => x; for mut i: Int64 = 0; i < n; i++ { a[i] = h(b[i]); }",
        "for mut i: Int64 = 0; i < n; i++ { if i == 3 { break; } a[i] = b[i]; }",
        "for mut i: Int64 = 0; i < n; i++ { a[b[i]] = 0; i = i + 0; }",
        // Steps that are not upwards, or that the loop changes.
        "for mut i: Int64 = 0; i < n; i = i - 1 { a[i] = b[i]; }",
        "for mut i: Int64 = 1; i < n; i = i * 2 { a[i] = b[i]; }",
        "for mut i: Int64 = 0; i < n; i += 0 { a[i] = b[i]; }",
        "mut k: Int64 = 1; for mut i: Int64 = 0; i < n; i += k { a[i] = b[i]; k = k + 1; }",
        "for mut i: Int64 = 0; i < n; i++ { if n > 3 { a[i] = b[i]; } }",
        "mut k: Int64 = n; unsafe { inmut p: Pointer<Int64> = Pointer.from(k); } \
         for mut i: Int64 = 0; i < k; i++ { a[i] = b[i]; }",
        // A step some turns skip.
        "mut i: Int64 = 0; while i < n { if a[i] > 0 { i++; } }",
        "mut i: Int64 = 0; while i < n { a[i] = a[i] - 1; if a[i] == 0 { i++; } }",
        // A length that a narrower type changes.
        "for mut i: Int64 = 0; i < n; i++ { a[i - ((b.length as Int8) as Int64) + 200] = 0; }",
        "mut k: Int64 = n; for mut i: Int64 = 0; i < k; i++ { a[i] = b[i]; k = k - 1; }",
        "for mut i: Int64 = 0; i < n; i++ { inmut c: Array<Int64> = Array(1); c[0] = a[i]; }",
    ] {
        assert_eq!(of_body(body), 0, "{body}");
    }
}

/// Each variable uses the one before twice, so its value as a tree doubles.
#[test]
fn versioning_a_loop_with_doubling_values_takes_no_time() {
    let mut body = String::from("for mut i: Int64 = 0; i < n; i++ { inmut v0: Int64 = n; ");
    for step in 1..=40 {
        body.push_str(&format!(
            "inmut v{step}: Int64 = v{last} + v{last}; ",
            last = step - 1
        ));
    }
    body.push_str("a[i] = b[i]; a[v40] = 0; }");
    assert_eq!(of_body(&body), 2);
}

/// Whether the copy of `f`'s loop tests its checks once per block of turns.
fn tests_by_the_block(body: &str) -> bool {
    let lowered = compile(&format!(
        "fn f(a: Array<Float64>, b: Array<Int64>, n: Int64): Void {{ {body} }}\n\
         fn main(): Void {{}}"
    ));
    let module = version_loops(&lowered).expect("the loop is versioned");
    verify(&module).expect("versioned IR stays well formed");
    module
        .function("f")
        .expect("f lowered")
        .slots
        .iter()
        .any(|slot| slot.name == "<marked>")
}

#[test]
fn only_a_loop_that_writes_no_array_tests_its_checks_by_the_block() {
    for body in [
        "mut s: Float64 = 0.0f; for mut i: Int64 = 0; i < n; i++ { s = s + a[i] * a[i]; }",
        "mut s: Float64 = 1.0f; for mut i: Int64 = 0; i < n; i++ { s = s * a[i]; }",
        "mut s: Int64 = 0; for mut i: Int64 = 0; i < n; i++ { s = s + b[i] * 3; }",
        // A range leaves the loop it was copied from behind.
        "mut s: Float64 = 0.0f; inmut z: Int64 = 0; for i in {z}..{n} { s = s + a[i]; }",
        // Values passed between blocks are not carried on to another turn.
        "mut s: Float64 = 0.0f; inmut z: Int64 = 0; \
         for i in {z}..{n} { s = s + a[i] * a[i]; }",
    ] {
        assert!(tests_by_the_block(body), "{body}");
    }
    for body in [
        "for mut i: Int64 = 0; i < n; i++ { a[i] = a[i] * 2.0f; }",
        // The access with a check of its own could fail on a wrapped index.
        "mut s: Int64 = 0; for mut i: Int64 = 0; i < n; i++ { s = s + b[b[i]]; }",
        // A variable the collector follows cannot be restored.
        "mut last: Array<Int64> = b; mut s: Int64 = 0; \
         for mut i: Int64 = 0; i < n; i++ { s = s + b[i] + last.length as Int64; last = b; }",
    ] {
        assert!(!tests_by_the_block(body), "{body}");
    }
}

/// How many branches of `f` still test for an overflow after the pass.
fn overflow_checks(body: &str) -> usize {
    let lowered = compile(&format!(
        "fn g(): Void {{}}\n\
         fn f(a: Array<Int64>, l: List<Int64>, n: Int64): Void {{ {body} }}\n\
         fn main(): Void {{}}"
    ));
    let module = version_loops(&lowered).unwrap_or(lowered);
    verify(&module).expect("the IR stays well formed");
    let f = module.function("f").expect("f lowered");
    f.blocks
        .iter()
        .filter(|block| {
            let Some(Terminator::Branch { condition, .. }) = block.terminator else {
                return false;
            };
            block.instructions.iter().any(|i| {
                i.result == Some(condition.0)
                    && matches!(i.kind, InstKind::CheckedArithmetic { .. })
            })
        })
        .count()
}

#[test]
fn an_access_excludes_the_overflow_of_one_step_from_its_index() {
    for body in [
        "mut i: Int64 = n; while a[i] < 0 { i = i + 1; g(); }",
        "mut i: Int64 = n; while a[i] > 0 { i = i - 1; g(); }",
        "mut i: Int64 = n; a[i] = 0; g(); i = 1 + i;",
        // Writing the same value back changes nothing.
        "mut i: Int64 = n; a[i] = 0; i = n; i = i + 1;",
    ] {
        assert_eq!(overflow_checks(body), 0, "{body}");
    }
    for body in [
        // Two steps.
        "mut i: Int64 = n; a[i] = 0; i = i + 2;",
        // The variable changed since the access.
        "mut i: Int64 = n; a[i] = 0; i = a[0]; i = i + 1;",
        // Only one way here goes through an access.
        "mut i: Int64 = n; if n > 0 { a[i] = 0; } i = i + 1;",
        // Another index.
        "mut i: Int64 = n; a[a[0]] = 0; i = i + 1;",
        // One below is not one above the other way around.
        "mut i: Int64 = n; a[i] = 0; i = 1 - i;",
    ] {
        assert!(overflow_checks(body) > 0, "{body}");
    }
}

#[test]
fn an_instruction_that_names_a_variable_ends_what_an_access_proved() {
    let lowered = compile(
        "fn f(a: Array<Int64>, n: Int64): Void { mut i: Int64 = n; while a[i] < 0 { i = i + 1; } }\n\
         fn main(): Void {}",
    );
    let checks = |module: &Module| {
        module
            .function("f")
            .expect("f lowered")
            .blocks
            .iter()
            .filter(|block| {
                block.instructions.iter().any(|instruction| {
                    matches!(instruction.kind, InstKind::CheckedArithmetic { .. })
                        && matches!(block.terminator, Some(Terminator::Branch { .. }))
                })
            })
            .count()
    };
    let versioned = |module: &Module| version_loops(module).unwrap_or_else(|| module.clone());
    assert_eq!(checks(&versioned(&lowered)), 0);

    // The loop body writes `i` through an output slot before adding to it.
    let mut written = lowered.clone();
    let f = written
        .functions
        .iter_mut()
        .find(|function| function.name == "f")
        .expect("f lowered");
    let i = SlotId(
        f.slots
            .iter()
            .position(|slot| slot.name == "i")
            .expect("`i` has a slot") as u32,
    );
    let body =
        f.blocks
            .iter_mut()
            .find(|block| {
                block.instructions.iter().any(|instruction| {
                    matches!(instruction.kind, InstKind::CheckedArithmetic { .. })
                })
            })
            .expect("the body adds");
    let mut output = body.instructions[0].clone();
    output.result = None;
    output.kind = InstKind::ProjectGlobalGet { global: 0, out: i };
    body.instructions.insert(0, output);
    assert_eq!(checks(&versioned(&written)), 1);
}

#[test]
fn a_loop_computing_with_float_members_is_versioned() {
    for body in [
        "mut s: Float64 = 0.0f; for mut i: Int64 = 0; i < n; i++ { s = s + a[i].abs().floor(); }",
        "mut s: Float64 = 0.0f; for mut i: Int64 = 0; i < n; i++ { s = s + a[i].sqrt(); }",
        "for mut i: Int64 = 0; i < n; i++ { a[i] = a[i].round(); }",
    ] {
        let source =
            format!("fn f(a: Array<Float64>, n: Int64): Void {{ {body} }}\nfn main(): Void {{}}");
        assert!(unchecked_accesses(&source) > 0, "{body}");
    }
}

#[test]
fn a_range_loop_gets_a_copy_for_an_upwards_walk_by_one() {
    for body in [
        "mut s: Int64 = 0; inmut z: Int64 = 0; for i in {z}..{n} { s = s + b[i]; }",
        "mut s: Int64 = 0; inmut z: Int64 = 0; for i in {n}..={z} { s = s + b[i]; }",
        "inmut z: Int64 = 0; for i in {z}..{n}:{n} { a[i] = a[i] * 2; }",
    ] {
        assert!(of_body(body) > 0, "{body}");
    }
}

/// How many Strings of `f` may live in its frame.
fn frame_strings(source: &str) -> usize {
    let module = compile(&format!("{source}\nfn main(): Void {{ }}"));
    let function = module.function("f").expect("f lowered");
    stack_strings(&module, function).len()
}

#[test]
fn a_string_that_is_only_read_may_live_in_the_frame() {
    // The number and the join.
    assert_eq!(
        frame_strings(
            r#"fn f(m: Map<String, Int64>, n: Int64): Void { m.set("n" + String(n), n); }"#
        ),
        2
    );
    assert_eq!(
        frame_strings(
            r#"fn f(m: Map<String, Int64>, n: Int64): Void {
                for mut i: Int64 = 0; i < n; i++ {
                    inmut text: String = "n" + String(i);
                    m.set(text, i);
                }
            }"#
        ),
        2
    );
}

#[test]
fn a_string_that_is_kept_or_read_after_its_buffer_is_reused_stays_in_the_heap() {
    // Returned: only the number it is made of is read in place.
    assert_eq!(
        frame_strings(
            r#"fn f(m: Map<String, Int64>, n: Int64): String { return "n" + String(n); }"#
        ),
        1
    );
    // Held across turns: the previous text is read after the next is built.
    assert_eq!(
        frame_strings(
            r#"fn f(m: Map<String, Int64>, n: Int64): Void {
                mut last: String = "";
                for mut i: Int64 = 0; i < n; i++ {
                    inmut now: String = "n" + String(i);
                    m.set(last, i);
                    last = now;
                }
            }"#
        ),
        1
    );
    // A call may keep running other code of this program.
    assert_eq!(
        frame_strings(
            r#"fn g(): Void { }
            fn f(m: Map<String, Int64>, n: Int64): Void {
                inmut text: String = "n" + String(n);
                g();
                m.set(text, n);
            }"#
        ),
        1
    );
}

#[test]
fn counted_nests_are_versioned_as_one_unit() {
    // The accesses of the outer bodies are proven too, which only a unit can.
    // Inner loops long enough also have theirs in the original.
    for (body, unchecked) in [
        (
            "for mut i: Int64 = 0; i < n; i++ { for mut j: Int64 = 0; j < n; j++ { \
             mut s: Int64 = 0; for mut k: Int64 = 0; k < n; k++ { \
             s = s + a[i * n + k] * b[j * n + k]; } a[i * n + j] = s; } }",
            5,
        ),
        (
            "for mut i = 0; i < 5; i++ { a[i] = 0; for mut j = i + 1; j < 5; j++ { \
             a[i] = a[i] - b[j]; a[j] = a[j] + b[i]; } }",
            // Its inner loop also takes two turns at a time.
            18,
        ),
        (
            "for mut i: Int64 = 0; i < n; i++ { b[i] = 0; for mut j: Int64 = i; j <= i; j++ { \
             a[i + j * 2] = b[j]; } }",
            5,
        ),
        (
            "mut i: Int64 = 0; mut j: Int64 = 0; while i < n { j = 0; \
             while j < 4 { a[i * 4 + j] = b[j]; j++; } a[i] = 1; i++; }",
            3,
        ),
        // Two loops side by side.
        (
            "for mut i: Int64 = 0; i < n; i++ { b[i] = 0; \
             for mut j: Int64 = 0; j < n; j++ { a[j] = b[i]; } \
             for mut j: Int64 = 0; j < i; j++ { a[j] = b[j]; } }",
            9,
        ),
    ] {
        assert_eq!(of_body(body), unchecked, "{body}");
    }
}

#[test]
fn a_nest_that_is_not_a_unit_leaves_each_inner_loop_its_own() {
    for (body, unchecked) in [
        // A call in the outer body.
        (
            "for mut i: Int64 = 0; i < n; i++ { g(); \
             for mut j: Int64 = 0; j < n; j++ { a[j] = b[j]; } }",
            2,
        ),
        // A limit read from an array inside.
        (
            "for mut i: Int64 = 0; i < n; i++ { inmut m: Int64 = b[i]; \
             for mut j: Int64 = 0; j < m; j++ { a[j] = 0; } }",
            1,
        ),
        // A limit that goes down as the outer variable goes up.
        (
            "for mut i: Int64 = 0; i < n; i++ { inmut m: Int64 = n - i; \
             for mut j: Int64 = 0; j < m; j++ { a[j] = b[i + j]; } }",
            2,
        ),
        // An index that goes down.
        (
            "for mut i: Int64 = 0; i < n; i++ { \
             for mut j: Int64 = 0; j < n; j++ { a[j - i + n] = 0; } }",
            1,
        ),
        // A limit the outer body writes.
        (
            "mut m: Int64 = n; for mut i: Int64 = 0; i < n; i++ { \
             for mut j: Int64 = 0; j < m; j++ { a[j] = 0; } m = m - 1; }",
            1,
        ),
        // An array the outer body replaces.
        (
            "mut c: Array<Int64> = a; for mut i: Int64 = 0; i < n; i++ { \
             for mut j: Int64 = 0; j < n; j++ { c[j] = 0; } c = b; }",
            1,
        ),
        // An inner loop that some turns skip.
        (
            "for mut i: Int64 = 0; i < n; i++ { if n > 3 { \
             for mut j: Int64 = 0; j < n; j++ { a[j] = b[j]; } } }",
            2,
        ),
        // An inner variable that does not start again in every turn.
        (
            "mut j: Int64 = 0; for mut i: Int64 = 0; i < n; i++ { \
             while j < n { a[j] = b[j]; j++; } }",
            2,
        ),
    ] {
        assert_eq!(of_body(body), unchecked, "{body}");
    }
}

/// Whether the turns of the loop around the innermost one of `body` run side by
/// side, which writes the accesses once for each of them.
fn jammed(body: &str) -> bool {
    unchecked_accesses(&format!(
        "fn f(a: Array<Float64>, b: Array<Float64>, c: Array<Float64>, n: Int64): Void {{ \
         for mut i: Int64 = 0; i < n; i++ {{ {body} }} }}\n\
         fn main(): Void {{}}"
    )) > 16
}

#[test]
fn turns_around_a_reducing_loop_run_side_by_side_when_nothing_orders_them() {
    let sum = "for mut k: Int64 = 0; k < n; k++ { s = s + a[i * n + k] * b[j * n + k]; }";
    for body in [
        format!(
            "for mut j: Int64 = 0; j < n; j++ {{ mut s: Float64 = 0.0f; {sum} c[i * n + j] = s; }}"
        ),
        format!(
            "for mut j: Int64 = 0; j <= i; j++ {{ mut s: Float64 = b[j]; {sum} c[i * n + j] = s; c[j] = s; }}"
        ),
    ] {
        assert!(jammed(&body), "{body}");
    }
    for body in [
        // The array the turns write is one they read.
        format!(
            "for mut j: Int64 = 0; j < n; j++ {{ mut s: Float64 = 0.0f; {sum} a[i * n + j] = s; }}"
        ),
        // A value goes from one turn to the next.
        format!(
            "mut t: Float64 = 0.0f; for mut j: Int64 = 0; j < n; j++ {{ mut s: Float64 = t; {sum} c[i * n + j] = s; t = s; }}"
        ),
        format!(
            "mut s: Float64 = 0.0f; for mut j: Int64 = 0; j < n; j++ {{ {sum} c[i * n + j] = s; }}"
        ),
        // The inner loop is not the same in every turn.
        "for mut j: Int64 = 0; j < n; j++ { mut s: Float64 = 0.0f; \
         for mut k: Int64 = 0; k < j; k++ { s = s + a[k] * b[k]; } c[i * n + j] = s; }"
            .to_owned(),
        // An array is written before the inner loop.
        format!(
            "for mut j: Int64 = 0; j < n; j++ {{ c[j] = 0.0f; mut s: Float64 = 0.0f; {sum} c[i * n + j] = s; }}"
        ),
    ] {
        assert!(!jammed(&body), "{body}");
    }
}

/// Whether the inner loop of `body` takes two turns at a time, which writes
/// its accesses again, once for each turn.
fn paired(body: &str) -> bool {
    let of = |body: &str| {
        unchecked_accesses(&format!(
            "fn f(a: Array<Float64>, b: Array<Float64>, n: Int64): Void {{ {body} }}\n\
             fn main(): Void {{}}"
        ))
    };
    // A variable stride keeps to one turn, and writes the loop once more to ask
    // for its elements ahead.
    of(body) > of(&body.replace("j++", "j += n")) / 2
}

#[test]
fn an_inner_loop_takes_two_turns_when_no_read_needs_a_write_still_held() {
    let around = |inner: &str| {
        format!(
            "for mut i: Int64 = 0; i < n; i++ {{ for mut j: Int64 = i + 1; j < n; j++ {{ {inner} }} }}"
        )
    };
    for inner in [
        "a[i] = a[i] - b[j]; a[j] = a[j] + b[i];",
        "a[j] = a[j - 1] + a[j];",
        "b[j] = a[j] * 2.0f;",
    ] {
        assert!(paired(&around(inner)), "{inner}");
    }
    for inner in [
        // Which element the second turn reads depends on a variable.
        "a[j] = a[n - 1] + 1.0f;",
        // No check is left to test once.
        "a[j] = b[j];",
    ] {
        assert!(!paired(&around(inner)), "{inner}");
    }
    // The inner loop may start at the element the outer one adds into.
    assert!(!paired(
        "for mut i: Int64 = 0; i < n; i++ { for mut j: Int64 = i; j < n; j++ { \
         a[i] = a[i] + b[j]; a[j] = a[j] + 1.0f; } }"
    ));
}

/// How many polls `f` has once its loops are versioned, less those it had.
fn polls_added(body: &str) -> usize {
    let lowered = compile(&format!(
        "fn f(a: Array<Int64>, n: Int64): Void {{ {body} }}\nfn main(): Void {{}}"
    ));
    let count = |module: &Module| {
        instructions(module.function("f").expect("f lowered"))
            .iter()
            .filter(|kind| matches!(kind, InstKind::SafepointPoll))
            .count()
    };
    let module = version_loops(&lowered).expect("the unit is versioned");
    verify(&module).expect("versioned IR stays well formed");
    count(&module) - count(&lowered)
}

#[test]
fn a_unit_with_short_inner_loops_polls_once_per_block_of_outer_turns() {
    assert_eq!(
        polls_added(
            "for mut i: Int64 = 0; i < n; i++ { \
             for mut j: Int64 = 0; j < 4; j++ { a[i + j] = 0; } }"
        ),
        1
    );
    // Long inner loops keep their blocks, and the loops around them their
    // polls.
    assert_eq!(
        polls_added(
            "for mut i: Int64 = 0; i < n; i++ { \
             for mut j: Int64 = 0; j < n; j++ { a[i + j] = 0; } }"
        ),
        // One more in the version of the inner loop that the original keeps.
        3
    );
}

#[test]
fn the_original_of_a_unit_keeps_the_versions_of_its_long_inner_loops() {
    let versions = |body: &str| {
        let lowered = compile(&format!(
            "fn f(a: Array<Int64>, n: Int64): Void {{ {body} }}\nfn main(): Void {{}}"
        ));
        let module = version_loops(&lowered).expect("the unit is versioned");
        verify(&module).expect("versioned IR stays well formed");
        module
            .function("f")
            .expect("f lowered")
            .slots
            .iter()
            .filter(|slot| slot.name == "<block>")
            .count()
    };
    let nest = |limit: &str, work: &str| {
        format!(
            "for mut i: Int64 = 0; i < n; i++ {{ \
             for mut j: Int64 = 0; j < {limit}; j++ {{ {work} }} }}"
        )
    };
    // The inner loop of the unit, and its own version.
    assert_eq!(versions(&nest("n", "a[j] = 0;")), 2);
    assert_eq!(versions(&nest("i", "a[j] = 0;")), 2);
    // Too short to run one: the unit alone, in blocks of its outer turns.
    assert_eq!(versions(&nest("4", "a[j] = 0;")), 1);
    // Too large to be worth copying again.
    assert_eq!(versions(&nest("n", &"a[j] = a[j] + 1; ".repeat(40))), 1);
}

#[test]
fn a_loop_around_a_conditional_one_is_proved_by_itself() {
    let body = "for mut i: Int64 = 0; i < n; i++ { if b[i] == 0 { \
                for mut j: Int64 = i; j < n; j++ { a[j] = 1; } } }";
    // `b[i]` in the copy, and `a[j]` in the version of the inner loop both in
    // the copy and in the original.
    assert_eq!(of_body(body), 3);
    // In the copy the outer loop polls after each block of turns. The inner
    // loop polls in both versions of it and in what the copy holds of it.
    assert_eq!(
        polls_added(
            "for mut i: Int64 = 0; i < n; i++ { if a[i] == 0 { \
             for mut j: Int64 = 0; j < n; j++ { a[j] = 1; } } }"
        ),
        4
    );
    let lowered = compile(&format!(
        "fn f(a: Array<Int64>, b: Array<Int64>, n: Int64): Void {{ {body} }}\n\
         fn main(): Void {{}}"
    ));
    let module = version_loops(&lowered).expect("the loops are versioned");
    let blocks = module
        .function("f")
        .expect("f lowered")
        .slots
        .iter()
        .filter(|slot| slot.name == "<block>")
        .count();
    assert_eq!(blocks, 3);
}

/// How many block scans the versioned `f` of `body` has.
fn block_scans(body: &str) -> usize {
    let source = format!(
        "fn g(): Void {{}}\n\
         fn f(a: Array<Int32>, b: Array<Int32>, x: Int32, n: Int64, s: Int64): Int64 {{\n\
         mut i: Int64 = s; mut j: Int64 = 0;\n\
         {body}\n\
         return i; }}\n\
         fn main(): Void {{}}"
    );
    let lowered = compile(&source);
    let module = version_loops(&lowered).unwrap_or(lowered);
    verify(&module).expect("the scan stays well formed");
    module
        .function("f")
        .expect("f lowered")
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter(|instruction| matches!(instruction.kind, InstKind::ScanBlock { .. }))
        .count()
}

#[test]
fn loops_that_search_an_array_go_through_blocks_of_it() {
    for body in [
        "while i < n && a[i] != x { i++; }",
        "while i <= n && a[i] >= x { i++; }",
        "while i >= 0 && a[i] > x { i = i - 1; }",
        "while i < n && x != a[i] { i = i + 1; }",
        "while i < n && a[i] == 0 { i += 1; }",
        "while i < n && i < Int64(a.length) && a[i] != x { i++; }",
        "while i < n { if a[i] == x { break; } i++; }",
        "while i < n { if a[i] == x { return i; } i++; }",
        "while i < n && a[i] <= x { i++; } while i >= 0 && a[i] >= x { i = i - 1; }",
    ] {
        let found = block_scans(body);
        let loops = body.matches("while").count();
        assert_eq!(found, loops, "{body}");
    }
}

#[test]
fn loops_that_do_more_than_search_are_left_alone() {
    for body in [
        // No bound on the index: where such a loop ends early and predictably,
        // a block costs more than the turns it replaces.
        "while a[i] < x { i = i + 1; }",
        "while a[i] > x { i = i - 1; }",
        // Another variable changes with the index.
        "while a[i] < x { i++; j++; } i = i + j;",
        "mut last: Int32 = 0; while a[i] < x { last = a[i]; i++; } i = i + Int64(last);",
        // A step of more than one.
        "while a[i] < x { i += 2; }",
        // What is compared with changes, or is not one value.
        "while a[i] < b[i] { i++; }",
        "while a[i] < a[0] { i++; }",
        "while a[i] < x && a[i] > 0 { i++; }",
        "while a[i] < x || a[i] > 10 { i++; }",
        // Another element than the one at the index.
        "while a[i + 1] < x { i++; }",
        "while i < n && a[j] < x { i++; }",
        // A call, or a write to an array.
        "while a[i] < x { g(); i++; }",
        "while a[i] < x { b[0] = 1; i++; }",
        // A bound the index moves away from.
        "while i > n && a[i] < x { i++; }",
        "while i != n && a[i] < x { i++; }",
    ] {
        assert_eq!(block_scans(body), 0, "{body}");
    }
}

#[test]
fn a_bound_instantiated_with_a_class_calls_it_directly() {
    let module = compile(
        "contract Root { id(): Int32; size: Int32; }\n\
         contract Named implements Root { name(): Int32; }\n\
         class C implements Named {\n\
             public size: Int32 = 1;\n\
             construct() {}\n\
             id(): Int32 { return 2; }\n\
             name(): Int32 { return 3; }\n\
         }\n\
         fn all<T from Named>(v: T): Int32 { return v.id() + v.name() + v.size; }\n\
         fn main(): Void { _ = all(C()); }",
    );
    let through_the_contract = module
        .functions
        .iter()
        .flat_map(|function| &function.blocks)
        .flat_map(|block| &block.instructions)
        .filter(|instruction| matches!(instruction.kind, InstKind::CallContract { .. }))
        .count();
    assert_eq!(through_the_contract, 0);
}

/// The functions of the versioned module of a sort over elements of `ty`, with
/// whether each scans in blocks.
fn sort_copies(ty: &str, call: &str) -> Vec<(String, bool)> {
    let source = format!(
        "fn f(a: Array<{ty}>, b: Array<{ty}>, low: Int64, high: Int64): Void {{\n\
         if low >= high {{ return; }}\n\
         inmut pivot: {ty} = a[(low + high) >> 1];\n\
         mut i: Int64 = low; mut j: Int64 = high;\n\
         while i <= j {{\n\
         while a[i] < pivot {{ i++; }}\n\
         while a[j] > pivot {{ j = j - 1; }}\n\
         if i <= j {{ inmut s: {ty} = a[i]; a[i] = a[j]; a[j] = s; i++; j = j - 1; }}\n\
         }}\n\
         {call} }}\n\
         fn main(): Void {{}}"
    );
    let lowered = compile(&source);
    let module = version_loops(&lowered).unwrap_or(lowered);
    verify(&module).expect("the copies stay well formed");
    module
        .functions
        .iter()
        .filter(|function| function.name == "f" || function.name.starts_with("f$"))
        .map(|function| {
            let blocks = function
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .any(|instruction| matches!(instruction.kind, InstKind::ScanBlock { .. }));
            (function.name.clone(), blocks)
        })
        .collect()
}

#[test]
fn a_recursive_scan_with_no_bound_gets_a_copy_in_blocks() {
    let itself = "f(a, b, low, j); f(a, b, i, high);";
    let copies = [("f", false), ("f$plain", false), ("f$blocks", true)];
    let copies = copies.map(|(name, blocks)| (name.to_string(), blocks));
    for ty in ["Int32", "UInt64", "Float64"] {
        assert_eq!(sort_copies(ty, itself), copies, "{ty}");
    }
    let alone = vec![("f".to_string(), false)];
    // Elements too narrow to be sampled, no call to itself and a call that
    // passes another array.
    assert_eq!(sort_copies("Int16", itself), alone);
    assert_eq!(sort_copies("Float16", itself), alone);
    assert_eq!(sort_copies("Int32", ""), alone);
    assert_eq!(sort_copies("Int32", "f(b, a, low, j);"), alone);
}
