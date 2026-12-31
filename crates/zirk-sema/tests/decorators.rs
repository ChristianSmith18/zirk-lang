use zirk_diagnostics::{DiagnosticSink, SourceFile, SourceMap};
use zirk_lexer::tokenize;
use zirk_parser::parse;
use zirk_sema::{check, codes};

fn checked(source_text: &str) -> (zirk_sema::CheckedProgram, DiagnosticSink) {
    let mut sources = SourceMap::new();
    let file = sources.add(SourceFile::new("decorators.zrk", source_text));
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(sources.file(file), &mut sink);
    let parsed = parse(sources.file(file), &tokens, &mut sink);
    assert!(
        !sink.has_errors(),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );
    let checked = check(&mut sources, &parsed, &mut sink);
    (checked, sink)
}

#[test]
fn unexpanded_declarations_and_applications_fail_closed_before_runtime_checking() {
    let (checked, sink) = checked(
        "fn dec Mark() { function(target) {} }\n\
         @Mark fn main(): Void { Mark(); }",
    );
    assert!(
        sink.diagnostics()
            .iter()
            .any(|diagnostic| { diagnostic.code == codes::DECORATOR_NOT_EXPANDED })
    );
    assert!(
        sink.diagnostics()
            .iter()
            .any(|diagnostic| { diagnostic.code == codes::UNDECLARED_NAME })
    );
    assert!(!checked.functions.contains_key("Mark"));
}

#[test]
fn decorator_target_and_context_names_cannot_be_stored_assigned_returned_or_called_at_runtime() {
    let (_, sink) = checked(
        "fn store(): Void { mut saved: Dynamic = target; target = saved; }\n\
         fn leak(): Dynamic { return builder; }\n\
         fn invoke(): Void { context(); }\n\
         fn main(): Void {}",
    );
    let undeclared = sink
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.code == codes::UNDECLARED_NAME)
        .count();
    assert!(
        undeclared >= 4,
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );
}

#[test]
fn decorator_only_pseudo_types_are_not_ordinary_value_types() {
    use zirk_ast::DecoratorTargetKind;
    use zirk_diagnostics::Span;
    use zirk_sema::{DecoratorOnlyType, DecoratorOnlyValue};

    let target = DecoratorOnlyValue::new(
        DecoratorOnlyType::Target(DecoratorTargetKind::Function),
        Span::new(4, 10),
    );
    assert_eq!(
        target.ty(),
        DecoratorOnlyType::Target(DecoratorTargetKind::Function)
    );
    assert_eq!(target.span(), Span::new(4, 10));
    // `DecoratorOnlyValue` deliberately has no conversion into `Type` or
    // `ConstValue`; those conversions would make metadata storable at runtime.
}

#[test]
fn decorator_names_resolve_forward_and_arguments_match_named_and_positional_schemas() {
    let source_text = "@Typed(1, label: \"ok\") fn valid(): Void {}\n\
        @Typed(\"wrong\", label: 1) fn wrong_types(): Void {}\n\
        @Typed(1) fn missing(): Void {}\n\
        @Typed(1, absent: \"x\") fn unknown_name(): Void {}\n\
        @Typed(1, label: \"x\", 2) fn extra(): Void {}\n\
        fn dec Typed(level: Int32, label: String) { function(target) {} }\n\
        fn main(): Void {}";
    let (checked, sink) = checked(source_text);
    let diagnostic_codes = sink
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.code)
        .collect::<Vec<_>>();
    assert!(diagnostic_codes.contains(&codes::DECORATOR_ARGUMENT_TYPE));
    assert!(diagnostic_codes.contains(&codes::DECORATOR_ARGUMENT_COUNT));
    assert!(diagnostic_codes.contains(&codes::DECORATOR_ARGUMENT_NAME));
    assert_eq!(checked.decorator_declarations.len(), 1);
    assert_eq!(checked.decorator_declarations[0].parameters.len(), 2);
    assert_eq!(checked.decorator_applications.len(), 5);
    assert_eq!(checked.decorator_applications[0].decorator_name, "Typed");
    assert_eq!(
        checked.decorator_applications[0].arguments[0].ty,
        zirk_sema::Type::INT32
    );
    assert_eq!(
        checked.decorator_applications[0].arguments[1].ty,
        zirk_sema::Type::STRING
    );
    assert!(!checked.functions.contains_key("Typed"));
}

