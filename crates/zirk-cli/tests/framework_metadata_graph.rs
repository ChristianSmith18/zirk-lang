use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_GRAPH_CASE: AtomicU64 = AtomicU64::new(0);

struct TempProject(PathBuf);

impl TempProject {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "zirk-framework-metadata-{}-{}",
            std::process::id(),
            NEXT_GRAPH_CASE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create framework metadata graph fixture");
        Self(path)
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source).expect("write framework metadata graph source");
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn collect_metadata(path: &Path) -> Vec<(String, String)> {
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(path, &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    assert_eq!(frontend.framework_metadata.len(), 2);
    frontend
        .framework_metadata
        .iter()
        .map(|entry| {
            (
                entry.target_reference.module().to_owned(),
                entry.target_reference.stable_id().to_owned(),
            )
        })
        .collect()
}

#[test]
fn reachable_module_metadata_is_aggregated_in_a_stable_order() {
    assert_eq!(
        zirk_decorators::framework_route_pattern_key("/items/:id"),
        Some("/items/:".to_owned())
    );
    assert_eq!(
        zirk_decorators::framework_route_pattern_key("/items/:slug"),
        Some("/items/:".to_owned())
    );
    let project = TempProject::new();
    project.write(
        "a.zrk",
        r#"share class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
           fn dec RouteA() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/a", "route_a", "Void", "application/json")); } _ => {} } } }
           @RouteA share fn route_a(): Void {}"#,
    );
    project.write(
        "b.zrk",
        r#"import { RouteDescriptor } from "./a";
           fn dec RouteB() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/b", "route_b", "Void", "application/json")); } _ => {} } } }
           @RouteB share fn route_b(): Void {}"#,
    );
    project.write(
        "main_ab.zrk",
        "import { route_a } from \"./a\"; import { route_b } from \"./b\"; fn main(): Void { route_a(); route_b(); }",
    );
    project.write(
        "main_ba.zrk",
        "import { route_b } from \"./b\"; import { route_a } from \"./a\"; fn main(): Void { route_a(); route_b(); }",
    );

    let from_ab = collect_metadata(&project.path("main_ab.zrk"));
    let from_ba = collect_metadata(&project.path("main_ba.zrk"));
    assert_eq!(from_ab, from_ba);
    assert_ne!(from_ab[0].1, from_ab[1].1);

    project.write(
        "duplicate.zrk",
        r#"import { RouteDescriptor } from "./a";
           fn dec DuplicateRoute() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/a/", "duplicate", "Void", "application/json")); } _ => {} } } }
           @DuplicateRoute share fn duplicate(): Void {}"#,
    );
    project.write(
        "main_duplicate.zrk",
        "import { route_a } from \"./a\"; import { duplicate } from \"./duplicate\"; fn main(): Void { route_a(); duplicate(); }",
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(
        zirk_cli::frontend::run_frontend(&project.path("main_duplicate.zrk"), &mut sink).is_none()
    );
    let duplicate = sink
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.message.contains("duplicate framework route"))
        .expect("duplicate route has a stable diagnostic");
    assert!(
        duplicate
            .related
            .iter()
            .any(|related| related.message.contains("route_a")),
        "both route declarations are reported"
    );

    project.write(
        "invalid_path.zrk",
        r#"import { RouteDescriptor } from "./a";
           fn dec InvalidRoute() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/users/../admin", "invalid", "Void", "application/json")); } _ => {} } } }
           @InvalidRoute share fn invalid(): Void {}"#,
    );
    project.write(
        "main_invalid_path.zrk",
        "import { invalid } from \"./invalid_path\"; fn main(): Void { invalid(); }",
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(
        zirk_cli::frontend::run_frontend(&project.path("main_invalid_path.zrk"), &mut sink)
            .is_none()
    );
    assert!(sink.diagnostics().iter().any(|diagnostic| {
        diagnostic.message.contains("invalid route path")
            && diagnostic
                .cause
                .as_deref()
                .is_some_and(|cause| cause.contains("normalized paths"))
    }));
}

#[test]
fn route_registry_rejects_unbound_handlers_incompatible_responses_and_invalid_media_types() {
    let project = TempProject::new();
    project.write(
        "routes.zrk",
        r#"class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
fn dec Route() { method(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/method", target.name, target.type_name, "application/json")); } _ => {} } } }
share class Controller { @Route about(): Void {} }
"#,
    );
    project.write(
        "main.zrk",
        "import { Controller } from \"./routes\"; fn main(): Void {}",
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(
        zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink).is_some(),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );

    for (handler, response, media, expected) in [
        (
            "other",
            "Void",
            "application/json",
            "does not match decorated declaration",
        ),
        (
            "about",
            "String",
            "application/json",
            "declares response `String`",
        ),
        ("about", "Void", "not-a-media-type", "invalid media types"),
    ] {
        project.write(
            "routes.zrk",
            &format!(
                "class RouteDescriptor {{ construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {{}} }}\nfn dec Route() {{ function(target) {{ match target.transform {{ Augment(builder) => {{ builder.emit_metadata(\"route\", RouteDescriptor(\"GET\", \"/about\", \"{handler}\", \"{response}\", \"{media}\")); }} _ => {{}} }} }} }}\n@Route share fn about(): Void {{}}\n"
            ),
        );
        project.write(
            "main.zrk",
            "import { about } from \"./routes\"; fn main(): Void { about(); }",
        );
        let mut sink = zirk_diagnostics::DiagnosticSink::new();
        assert!(
            zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink).is_none(),
            "route with handler={handler}, response={response}, media={media} unexpectedly compiled"
        );
        assert!(
            sink.diagnostics().iter().any(|diagnostic| {
                diagnostic.message.contains("framework metadata graph")
                    && diagnostic
                        .cause
                        .as_deref()
                        .is_some_and(|cause| cause.contains(expected))
            }),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    project.write(
        "routes.zrk",
        r#"class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
fn dec Route() { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/controller", target.name, target.type_name, "application/json")); } _ => {} } } }
@Route share class Controller {}
"#,
    );
    project.write(
        "main.zrk",
        "import { Controller } from \"./routes\"; fn main(): Void {}",
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink).is_none());
    assert!(
        sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.message == "route `Controller` cannot be served"
                && diagnostic.location.is_some()
                && diagnostic
                    .cause
                    .as_deref()
                    .is_some_and(|cause| cause.contains("is not a public method of `Controller`"))
        }),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );
}

#[test]
fn route_parameter_bindings_preserve_typed_target_positions_and_validate_path_contracts() {
    let project = TempProject::new();
    let source = r#"class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
class RouteParameterDescriptor { construct(public parameter: String, public position: String, public label: String, public type_name: String, public binding: String, public key: String, public validators: Array<String>) {} }
class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
fn dec Route() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/users/:id", target.name, target.type_name, "application/json")); } _ => {} } } }
fn dec Bind(binding: String, key: String, validators: Array<String>) { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, binding, key, validators)); } _ => {} } } }
fn dec Provide(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); } _ => {} } } }
fn no_dependencies(): Array<String> { return []; }
fn no_validators(): Array<String> { return []; }
share class User { construct() {} }
share class CreateUser { construct() {} }
share class UserService { construct() {} }
@Provide("UserService", "application", no_dependencies()) share fn user_service(): UserService { return UserService(); }
@Route share fn user(
    @Bind("path", "id", ["min:1"]) id: Int32,
    @Bind("header", "x-request-id", ["non_empty"]) request_id: String,
    @Bind("cookie", "session", no_validators()) session: String?,
    @Bind("json_body", "", no_validators()) body: CreateUser,
    @Bind("dependency", "", no_validators()) service: UserService,
    @Bind("query", "page", ["min:1", "max:50"]) page: Int32 = 1,
    @Bind("query", "filter", ["max_length:5"]) filter: List<User> = []
): Void {}
"#;
    project.write("routes.zrk", source);
    project.write(
        "main.zrk",
        "import { user } from \"./routes\"; fn main(): Void {}",
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    assert_eq!(
        frontend
            .framework_metadata_graph
            .iter()
            .filter(|record| record.schema == "route_parameter")
            .count(),
        7
    );
    assert_eq!(frontend.route_parameter_bindings.len(), 7);
    assert_eq!(
        frontend
            .route_parameter_bindings
            .iter()
            .map(|binding| binding.label.as_str())
            .collect::<Vec<_>>(),
        [
            "id",
            "request_id",
            "session",
            "body",
            "service",
            "page",
            "filter"
        ]
    );
    assert_eq!(frontend.route_parameter_bindings[0].label, "id");
    assert_eq!(frontend.route_parameter_bindings[0].position, 0);
    assert_eq!(
        frontend.route_parameter_bindings[0].binding,
        zirk_decorators::RouteParameterBinding::Path
    );
    let filter = frontend
        .route_parameter_bindings
        .iter()
        .find(|binding| binding.label == "filter")
        .expect("generic query binding is present");
    assert_eq!(filter.type_name, "List<User>");
    assert!(filter.has_default);
    assert_eq!(
        filter.validators,
        vec![zirk_decorators::RouteValidator::MaxLength(5)]
    );
    let session = frontend
        .route_parameter_bindings
        .iter()
        .find(|binding| binding.label == "session")
        .expect("nullable cookie binding is present");
    assert_eq!(session.type_name, "String?");
    let page = frontend
        .route_parameter_bindings
        .iter()
        .find(|binding| binding.label == "page")
        .expect("defaulted query binding is present");
    assert!(page.has_default);
    assert_eq!(
        page.validators,
        vec![
            zirk_decorators::RouteValidator::MinValue(1),
            zirk_decorators::RouteValidator::MaxValue(50)
        ]
    );
    let parameter_snapshot = |name: &str| {
        frontend
            .framework_metadata
            .iter()
            .find(|emission| emission.schema == "route_parameter" && emission.target_name == name)
            .expect("route parameter snapshot exists")
    };
    assert!(matches!(
        &parameter_snapshot("session").target_metadata,
        zirk_decorators::CompileTimeInput::Record(fields)
            if fields.get(2) == Some(&zirk_decorators::CompileTimeInput::String("String?".into()))
    ));
    assert!(matches!(
        &parameter_snapshot("filter").target_metadata,
        zirk_decorators::CompileTimeInput::Record(fields)
            if matches!(fields.get(16), Some(zirk_decorators::CompileTimeInput::Sequence(parameters))
                if matches!(parameters.get(6), Some(zirk_decorators::CompileTimeInput::Record(parameter))
                    if parameter.get(7) == Some(&zirk_decorators::CompileTimeInput::Value(zirk_decorators::Value::Boolean(true)))))
    ));

    project.write("routes.zrk", &source.replace("max_length:5", "pattern:.*"));
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink).is_none());
    assert!(
        sink.diagnostics().iter().any(|diagnostic| {
            diagnostic
                .message
                .contains("invalid route parameter binding")
        }),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );

    project.write(
        "routes.zrk",
        &source.replace("\"path\", \"id\"", "\"path\", \"slug\""),
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink).is_none());
    assert!(
        sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.message.contains("framework metadata graph")
                && diagnostic
                    .cause
                    .as_deref()
                    .is_some_and(|cause| cause.contains("path parameter `slug`"))
        }),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );
}