#[test]
fn all_five_target_contexts_are_bound_to_their_matching_declarations() {
    let (checked, sink) = checked(
        "@Everything(1) class User {\n\
             @Everything(2) id: Int32;\n\
             @Everything(3) read(@Everything(4) index: Int32): Void {}\n\
             construct(@Everything(5) initial: Int32) {}\n\
         }\n\
         @Everything(6) fn run(@Everything(7) value: Int32): Void {}\n\
         fn dec Everything(value: Int32) {\n\
             class(target) {}\n\
             attribute(target) {}\n\
             function(target) {}\n\
             method(target) {}\n\
             parameter(target) {}\n\
         }\n\
         fn main(): Void {}",
    );
    let target_kinds = checked
        .decorator_applications
        .iter()
        .map(|application| application.target_kind)
        .collect::<Vec<_>>();
    assert_eq!(target_kinds.len(), 7);
    for kind in [
        zirk_ast::DecoratorTargetKind::Class,
        zirk_ast::DecoratorTargetKind::Attribute,
        zirk_ast::DecoratorTargetKind::Function,
        zirk_ast::DecoratorTargetKind::Method,
        zirk_ast::DecoratorTargetKind::Parameter,
    ] {
        assert!(target_kinds.contains(&kind), "missing target {kind:?}");
    }
    assert!(
        !sink
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == codes::DECORATOR_WRONG_TARGET)
    );
}

#[test]
fn lambda_parameters_are_collected_as_parameter_targets() {
    let (checked, sink) = checked(
        "fn main(): Void { let callback = (@Bind value: Int32): Void => {}; }\n\
         fn dec Bind() { parameter(target) {} }",
    );
    let application = checked
        .decorator_applications
        .iter()
        .find(|application| application.decorator_name == "Bind")
        .expect("lambda parameter decorator is resolved");
    assert_eq!(
        application.target_kind,
        zirk_ast::DecoratorTargetKind::Parameter
    );
    assert_eq!(application.target_name, "value");
    assert!(
        !sink
            .diagnostics()
            .iter()
            .any(|diagnostic| { diagnostic.code == codes::DECORATOR_WRONG_TARGET })
    );
}

#[test]
fn a_promoted_parameter_is_also_a_field_for_its_decorators() {
    use zirk_ast::DecoratorTargetKind::{Attribute, Parameter};
    let (checked, sink) = checked(
        "class Item {\n\
             construct(@Both @Field public name: String, @Both plain: String) {}\n\
         }\n\
         fn dec Both() requires decorators [Field] { parameter(target) {} attribute(target) {} }\n\
         fn dec Field() { attribute(target) {} }\n\
         fn main(): Void {}",
    );
    let found = checked
        .decorator_applications
        .iter()
        .map(|item| (item.decorator_name.as_str(), item.target_kind))
        .collect::<Vec<_>>();
    assert_eq!(
        found,
        [
            ("Both", Parameter),
            ("Both", Attribute),
            ("Field", Attribute),
            ("Both", Parameter),
        ]
    );
    // Only the parameter without a field lacks the decorator it requires.
    let missing = sink
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.code == codes::DECORATOR_DEPENDENCY)
        .count();
    assert_eq!(missing, 1);
}

#[test]
fn a_field_decorator_needs_a_parameter_that_declares_a_field() {
    for (parameter, target) in [
        ("@Field name: String", "attribute"),
        ("@OnClass public name: String", "class"),
    ] {
        let name = if target == "class" {
            "OnClass"
        } else {
            "Field"
        };
        let (_, sink) = checked(&format!(
            "class Item {{ construct({parameter}) {{}} }}\n\
             fn dec {name}() {{ {target}(target) {{}} }}\n\
             fn main(): Void {{}}"
        ));
        let wrong = sink
            .diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.code == codes::DECORATOR_WRONG_TARGET)
            .count();
        assert_eq!(wrong, 1, "{parameter}");
    }
}

#[test]
fn a_resolved_decorator_rejects_a_target_kind_it_does_not_declare() {
    let (_, sink) = checked(
        "@ClassOnly fn run(): Void {}\n\
         fn dec ClassOnly() { class(target) {} }\n\
         fn main(): Void {}",
    );
    assert!(
        sink.diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == codes::DECORATOR_WRONG_TARGET)
    );
}

#[test]
fn decorator_import_aliases_require_shared_declarations_and_explicit_imports() {
    let mut sources = SourceMap::new();
    let main_file = sources.add(SourceFile::new(
        "main.zrk",
        "import { Public, Private -> Renamed } from \"./decorators\";\n\
         @Public fn accepted(): Void {}\n\
         @Renamed fn rejected(): Void {}\n\
         @NotImported fn missing(): Void {}\n\
         fn main(): Void {}",
    ));
    let library_file = sources.add(SourceFile::new(
        "decorators.zrk",
        "share fn dec Public() { function(target) {} }\n\
         fn dec Private() { function(target) {} }",
    ));
    let mut sink = DiagnosticSink::new();
    let main_tokens = tokenize(sources.file(main_file), &mut sink);
    let mut program = parse(sources.file(main_file), &main_tokens, &mut sink);
    let library_tokens = tokenize(sources.file(library_file), &mut sink);
    let library = parse(sources.file(library_file), &library_tokens, &mut sink);
    program
        .decorator_declarations
        .extend(library.decorator_declarations);
    program
        .decorator_syntax_spans
        .extend(library.decorator_syntax_spans);
    let checked = check(&mut sources, &program, &mut sink);

    assert!(
        sink.diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == codes::INACCESSIBLE_DECORATOR)
    );
    assert!(
        sink.diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == codes::UNKNOWN_DECORATOR)
    );
    for diagnostic in sink.diagnostics().iter().filter(|diagnostic| {
        matches!(
            diagnostic.code,
            codes::INACCESSIBLE_DECORATOR | codes::UNKNOWN_DECORATOR
        )
    }) {
        let location = diagnostic.location.as_ref().expect("source-located error");
        assert_eq!(location.file, "main.zrk");
        assert!(location.line > 0);
        assert!(location.column > 0);
    }
    assert_eq!(checked.decorator_applications.len(), 1);
    assert_eq!(checked.decorator_applications[0].decorator_name, "Public");
    assert_eq!(checked.decorator_applications[0].target_name, "accepted");
}

#[test]
fn a_decorator_family_is_a_contract_without_members() {
    let (program, sink) = checked(
        "contract AppDecorator {}\n\
         contract RouteDecorator implements AppDecorator {}\n\
         fn dec Get() implements RouteDecorator { method(target) {} }\n\
         fn main(): Void {}",
    );
    assert!(
        !sink
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == codes::DECORATOR_FAMILY)
    );
    assert_eq!(
        program.decorator_declarations[0]
            .families
            .iter()
            .map(|family| family.name.as_str())
            .collect::<Vec<_>>(),
        ["RouteDecorator", "AppDecorator"]
    );

    for (declarations, families, message) in [
        ("class Service {}", "Service", "`Service` is not a contract"),
        ("", "Int32", "`Int32` is not a contract"),
        (
            "contract Named { name(): String; }",
            "Named",
            "`Named` cannot be a decorator family",
        ),
        (
            "contract Named { name: String; } contract Route implements Named {}",
            "Route",
            "`Route` cannot be a decorator family",
        ),
        (
            "contract Of<T> {}",
            "Of<Int32>",
            "`Of` cannot be a decorator family",
        ),
        (
            "contract Route {}",
            "Route, Route",
            "`Route` is listed more than once",
        ),
    ] {
        let (_, sink) = checked(&format!(
            "{declarations}\nfn dec Get() implements {families} {{ method(target) {{}} }}\nfn main(): Void {{}}"
        ));
        assert!(
            sink.diagnostics().iter().any(|diagnostic| {
                diagnostic.code == codes::DECORATOR_FAMILY && diagnostic.message == message
            }),
            "{families}: {}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    let (_, unknown) =
        checked("fn dec Get() implements Missing { method(target) {} }\nfn main(): Void {}");
    assert!(
        unknown
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == codes::UNKNOWN_TYPE)
    );
}

#[test]
fn decorator_dependencies_validate_presence_order_and_report_both_applications() {
    let (_, missing) = checked(
        "@Documented fn route(): Void {}\n\
         fn dec Documented() requires decorators [Route] { function(target) {} }\n\
         fn dec Route() { function(target) {} }\n\
         fn main(): Void {}",
    );
    assert!(
        missing
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == codes::DECORATOR_DEPENDENCY)
    );

    let (_, reversed) = checked(
        "@Route @Documented fn route(): Void {}\n\
         fn dec Documented() before decorators [Route] { function(target) {} }\n\
         fn dec Route() { function(target) {} }\n\
         fn main(): Void {}",
    );
    let order_errors = reversed
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.code == codes::DECORATOR_DEPENDENCY)
        .collect::<Vec<_>>();
    assert_eq!(
        order_errors.len(),
        2,
        "both conflicting applications are located"
    );
    assert!(
        order_errors
            .iter()
            .all(|diagnostic| diagnostic.location.is_some())
    );
    assert_ne!(
        order_errors[0].location.as_ref().unwrap().column,
        order_errors[1].location.as_ref().unwrap().column,
        "the primary and related application spans differ"
    );
    assert!(order_errors.iter().any(|diagnostic| {
        diagnostic
            .help
            .as_deref()
            .is_some_and(|help| help.contains("move this application"))
    }));
}