#[test]
fn provider_descriptors_resolve_into_a_direct_ordered_frontend_plan() {
    let project = TempProject::new();
    let provider_source = r#"class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
share fn dec Provide(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); } _ => {} } } }
fn no_dependencies(): Array<String> { return []; }
share class Clock { construct() {} }
@Provide("Clock", "application", no_dependencies()) share fn clock(): Clock { return Clock(); }
"#;
    let service_source = r#"import { Clock } from "./providers";
import { Provide } from "./providers";
share class UserService { construct(clock: Clock) {} }
@Provide("UserService", "request", ["Clock"]) share fn user_service(clock: Clock): UserService { return UserService(clock); }
"#;
    project.write("providers.zrk", provider_source);
    project.write("services.zrk", service_source);
    project.write(
        "main.zrk",
        "import { clock } from \"./providers\"; import { user_service } from \"./services\"; fn main(): Void { clock(); user_service(clock()); }",
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    assert_eq!(frontend.framework_metadata_graph.len(), 2);
    assert_eq!(frontend.provider_plan.construction_order.len(), 2);
    assert_eq!(
        frontend.provider_plan.construction_order[0]
            .implementation
            .declaration(),
        "clock"
    );
    assert_eq!(
        frontend.provider_plan.construction_order[1]
            .implementation
            .declaration(),
        "user_service"
    );
    assert_eq!(frontend.provider_plan.dependencies.len(), 1);
    assert_eq!(
        frontend.provider_plan.dependencies[0]
            .provider
            .declaration(),
        "clock"
    );
    assert_eq!(
        frontend.provider_plan.dependencies[0]
            .parameter
            .declaration(),
        "user_service::clock"
    );
    let provider_ir = zirk_ir::lower(&frontend.program, &frontend.checked);
    let generated_factories = provider_ir
        .functions
        .iter()
        .filter(|function| function.name.starts_with("_zirk_provider_factory_"))
        .collect::<Vec<_>>();
    assert_eq!(generated_factories.len(), 2);
    let direct_calls = generated_factories
        .iter()
        .flat_map(|function| &function.blocks)
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match &instruction.kind {
            zirk_ir::InstKind::Call { callee, .. } => Some(callee.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(direct_calls.contains(&"clock"));
    assert!(direct_calls.contains(&"user_service"));
    assert!(
        direct_calls
            .iter()
            .any(|callee| { callee.starts_with("_zirk_provider_factory_") })
    );
    assert!(zirk_ir::verify(&provider_ir).is_ok());

    project.write(
        "services_missing.zrk",
        &service_source.replace("[\"Clock\"]", "[\"MissingClock\"]"),
    );
    project.write(
        "main_missing.zrk",
        "import { clock } from \"./providers\"; import { user_service } from \"./services_missing\"; fn main(): Void { clock(); user_service(clock()); }",
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(
        zirk_cli::frontend::run_frontend(&project.path("main_missing.zrk"), &mut sink).is_none()
    );
    assert!(sink.diagnostics().iter().any(|diagnostic| {
        diagnostic.message.contains("framework provider graph")
            && diagnostic
                .cause
                .as_deref()
                .is_some_and(|cause| cause.contains("MissingClock"))
    }));
}

#[test]
fn a_class_provider_takes_its_dependencies_through_its_constructor() {
    let plan = |class: &str, dependencies: &str| {
        let project = TempProject::new();
        project.write(
            "main.zrk",
            &format!(
                r#"class ProviderDescriptor {{ construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {{}} }}
fn dec Provided(dependencies: Array<String>) {{ class(target) {{ match target.transform {{ Augment(builder) => {{ builder.emit_metadata("provider", ProviderDescriptor(target.name, "", target.name, "", "request", dependencies)); }} _ => {{}} }} }} }}
fn none(): Array<String> {{ return []; }}
@Provided(none()) share class Clock {{}}
@Provided(none()) share class Store {{ construct() {{}} }}
@Provided({dependencies}) share class Items {{ {class} }}
fn main(): Void {{}}
main();
"#
            ),
        );
        let mut sink = zirk_diagnostics::DiagnosticSink::new();
        zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink)
            .map(|frontend| {
                frontend
                    .provider_plan
                    .dependencies
                    .iter()
                    .map(|dependency| dependency.provider.declaration().to_owned())
                    .collect::<Vec<_>>()
            })
            .ok_or_else(|| sink.render(zirk_diagnostics::RenderStyle::Human))
    };
    let both = "construct(private clock: Clock, private store: Store) {}";
    assert_eq!(
        plan(both, r#"["Clock", "Store"]"#).unwrap(),
        ["Clock", "Store"]
    );
    assert_eq!(
        plan(
            "construct(count: Int32) {} construct(store: Store) {}",
            r#"["Store"]"#
        )
        .unwrap(),
        ["Store"]
    );
    for (class, dependencies, expected) in [
        (
            both,
            r#"["Store", "Clock"]"#,
            "has type `Clock` but declares dependency token `Store`",
        ),
        (both, r#"["Clock"]"#, "has required parameter `store`"),
        (
            "",
            r#"["Clock"]"#,
            "declares 1 dependencies for 0 typed parameters",
        ),
    ] {
        let error = plan(class, dependencies).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn invalid_generated_provider_factory_fails_with_provider_provenance() {
    let project = TempProject::new();
    project.write(
        "providers.zrk",
        r#"share class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
share fn dec Provide(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); } _ => {} } } }
fn no_dependencies(): Array<String> { return []; }
share class Clock { construct() {} }
@Provide("Clock", "application", no_dependencies()) share fn clock(): Int32 { return 1; }
"#,
    );
    project.write(
        "services.zrk",
        r#"import { Clock } from "./providers";
import { Provide } from "./providers";
share class UserService { construct(clock: Clock) {} }
@Provide("UserService", "request", ["Clock"]) share fn user_service(clock: Clock): UserService { return UserService(clock); }
"#,
    );
    project.write(
        "main.zrk",
        "import { user_service } from \"./services\"; fn main(): Void {}",
    );

    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink).is_none());
    let diagnostic = sink
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.message.contains("incompatible types"))
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    let location = diagnostic
        .location
        .as_ref()
        .expect("mapped provider location");
    assert!(location.file.ends_with("services.zrk"), "{location:?}");
    assert_eq!(location.line, 4);
    assert!(diagnostic.related.iter().any(|related| {
        related.message.contains("generated by `@Provide`") && related.location.line == 4
    }));
}

#[test]
fn generated_provider_factories_propagate_declared_effects() {
    let project = TempProject::new();
    project.write(
        "main.zrk",
        r#"class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
fn dec Provide(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); } _ => {} } } }
fn dec ProvideWithFactory(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "make_clock", scope, dependencies)); } _ => {} } } }
fn no_dependencies(): Array<String> { return []; }
share class ProviderFailure implements Throwable {
  construct() {}
  message(): String { return "provider failure"; }
  code(): String { return "PROVIDER"; }
  cause(): Error? { return null; }
  stack_trace(): StackTrace { return StackTrace(); }
}

share class Clock { construct() {} }
@ProvideWithFactory("Clock", "application", no_dependencies()) share fn clock(): Clock { return Clock(); }
@Provide("ClockFactory", "application", no_dependencies()) share fn make_clock(): Clock throws ProviderFailure { return Clock(); }
share class UserService { construct(clock: Clock) {} }
@Provide("UserService", "request", ["Clock"]) share fn user_service(clock: Clock): UserService { return UserService(clock); }
fn main(): Void {}
"#,
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    let generated_factory_effects = frontend
        .checked
        .functions
        .iter()
        .filter(|(name, _)| name.starts_with("_zirk_provider_factory_"))
        .filter(|(_, signature)| signature.throws.len() == 1)
        .count();
    assert_eq!(generated_factory_effects, 3);
    let provider_ir = zirk_ir::lower(&frontend.program, &frontend.checked);
    let direct_factory_calls = provider_ir
        .functions
        .iter()
        .filter(|function| function.name.starts_with("_zirk_provider_factory_"))
        .flat_map(|function| &function.blocks)
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match &instruction.kind {
            zirk_ir::InstKind::Call { callee, .. } => Some(callee.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(direct_factory_calls.contains(&"make_clock"));
}

#[test]
fn generated_provider_containers_are_typed_and_keep_scope_values_separate() {
    let project = TempProject::new();
    project.write(
        "main.zrk",
        r#"class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
fn dec Provide(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); } _ => {} } } }
fn no_dependencies(): Array<String> { return []; }
share class ApplicationService { construct() {} }
share class RequestService { construct(application: ApplicationService) {} }
@Provide("ApplicationService", "application", no_dependencies())
share fn make_application_service(): ApplicationService { return ApplicationService(); }
@Provide("RequestService", "request", ["ApplicationService"])
share fn make_request_service(application: ApplicationService): RequestService { return RequestService(application); }
fn main(): Void {}
"#,
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    let application = frontend
        .program
        .classes
        .iter()
        .find(|class| class.name.name == "_zirk_application_scope")
        .expect("generated application scope type");
    let request = frontend
        .program
        .classes
        .iter()
        .find(|class| class.name.name == "_zirk_request_scope")
        .expect("generated request scope type");
    assert_eq!(application.fields.len(), 1);
    assert_eq!(
        request.fields.len(),
        2,
        "request scope retains the application container and request provider"
    );
    assert!(
        frontend
            .checked
            .functions
            .contains_key("_zirk_application_scope_create")
    );
    assert!(
        frontend
            .checked
            .functions
            .contains_key("_zirk_request_scope_create")
    );
    let provider_ir = zirk_ir::lower(&frontend.program, &frontend.checked);
    assert!(zirk_ir::verify(&provider_ir).is_ok());
    let construction_calls = provider_ir
        .functions
        .iter()
        .flat_map(|function| &function.blocks)
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match &instruction.kind {
            zirk_ir::InstKind::Call { callee, .. } => Some(callee.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(construction_calls.contains(&"make_application_service"));
    assert!(construction_calls.contains(&"make_request_service"));
}

#[test]
fn generated_http_handlers_capture_application_scope_and_open_request_scope_per_call() {
    let project = TempProject::new();
    project.write(
        "main.zrk",
        r#"import { HTTPResponse } from std.http;
class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
class RouteParameterDescriptor { construct(public parameter: String, public position: String, public label: String, public type_name: String, public binding: String, public key: String, public validators: Array<String>) {} }
fn no_strings(): Array<String> { return []; }
fn dec Provide(token: String, scope: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, no_strings())); } _ => {} } } }
fn dec Route(path: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", path, target.name, target.type_name, "text/plain")); } _ => {} } } }
fn dec Inject() { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, "dependency", "", no_strings())); } _ => {} } } }
fn dec Path(key: String, validators: Array<String>) { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, "path", key, validators)); } _ => {} } } }
fn dec Body(validators: Array<String>) { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, "json_body", "", validators)); } _ => {} } } }
share class ApplicationService { construct() {} value(): String { return "application"; } }
share class RequestService implements Resource<Error> {
    private mut closed: Boolean;
    construct() { this.closed = false; }
    value(): String { return "request"; }
    private nothing(): Void { return; }
    close(): Result<Void, Error> { this.closed = true; return Ok(this.nothing()); }
    is_closed(): Boolean { return this.closed; }
}
@Provide("ApplicationService", "application") share fn make_application_service(): ApplicationService { return ApplicationService(); }
@Provide("RequestService", "request") share fn make_request_service(): RequestService { return RequestService(); }
@Route("/scope/:id") share fn scoped(@Path("id", ["min:1"]) id: Int32, @Body(no_strings()) count: Int32, @Inject service: RequestService): HTTPResponse { return HTTPResponse.from_text(200, id.to_string() + ":" + count.to_string() + ":" + service.value()); }
fn main(): Void {}
"#,
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));

    assert!(
        frontend
            .checked
            .functions
            .contains_key("_zirk_framework_routes_create")
    );
    assert!(
        frontend
            .checked
            .functions
            .contains_key("_zirk_application_scope_create")
    );
    assert!(
        frontend
            .checked
            .functions
            .contains_key("_zirk_request_scope_create")
    );
    let generated_source = frontend
        .sources
        .files()
        .find(|(_, source)| source.name().ends_with(".zirk-framework-di.generated.zrk"))
        .map(|(_, source)| source.text())
        .expect("generated provider and route source");
    assert!(generated_source.contains("mut application: _zirk_application_scope"));
    assert!(generated_source.contains("mut request_scope: _zirk_request_scope"));
    assert!(generated_source.contains("request_scope.provider_1()"));
    assert!(generated_source.contains("HTTPRouteHandler.create(\"GET\", \"/scope/:id\""));
    assert!(generated_source.contains("Int32.parse(_zirk_route_0_arg_0_raw)"));
    assert!(generated_source.contains("JSON.parse(_zirk_route_0_arg_1_text)"));
    assert!(generated_source.contains("Int32.parse(_zirk_route_0_arg_1_serialized)"));
    assert!(generated_source.contains("_zirk_framework_route_0("));
    assert!(generated_source.contains("_ = this._provider_1.close();"));
    assert!(generated_source.contains("finally { request_scope.close(); }"));

    let module = zirk_ir::lower(&frontend.program, &frontend.checked);
    assert!(
        zirk_ir::verify(&module).is_ok(),
        "{:?}",
        zirk_ir::verify(&module)
    );
}