#[test]
fn decorator_dependency_cycles_include_the_complete_cycle_path() {
    let (_, sink) = checked(
        "fn dec First() before decorators [Second] { function(target) {} }\n\
         fn dec Second() before decorators [Third] { function(target) {} }\n\
         fn dec Third() before decorators [First] { function(target) {} }\n\
         fn main(): Void {}",
    );
    let cycle = sink
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == codes::DECORATOR_DEPENDENCY)
        .expect("cycle diagnostic");
    assert!(cycle.message.contains("First"));
    assert!(cycle.message.contains("Second"));
    assert!(cycle.message.contains("Third"));
}

#[test]
fn decorator_self_dependencies_are_rejected_at_the_reference() {
    let (_, sink) = checked(
        "fn dec Repeat() before decorators [Repeat] { function(target) {} }\n\
         fn main(): Void {}",
    );
    let diagnostic = sink
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == codes::DECORATOR_DEPENDENCY)
        .expect("self-dependency diagnostic");
    assert!(diagnostic.message.contains("cannot depend on itself"));
    assert!(diagnostic.location.is_some());
}

#[test]
fn repeatable_application_groups_keep_source_order_and_each_argument() {
    let (checked, sink) = checked(
        "@Use(\"first\") @Use(\"second\") fn route(): Void {}\n\
         repeatable fn dec Use(value: String) { function(target) {} }\n\
         fn main(): Void {}",
    );
    assert!(
        sink.diagnostics()
            .iter()
            .all(|diagnostic| diagnostic.code == codes::DECORATOR_NOT_EXPANDED)
    );
    let group = checked
        .decorator_application_groups
        .iter()
        .find(|group| group.decorator_name == "Use")
        .expect("repeatable group");
    assert_eq!(group.applications.len(), 2);
    assert_eq!(
        group
            .applications
            .iter()
            .map(|application| application.arguments[0].expression.clone())
            .collect::<Vec<_>>(),
        [
            zirk_ast::Expr::Str(zirk_ast::StrLit {
                value: "first".into(),
                span: group.applications[0].arguments[0].span,
            }),
            zirk_ast::Expr::Str(zirk_ast::StrLit {
                value: "second".into(),
                span: group.applications[1].arguments[0].span,
            }),
        ]
    );
    assert_eq!(
        group.applications[0].arguments[0].ty,
        zirk_sema::Type::STRING
    );
    assert_eq!(
        group.applications[1].arguments[0].ty,
        zirk_sema::Type::STRING
    );
    assert!(
        group.applications[0].application_span.start < group.applications[1].application_span.start
    );
}

#[test]
fn separated_repeatable_applications_fail_and_remain_distinct_groups() {
    let (checked, sink) = checked(
        "@Use(1) @Other @Use(2) fn route(): Void {}\n\
         repeatable fn dec Use(value: Int32) { function(target) {} }\n\
         fn dec Other() { function(target) {} }\n\
         fn main(): Void {}",
    );
    assert!(
        sink.diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == codes::DECORATOR_REPEATABILITY)
    );
    assert_eq!(
        checked
            .decorator_application_groups
            .iter()
            .filter(|group| group.decorator_name == "Use")
            .count(),
        2
    );
}

#[test]
fn compile_time_purity_follows_pure_helper_calls_and_reports_transitive_ffi() {
    let (_, pure) = checked(
        "fn helper(value: Int32): Int32 { return value + 1; }\n\
         fn dec Safe() { function(target) { helper(1); } }\n\
         fn main(): Void {}",
    );
    assert!(
        !pure
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == codes::DECORATOR_EFFECT)
    );

    let (_, effectful) = checked(
        "extern \"C\" fn host_read(): Int32;\n\
         fn helper(): Int32 { return host_read(); }\n\
         fn dec Unsafe() { function(target) { helper(); } }\n\
         fn main(): Void {}",
    );
    let diagnostic = effectful
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == codes::DECORATOR_EFFECT)
        .expect("transitive FFI must be rejected");
    assert!(diagnostic.message.contains("extern/FFI"));
    assert!(
        diagnostic
            .cause
            .as_deref()
            .is_some_and(|path| path.contains("Unsafe -> helper"))
    );
    assert!(diagnostic.location.is_some());
}

#[test]
fn decorator_calls_fail_closed_for_indirect_and_unknown_host_operations() {
    let (_, sink) = checked(
        "fn dec Dynamic() { function(target) { callback(); } }\n\
         fn main(): Void {}",
    );
    let diagnostic = sink
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == codes::DECORATOR_EFFECT)
        .expect("dynamic calls are not proven pure");
    assert!(diagnostic.message.contains("unclassified call `callback`"));
}