#[test]
fn component_templates_generate_checked_html_and_typed_event_adapters_from_declared_inputs() {
    let project = TempProject::new();
    fs::create_dir_all(project.path("src")).unwrap();
    fs::create_dir_all(project.path("templates")).unwrap();
    fs::create_dir_all(project.path("gen/src")).unwrap();
    project.write(
        ".zkinit",
        r#"project { name: "demo.components"; version: "1.0.0"; type: application; entry: "src/main.zrk"; }
dependencies { acme.gen: { from: "path:gen"; version: "=1.0.0"; } }
generators {
    components: { package: "acme.gen"; version: "1.0.0"; inputs: ["templates/card.html"]; output: "generated/views"; budget: { max_steps: 100; max_input_bytes: 2048; max_output_bytes: 4096; max_files: 4; }; }
}
"#,
    );
    project.write(
        "templates/card.html",
        "<button on:click=\"save\">{{ title }}</button>",
    );
    project.write(
        "gen/.zkinit",
        "project { name: \"acme.gen\"; version: \"1.0.0\"; type: package; }",
    );
    project.write(
        "gen/src/package.zrk",
        "package acme.gen; share fn placeholder(): Void {}",
    );
    let dependency_root = project.path("gen");
    let dependency_manifest =
        zirk_cli::project::read_manifest(&dependency_root.join(".zkinit")).unwrap();
    let hash =
        zirk_cli::project::package_integrity_hash(&dependency_root, &dependency_manifest).unwrap();
    let package = zirk_cli::project::LockedPackage {
        name: "acme.gen".into(),
        version: "1.0.0".into(),
        source: "local".into(),
        locator: "path:gen".into(),
        revision: None,
        registry_identity: None,
        signing_key_id: None,
        hash: format!("sha256:{hash}"),
        package_root: "src/package.zrk".into(),
    };
    project.write(
        "zirk.lock",
        &zirk_cli::project::format_lockfile(&zirk_cli::project::Lockfile {
            packages: [(package.name.clone(), package)].into(),
        }),
    );
    project.write(
        "src/main.zrk",
        r#"class ComponentBinding { construct(public template_name: String, public member: String, public kind: String) {} }
class ComponentDescriptor { construct(public component: String, public template_input: String, public bindings: List<ComponentBinding>) {} }
fn component_bindings(): List<ComponentBinding> { mut bindings: List<ComponentBinding> = List(); bindings.add(ComponentBinding("title", "title", "text")); bindings.add(ComponentBinding("click", "save", "event")); return bindings; }
fn dec Component() { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("component", ComponentDescriptor(target.name, "templates/card.html", component_bindings())); } _ => {} } } }
@Component share class Card { public inmut title: String; save(): Void {} }
fn main(): Void {}
"#,
    );

    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project.0, &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    assert!(frontend.checked.functions.contains_key("_zirk_render_Card"));
    assert!(
        frontend
            .checked
            .functions
            .contains_key("_zirk_event_Card_click")
    );
    assert!(frontend.sources.files().any(|(_, source)| {
        source
            .name()
            .ends_with("zirk_framework_components_generated.zrk")
    }));
    assert_eq!(frontend.component_template_maps.len(), 2);
    assert!(frontend.component_template_maps.iter().all(|mapping| {
        mapping.template.file == "demo.components/templates/card.html"
            && mapping.generated_file == "src/zirk_framework_components_generated.zrk"
            && mapping.generated_line > 0
            && !mapping.member.is_empty()
    }));
}

#[test]
fn generated_provider_factories_obey_declaration_visibility() {
    let project = TempProject::new();
    project.write(
        "providers.zrk",
        r#"share class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
share fn dec Provide(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); } _ => {} } } }
fn no_dependencies(): Array<String> { return []; }
share class Clock { construct() {} }
@Provide("Clock", "application", no_dependencies()) fn clock(): Clock { return Clock(); }
"#,
    );
    project.write(
        "services.zrk",
        r#"import { Clock } from "./providers";
import { Provide } from "./providers";
share class UserService { construct(clock: Clock) {} }
@Provide("UserService", "request", ["Clock"]) share fn user_service(clock: Clock): UserService { return UserService(clock); }
"#,
    );
    project.write(
        "main.zrk",
        "import { user_service } from \"./services\"; fn main(): Void {}",
    );

    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink).is_none());
    assert!(
        sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.message.contains("not accessible")
                || diagnostic.message.contains("not visible")
                || diagnostic.message.contains("private")
                || diagnostic.cause.as_deref().is_some_and(|cause| {
                    cause.contains("clock") || cause.contains("without `share`")
                })
        }),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );
}

#[test]
fn provider_graph_rejects_ambiguous_generic_and_multihop_cyclic_dependencies() {
    let project = TempProject::new();
    let decorator = r#"class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
fn dec Provide(token: String, qualifier: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, qualifier, target.name, "", "application", dependencies)); } _ => {} } } }
fn no_dependencies(): Array<String> { return []; }
"#;

    project.write(
        "main.zrk",
        &format!(
            "{decorator}\nshare class Clock {{ construct() {{}} }}\nshare class Service {{ construct(clock: Clock) {{}} }}\n@Provide(\"Clock\", \"wall\", no_dependencies()) share fn wall_clock(): Clock {{ return Clock(); }}\n@Provide(\"Clock\", \"monotonic\", no_dependencies()) share fn monotonic_clock(): Clock {{ return Clock(); }}\n@Provide(\"Service\", \"\", [\"Clock\"]) share fn service(clock: Clock): Service {{ return Service(clock); }}\nfn main(): Void {{}}"
        ),
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink).is_none());
    assert!(
        sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.message.contains("framework provider graph")
                && diagnostic.cause.as_deref().is_some_and(|cause| {
                    cause.contains("multiple providers")
                        && cause.contains("service")
                        && cause.contains("Clock")
                        && cause.contains("parameter 0")
                })
        }),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );

    project.write(
        "main.zrk",
        &format!(
            "{decorator}\nshare class User {{ construct() {{}} }}\nshare class Order {{ construct() {{}} }}\nshare class Repository<T> {{ construct() {{}} }}\nshare class UserService {{ construct(repository: Repository<User>) {{}} }}\n@Provide(\"Repository<Order>\", \"\", no_dependencies()) share fn order_repository(): Repository<Order> {{ return Repository<Order>(); }}\n@Provide(\"UserService\", \"\", [\"Repository<User>\"]) share fn user_service(repository: Repository<User>): UserService {{ return UserService(repository); }}\nfn main(): Void {{}}"
        ),
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink).is_none());
    assert!(
        sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.message.contains("framework provider graph")
                && diagnostic.cause.as_deref().is_some_and(|cause| {
                    cause.contains("incompatible generic")
                        && cause.contains("user_service")
                        && cause.contains("Repository<User>")
                        && cause.contains("parameter 0")
                })
        }),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );

    project.write(
        "main.zrk",
        &format!(
            "{decorator}\nshare class A {{ construct(b: B) {{}} }}\nshare class B {{ construct(c: C) {{}} }}\nshare class C {{ construct(a: A) {{}} }}\n@Provide(\"A\", \"\", [\"B\"]) share fn provider_a(b: B): A {{ return A(b); }}\n@Provide(\"B\", \"\", [\"C\"]) share fn provider_b(c: C): B {{ return B(c); }}\n@Provide(\"C\", \"\", [\"A\"]) share fn provider_c(a: A): C {{ return C(a); }}\nfn main(): Void {{}}"
        ),
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink).is_none());
    assert!(
        sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.message.contains("framework provider graph")
                && diagnostic.cause.as_deref().is_some_and(|cause| {
                    cause.contains("provider dependency cycle")
                        && cause.contains("provider_a -> provider_b -> provider_c -> provider_a")
                })
        }),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );
}