#[test]
fn decorator_purity_scans_closures_and_imported_helpers() {
    let (_, closure_sink) = checked(
        "extern \"C\" fn host_read(): Void;\n\
         fn dec Closure() { function(target) { inmut callback: Fn() => Void = (): Void => host_read(); callback(); } }\n\
         fn main(): Void {}",
    );
    assert!(closure_sink.diagnostics().iter().any(|diagnostic| {
        diagnostic.code == codes::DECORATOR_EFFECT && diagnostic.message.contains("extern/FFI")
    }));
    assert!(!closure_sink.diagnostics().iter().any(|diagnostic| {
        diagnostic.code == codes::DECORATOR_EFFECT
            && diagnostic.message.contains("unclassified call `callback`")
    }));

    let (_, reassigned_sink) = checked(
        "fn dec Reassigned() { function(target) {\n\
             mut callback: Fn() => Void = (): Void => {};\n\
             callback = (): Void => {};\n\
             callback();\n\
         } }\n\
         fn main(): Void {}",
    );
    assert!(reassigned_sink.diagnostics().iter().any(|diagnostic| {
        diagnostic.code == codes::DECORATOR_EFFECT
            && diagnostic
                .message
                .contains("call through a reassigned local callable")
    }));

    let mut sources = SourceMap::new();
    let main_file = sources.add(SourceFile::new(
        "main.zrk",
        "import { HiddenEffect } from \"./helper\";\n\
         fn dec Imported() { function(target) { HiddenEffect(); } }\n\
         @Imported fn main(): Void {}",
    ));
    let helper_file = sources.add(SourceFile::new(
        "helper.zrk",
        "extern \"C\" fn host_read(): Void;\n\
         share fn HiddenEffect(): Void { host_read(); }",
    ));
    let mut sink = DiagnosticSink::new();
    let main_tokens = tokenize(sources.file(main_file), &mut sink);
    let mut main = parse(sources.file(main_file), &main_tokens, &mut sink);
    let helper_tokens = tokenize(sources.file(helper_file), &mut sink);
    let helper = parse(sources.file(helper_file), &helper_tokens, &mut sink);
    main.functions.extend(helper.functions);
    main.externs.extend(helper.externs);
    main.decorator_declarations
        .extend(helper.decorator_declarations);
    main.decorator_syntax_spans
        .extend(helper.decorator_syntax_spans);
    check(&mut sources, &main, &mut sink);
    assert!(sink.diagnostics().iter().any(|diagnostic| {
        diagnostic.code == codes::DECORATOR_EFFECT
            && diagnostic.message.contains("extern/FFI")
            && diagnostic
                .cause
                .as_deref()
                .is_some_and(|path| path.contains("Imported -> HiddenEffect"))
    }));
}

#[test]
fn decorator_purity_follows_helpers_and_rejects_heap_mutation() {
    let (_, helper_sink) = checked(
        "fn dec Probe() { function(target) { helper(); } }\n\
         fn helper(): Void { leaf(); }\n\
         fn leaf(): Void { unknown_host(); }\n\
         fn main(): Void {}",
    );
    let diagnostic = helper_sink
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == codes::DECORATOR_EFFECT)
        .expect("unknown transitively called operation must be rejected");
    assert!(
        diagnostic
            .cause
            .as_deref()
            .is_some_and(|cause| cause.contains("Probe -> helper -> leaf"))
    );

    let (_, mutation_sink) = checked(
        "fn dec Mutate() { function(target) { target.name = \"changed\"; } }\n\
         fn main(): Void {}",
    );
    assert!(mutation_sink.diagnostics().iter().any(|diagnostic| {
        diagnostic.code == codes::DECORATOR_EFFECT
            && diagnostic.message.contains("mutation through")
    }));
}

#[test]
fn decorator_application_arguments_must_be_pure_before_expansion() {
    let (_, sink) = checked(
        "fn side_effect(): Int32 { println(\"must not run\"); return 1; }\n\
         @Inspect(side_effect()) fn run(): Void {}\n\
         fn dec Inspect(value: Int32) { function(target) {} }\n\
         fn main(): Void {}",
    );
    let diagnostic = sink
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == codes::DECORATOR_EFFECT)
        .expect("effectful argument evaluation is rejected before expansion");
    assert!(diagnostic.message.contains("stdout/stderr output"));
    assert!(
        diagnostic
            .help
            .as_deref()
            .unwrap_or_default()
            .contains("pure helpers")
    );
}