#[test]
fn imported_decorator_reads_only_its_target_snapshot_across_modules() {
    let project = TempProject::new();
    project.write(
        "routes.zrk",
        r#"share class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
share fn dec Route() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/" + target.name, target.name, "Void", "application/json")); } _ => {} } } }
"#,
    );
    project.write(
        "controllers.zrk",
        "import { Route } from \"./routes\"; @Route share fn about(): Void {}",
    );
    project.write(
        "main.zrk",
        "import { about } from \"./controllers\"; fn main(): Void { about(); }",
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project.path("main.zrk"), &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    assert_eq!(frontend.framework_metadata.len(), 1);
    assert_eq!(frontend.framework_metadata[0].target_name, "about");
    assert_eq!(
        frontend.framework_metadata[0].target_reference.module(),
        "controllers"
    );
}

#[test]
fn persistence_mappings_generate_checked_typed_rows_and_adapters() {
    let project = TempProject::new();
    project.write(
        "entity.zrk",
        r#"class PersistenceFieldDescriptor { construct(public field: String, public column: String, public codec: String, public key: Boolean, public relation: String) {} }
class PersistenceConstraintDescriptor { construct(public name: String, public kind: String, public fields: Array<String>) {} }
class PersistenceDescriptor { construct(public entity: String, public table: String, public fields: List<PersistenceFieldDescriptor>, public constraints: List<PersistenceConstraintDescriptor>) {} }
fn persistence_fields(): List<PersistenceFieldDescriptor> { mut fields: List<PersistenceFieldDescriptor> = List(); fields.add(PersistenceFieldDescriptor("id", "user_id", "int32", true, "")); fields.add(PersistenceFieldDescriptor("name", "display_name", "string", false, "")); return fields; }
fn persistence_constraints(): List<PersistenceConstraintDescriptor> { mut constraints: List<PersistenceConstraintDescriptor> = List(); constraints.add(PersistenceConstraintDescriptor("users_name_idx", "index", ["name"])); return constraints; }
fn dec Entity() { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("persistence", PersistenceDescriptor(target.name, "users", persistence_fields(), persistence_constraints())); } _ => {} } } }
@Entity share class User { public inmut id: Int32; public inmut name: String; }
"#,
    );

    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project.path("entity.zrk"), &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    assert!(
        frontend
            .checked
            .functions
            .keys()
            .any(|name| name.starts_with("_zirk_to_row_"))
    );
    assert!(frontend.sources.files().any(|(_, source)| {
        source
            .name()
            .ends_with("zirk_framework_persistence_generated.zrk")
    }));
    assert_eq!(frontend.persistence_mapping_maps.len(), 2);
    assert!(
        frontend
            .persistence_mapping_maps
            .iter()
            .all(|mapping| mapping.field == "id" || mapping.field == "name")
    );
}

#[test]
fn spring_like_demo_generates_a_typed_persistence_adapter() {
    let project = TempProject::new();
    project.write(
        "entity.zrk",
        include_str!("../../../demo/64-spring-service/src/entity.zrk"),
    );

    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project.path("entity.zrk"), &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    let generated = frontend
        .sources
        .files()
        .find(|(_, source)| {
            source
                .name()
                .ends_with("zirk_framework_persistence_generated.zrk")
        })
        .map(|(_, source)| source.text())
        .expect("typed row and adapter source");
    assert!(generated.contains("share class ZirkPersistenceRow_"));
    assert!(generated.contains("share fn _zirk_to_row_"));
    assert!(generated.contains("entity.id, entity.name"));
    assert_eq!(
        frontend
            .persistence_mapping_maps
            .iter()
            .map(|mapping| mapping.field.as_str())
            .collect::<std::collections::BTreeSet<_>>(),
        ["id", "name"].into()
    );
}

#[test]
fn persistence_mappings_reject_incompatible_codecs_before_generating_sources() {
    let project = TempProject::new();
    project.write(
        "entity.zrk",
        r#"class PersistenceFieldDescriptor { construct(public field: String, public column: String, public codec: String, public key: Boolean, public relation: String) {} }
class PersistenceConstraintDescriptor { construct(public name: String, public kind: String, public fields: Array<String>) {} }
class PersistenceDescriptor { construct(public entity: String, public table: String, public fields: List<PersistenceFieldDescriptor>, public constraints: List<PersistenceConstraintDescriptor>) {} }
fn persistence_fields(): List<PersistenceFieldDescriptor> { mut fields: List<PersistenceFieldDescriptor> = List(); fields.add(PersistenceFieldDescriptor("id", "user_id", "string", true, "")); return fields; }
fn no_constraints(): List<PersistenceConstraintDescriptor> { return List(); }
fn dec Entity() { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("persistence", PersistenceDescriptor(target.name, "users", persistence_fields(), no_constraints())); } _ => {} } } }
@Entity share class User { public inmut id: Int32; }
"#,
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&project.path("entity.zrk"), &mut sink).is_none());
    assert!(
        sink.diagnostics().iter().any(|diagnostic| {
            diagnostic
                .cause
                .as_deref()
                .is_some_and(|cause| cause.contains("incompatible with codec"))
        }),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );
    assert!(
        !sink
            .diagnostics()
            .iter()
            .any(
                |diagnostic| diagnostic.location.as_ref().is_some_and(|location| location
                    .file
                    .ends_with("zirk_framework_persistence_generated.zrk"))
            )
    );
}

#[test]
fn persistence_mappings_resolve_relations_to_typed_entity_keys() {
    let project = TempProject::new();
    project.write(
        "entities.zrk",
        r#"class PersistenceFieldDescriptor { construct(public field: String, public column: String, public codec: String, public key: Boolean, public relation: String) {} }
class PersistenceConstraintDescriptor { construct(public name: String, public kind: String, public fields: Array<String>) {} }
class PersistenceDescriptor { construct(public entity: String, public table: String, public fields: List<PersistenceFieldDescriptor>, public constraints: List<PersistenceConstraintDescriptor>) {} }
fn no_constraints(): List<PersistenceConstraintDescriptor> { return List(); }
fn user_fields(): List<PersistenceFieldDescriptor> { mut fields: List<PersistenceFieldDescriptor> = List(); fields.add(PersistenceFieldDescriptor("id", "user_id", "int32", true, "")); return fields; }
fn post_fields(): List<PersistenceFieldDescriptor> { mut fields: List<PersistenceFieldDescriptor> = List(); fields.add(PersistenceFieldDescriptor("id", "post_id", "int32", true, "")); fields.add(PersistenceFieldDescriptor("author", "author_id", "int32", false, "User")); return fields; }
fn dec UserEntity() { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("persistence", PersistenceDescriptor(target.name, "users", user_fields(), no_constraints())); } _ => {} } } }
fn dec PostEntity() { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("persistence", PersistenceDescriptor(target.name, "posts", post_fields(), no_constraints())); } _ => {} } } }
@UserEntity share class User { public inmut id: Int32; }
@PostEntity share class Post { public inmut id: Int32; public inmut author: User; }
"#,
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project.path("entities.zrk"), &mut sink)
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    assert_eq!(frontend.persistence_mapping_maps.len(), 3);
    let (_, generated) = frontend
        .sources
        .files()
        .find(|(_, source)| {
            source
                .name()
                .ends_with("zirk_framework_persistence_generated.zrk")
        })
        .expect("generated persistence source");
    assert!(generated.text().contains("entity.author.id"));
    assert!(
        frontend
            .checked
            .functions
            .keys()
            .filter(|name| name.starts_with("_zirk_to_row_"))
            .count()
            == 2
    );
}

#[test]
fn invalid_component_template_reports_the_exact_binding_range() {
    let project = TempProject::new();
    fs::create_dir_all(project.path("templates")).unwrap();
    fs::create_dir_all(project.path("gen/src")).unwrap();
    fs::create_dir_all(project.path("src")).unwrap();
    project.write("templates/card.html", "<p>{{ missing }}</p>");
    project.write(
        "gen/.zkinit",
        "project { name: \"acme.template-generator\"; version: \"1.0.0\"; type: package; }",
    );
    project.write(
        "gen/src/package.zrk",
        "package acme.template-generator; share fn placeholder(): Void {}",
    );
    let generator_root = project.path("gen");
    let generator_manifest =
        zirk_cli::project::read_manifest(&generator_root.join(".zkinit")).unwrap();
    let hash =
        zirk_cli::project::package_integrity_hash(&generator_root, &generator_manifest).unwrap();
    let locked = zirk_cli::project::LockedPackage {
        name: "acme.template-generator".into(),
        version: "1.0.0".into(),
        source: "local".into(),
        locator: "path:gen".into(),
        revision: None,
        registry_identity: None,
        signing_key_id: None,
        hash: format!("sha256:{hash}"),
        package_root: "src/package.zrk".into(),
    };
    project.write(
        "zirk.lock",
        &zirk_cli::project::format_lockfile(&zirk_cli::project::Lockfile {
            packages: [(locked.name.clone(), locked)].into(),
        }),
    );
    project.write(
        "src/main.zrk",
        r#"class ComponentBinding { construct(public template_name: String, public member: String, public kind: String) {} }
class ComponentDescriptor { construct(public component: String, public template_input: String, public bindings: List<ComponentBinding>) {} }
fn component_bindings(): List<ComponentBinding> { mut bindings: List<ComponentBinding> = List(); bindings.add(ComponentBinding("missing", "missing", "text")); return bindings; }
fn dec Component() { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("component", ComponentDescriptor(target.name, "templates/card.html", component_bindings())); } _ => {} } } }
@Component share class Card { public inmut title: String; }
"#,
    );
    project.write(
        ".zkinit",
        "project { name: \"demo.invalid-component\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.template-generator: { from: \"path:gen\"; version: \"=1.0.0\"; } }\ngenerators { components: { package: \"acme.template-generator\"; version: \"1.0.0\"; inputs: [\"templates/card.html\"]; output: \"generated/views\"; budget: { max_steps: 100; max_input_bytes: 2048; max_output_bytes: 4096; max_files: 4; }; } }\n",
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&project.0, &mut sink).is_none());
    let diagnostic = sink
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.message == "component template binding is invalid")
        .expect("invalid template diagnostic");
    let location = diagnostic.location.as_ref().expect("template location");
    assert!(std::path::Path::new(&location.file).ends_with("templates/card.html"));
    assert_eq!((location.line, location.column), (1, 4));
    assert_eq!(diagnostic.snippet.as_ref().unwrap().width, 13);
    assert_eq!(
        diagnostic.cause.as_deref(),
        Some("template references an unknown component member")
    );
}
