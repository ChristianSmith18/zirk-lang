//! The frontend driver: loading, parsing, and checking without lowering.
//!
//! This module is independent of `zirk-ir`, `zirk-codegen-llvm`, the linker,
//! and the runtime. It is the shared half of both `zirk` and `zirk-check`.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zirk_diagnostics::{Color, DiagnosticSink, RenderStyle, SourceFile, SourceMap};

/// Result of a successful frontend run.
pub struct FrontendResult {
    pub program: zirk_ast::Program,
    pub checked: zirk_sema::CheckedProgram,
    pub decorator_origins: Vec<zirk_decorators::ExpansionOrigin>,
    pub framework_metadata: Vec<zirk_decorators::TargetMetadataEmission>,
    pub package_framework_metadata: Vec<crate::zpkg::PortableFrameworkRecord>,
    pub framework_metadata_graph: Vec<crate::zpkg::PortableFrameworkRecord>,
    pub route_parameter_bindings: Vec<crate::zpkg::PortableRouteParameterBinding>,
    pub component_template_maps: Vec<crate::zpkg::PortableComponentTemplateMap>,
    pub persistence_mapping_maps: Vec<crate::zpkg::PortablePersistenceMappingMap>,
    pub provider_plan: zirk_decorators::ProviderPlan,
    pub sources: SourceMap,
    pub module_roots: crate::modules::ModuleRoots,
    pub project: Option<crate::modules::ProjectContext>,
}

/// Loads, parses, resolves, and checks the program rooted at `path`.
///
/// On failure it returns `None` and `sink` contains the diagnostics that
/// explain why. On success it returns the merged program and the checked tree.
pub fn run_frontend(path: &Path, sink: &mut DiagnosticSink) -> Option<FrontendResult> {
    run_frontend_editing(path, &|_, _| {}, sink)
}

/// A change to the loaded program made before it is checked.
pub type ProgramEdit<'a> = &'a dyn Fn(&mut zirk_ast::Program, &SourceMap);

/// [`run_frontend`] with `edit` applied to the merged program.
pub fn run_frontend_editing(
    path: &Path,
    edit: ProgramEdit<'_>,
    sink: &mut DiagnosticSink,
) -> Option<FrontendResult> {
    let mut loaded = load_target(path, sink)?;
    if sink.has_errors() {
        // Loading recovered enough to continue, but the errors already make the
        // program invalid. Returning None keeps the contract simple: a Some
        // result is one that a backend pass may attempt to lower.
        return None;
    }
    let package_framework_metadata = load_package_framework_metadata(&loaded, sink)?;

    let mut program = merge(&mut loaded, sink);
    if let Err(error) = crate::zpkg::load_portable_generic_templates(
        &mut program,
        &mut loaded.sources,
        &loaded.module_roots,
    ) {
        sink.emit(
            zirk_diagnostics::Diagnostic::error(
                crate::codes::PACKAGE_RESOLUTION,
                "could not import a verified generic package template",
            )
            .with_cause(error.0)
            .with_help("reinstall the package artifact with `zirk install`"),
        );
        return None;
    }
    edit(&mut program, &loaded.sources);
    if !install_framework_route_factory_placeholder(&mut loaded.sources, &mut program, sink) {
        return None;
    }
    let globals = project_global_specs(loaded.project.as_ref());
    let expansion = check_and_expand_decorators(
        &mut loaded.sources,
        &program,
        &globals,
        loaded.project.as_ref(),
        None,
        sink,
    );
    if let Err(error) =
        crate::zpkg::attach_imported_decorator_origins(&loaded.module_roots, &loaded.sources, sink)
    {
        sink.emit(
            zirk_diagnostics::Diagnostic::error(
                crate::codes::PACKAGE_RESOLUTION,
                "could not restore imported decorator provenance",
            )
            .with_cause(error.0)
            .with_help("reinstall the package artifact with `zirk install`"),
        );
    }
    let (program, checked, decorator_origins, framework_metadata) = expansion?;
    if sink.has_errors() {
        return None;
    }
    let (framework_metadata_graph, provider_plan, route_parameter_bindings) =
        aggregate_framework_metadata_graph(
            &loaded,
            &framework_metadata,
            package_framework_metadata.clone(),
            sink,
        )?;
    let mut program = checked.expanded_program.clone().unwrap_or(program);
    let (checked, component_template_maps) = check_generated_component_templates(
        &mut loaded.sources,
        &mut program,
        &globals,
        &framework_metadata_graph,
        &framework_metadata,
        loaded.project.as_ref(),
        checked,
        None,
        sink,
    )?;
    let (checked, persistence_mapping_maps) = check_generated_persistence_mappings(
        &mut loaded.sources,
        &mut program,
        &globals,
        &framework_metadata_graph,
        &framework_metadata,
        loaded.project.as_ref(),
        checked,
        None,
        sink,
    )?;
    let checked = check_generated_provider_factories(
        &mut loaded.sources,
        &mut program,
        &globals,
        &provider_plan,
        &framework_metadata,
        &framework_metadata_graph,
        &route_parameter_bindings,
        loaded
            .project
            .as_ref()
            .map_or("<local>", |project| project.manifest.name.as_str()),
        checked,
        None,
        sink,
    )?;

    Some(FrontendResult {
        program,
        checked,
        decorator_origins,
        framework_metadata,
        package_framework_metadata,
        framework_metadata_graph,
        route_parameter_bindings,
        component_template_maps,
        persistence_mapping_maps,
        provider_plan,
        sources: loaded.sources,
        module_roots: loaded.module_roots,
        project: loaded.project,
    })
}

/// Like [`run_frontend`], but keeps the checked program when the checker
/// reported errors: `zirk check --types` still renders the entries it
/// managed to resolve (spec `zirk-check`, "Type map on a file with
/// errors").
pub fn run_frontend_lenient(path: &Path, sink: &mut DiagnosticSink) -> Option<FrontendResult> {
    run_frontend_lenient_with_overlay(path, &std::collections::HashMap::new(), sink)
}

/// [`run_frontend_lenient`] reading entry text from `overlay` before the
/// filesystem — the language server's entry point, where the open document
/// is the editor's in-memory text rather than the bytes on disk.
pub fn run_frontend_lenient_with_overlay(
    path: &Path,
    overlay: &std::collections::HashMap<PathBuf, String>,
    sink: &mut DiagnosticSink,
) -> Option<FrontendResult> {
    let mut loaded = if path.is_dir() || path.file_name().is_some_and(|name| name == ".zkinit") {
        crate::modules::load_project_with_overlay(path, overlay, sink)?
    } else if crate::project::discover(path).is_some() {
        crate::modules::load_project_entry_with_overlay(path, path, overlay, sink)?
    } else {
        crate::modules::load_with_overlay(path, overlay, sink)?
    };
    let package_framework_metadata = load_package_framework_metadata(&loaded, sink)?;
    if sink.has_errors() {
        return None;
    }

    let mut program = merge(&mut loaded, sink);
    if !install_framework_route_factory_placeholder(&mut loaded.sources, &mut program, sink) {
        return None;
    }
    let globals = project_global_specs(loaded.project.as_ref());
    let (program, checked, decorator_origins, framework_metadata) = check_and_expand_decorators(
        &mut loaded.sources,
        &program,
        &globals,
        loaded.project.as_ref(),
        None,
        sink,
    )?;
    let (framework_metadata_graph, provider_plan, route_parameter_bindings) =
        aggregate_framework_metadata_graph(
            &loaded,
            &framework_metadata,
            package_framework_metadata.clone(),
            sink,
        )?;
    let mut program = checked.expanded_program.clone().unwrap_or(program);
    let (checked, component_template_maps) = check_generated_component_templates(
        &mut loaded.sources,
        &mut program,
        &globals,
        &framework_metadata_graph,
        &framework_metadata,
        loaded.project.as_ref(),
        checked,
        None,
        sink,
    )?;
    let (checked, persistence_mapping_maps) = check_generated_persistence_mappings(
        &mut loaded.sources,
        &mut program,
        &globals,
        &framework_metadata_graph,
        &framework_metadata,
        loaded.project.as_ref(),
        checked,
        None,
        sink,
    )?;
    let checked = check_generated_provider_factories(
        &mut loaded.sources,
        &mut program,
        &globals,
        &provider_plan,
        &framework_metadata,
        &framework_metadata_graph,
        &route_parameter_bindings,
        loaded
            .project
            .as_ref()
            .map_or("<local>", |project| project.manifest.name.as_str()),
        checked,
        None,
        sink,
    )?;
    Some(FrontendResult {
        program,
        checked,
        decorator_origins,
        framework_metadata,
        package_framework_metadata,
        framework_metadata_graph,
        route_parameter_bindings,
        component_template_maps,
        persistence_mapping_maps,
        provider_plan,
        sources: loaded.sources,
        module_roots: loaded.module_roots,
        project: loaded.project,
    })
}

/// Best-effort semantic frontend for editor requests. Unlike the CLI's
/// lenient check mode, it retains a partial snapshot when an imported file or
/// declared package is not resolved yet, so import completion can help the
/// user repair the current line. Project validation, root authorization, and
/// compiler diagnostics are unchanged; non-import loading failures still
/// produce no frontend result.
pub fn run_frontend_ide_with_overlay(
    path: &Path,
    overlay: &std::collections::HashMap<PathBuf, String>,
    sink: &mut DiagnosticSink,
) -> Option<FrontendResult> {
    run_frontend_ide_with_overlay_cancellable(path, overlay, None, sink)
}

/// Editor frontend that can abandon obsolete type checking when the document
/// changes. Module loading is checked at phase boundaries; the semantic
/// checker also polls the shared token during expression and statement walks.
pub fn run_frontend_ide_with_overlay_cancellable(
    path: &Path,
    overlay: &std::collections::HashMap<PathBuf, String>,
    cancellation: Option<Arc<AtomicBool>>,
    sink: &mut DiagnosticSink,
) -> Option<FrontendResult> {
    let mut loaded = if path.is_dir() || path.file_name().is_some_and(|name| name == ".zkinit") {
        crate::modules::load_project_with_overlay(path, overlay, sink)?
    } else if crate::project::discover(path).is_some() {
        crate::modules::load_project_entry_with_overlay(path, path, overlay, sink)?
    } else {
        crate::modules::load_with_overlay(path, overlay, sink)?
    };
    let package_framework_metadata = load_package_framework_metadata(&loaded, sink)?;
    if cancellation
        .as_ref()
        .is_some_and(|token| token.load(Ordering::Relaxed))
    {
        return None;
    }
    // A dropped error may be of any kind.
    let only_unresolved_imports = sink.suppressed() == 0
        && sink
            .diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.severity == zirk_diagnostics::Severity::Error)
            .all(|diagnostic| {
                diagnostic.code == crate::codes::UNREADABLE_FILE
                    || diagnostic.code == crate::codes::PACKAGE_RESOLUTION
            });
    if sink.has_errors() && !only_unresolved_imports {
        return None;
    }

    let mut program = merge(&mut loaded, sink);
    if !install_framework_route_factory_placeholder(&mut loaded.sources, &mut program, sink) {
        return None;
    }
    let globals = project_global_specs(loaded.project.as_ref());
    let analysis = match &cancellation {
        _ if !program.decorator_syntax_spans.is_empty()
            || !program.decorator_declarations.is_empty() =>
        {
            check_and_expand_decorators(
                &mut loaded.sources,
                &program,
                &globals,
                loaded.project.as_ref(),
                cancellation.clone(),
                sink,
            )
        }
        Some(token) => {
            let checked = zirk_sema::check_with_globals_cancellable(
                &mut loaded.sources,
                &program,
                &globals,
                token.clone(),
                sink,
            )?;
            let expanded = checked
                .expanded_program
                .clone()
                .unwrap_or_else(|| program.clone());
            Some((expanded, checked, Vec::new(), Vec::new()))
        }
        None => Some((
            program.clone(),
            zirk_sema::check_with_globals(&mut loaded.sources, &program, &globals, sink),
            Vec::new(),
            Vec::new(),
        )),
    };
    if let Err(error) =
        crate::zpkg::attach_imported_decorator_origins(&loaded.module_roots, &loaded.sources, sink)
    {
        sink.emit(
            zirk_diagnostics::Diagnostic::error(
                crate::codes::PACKAGE_RESOLUTION,
                "could not restore imported decorator provenance",
            )
            .with_cause(error.0)
            .with_help("reinstall the package artifact with `zirk install`"),
        );
    }
    let (program, checked, decorator_origins, framework_metadata) = analysis?;
    if cancellation
        .as_ref()
        .is_some_and(|token| token.load(Ordering::Relaxed))
    {
        return None;
    }
    let (framework_metadata_graph, provider_plan, route_parameter_bindings) =
        aggregate_framework_metadata_graph(
            &loaded,
            &framework_metadata,
            package_framework_metadata.clone(),
            sink,
        )?;
    let mut program = checked.expanded_program.clone().unwrap_or(program);
    let (checked, component_template_maps) = check_generated_component_templates(
        &mut loaded.sources,
        &mut program,
        &globals,
        &framework_metadata_graph,
        &framework_metadata,
        loaded.project.as_ref(),
        checked,
        cancellation.clone(),
        sink,
    )?;
    let (checked, persistence_mapping_maps) = check_generated_persistence_mappings(
        &mut loaded.sources,
        &mut program,
        &globals,
        &framework_metadata_graph,
        &framework_metadata,
        loaded.project.as_ref(),
        checked,
        cancellation.clone(),
        sink,
    )?;
    let checked = check_generated_provider_factories(
        &mut loaded.sources,
        &mut program,
        &globals,
        &provider_plan,
        &framework_metadata,
        &framework_metadata_graph,
        &route_parameter_bindings,
        loaded
            .project
            .as_ref()
            .map_or("<local>", |project| project.manifest.name.as_str()),
        checked,
        cancellation.clone(),
        sink,
    )?;
    Some(FrontendResult {
        program,
        checked,
        decorator_origins,
        framework_metadata,
        package_framework_metadata,
        framework_metadata_graph,
        route_parameter_bindings,
        component_template_maps,
        persistence_mapping_maps,
        provider_plan,
        sources: loaded.sources,
        module_roots: loaded.module_roots,
        project: loaded.project,
    })
}

fn load_target(path: &Path, sink: &mut DiagnosticSink) -> Option<crate::modules::Crate> {
    if path.is_dir() || path.file_name().is_some_and(|name| name == ".zkinit") {
        crate::modules::load_project(path, sink)
    } else if crate::project::discover(path).is_some() {
        crate::modules::load_project_entry(path, path, sink)
    } else {
        crate::modules::load(path, sink)
    }
}

fn load_package_framework_metadata(
    loaded: &crate::modules::Crate,
    sink: &mut DiagnosticSink,
) -> Option<Vec<crate::zpkg::PortableFrameworkRecord>> {
    match crate::zpkg::load_reachable_framework_metadata(
        &loaded.sources,
        &loaded.module_roots.precompiled,
    ) {
        Ok(metadata) => Some(metadata),
        Err(error) => {
            sink.emit(
                zirk_diagnostics::Diagnostic::error(
                    crate::codes::PACKAGE_RESOLUTION,
                    "could not load framework metadata from the locked package graph",
                )
                .with_cause(error.0)
                .with_help("reinstall the locked package artifact with `zirk install`"),
            );
            None
        }
    }
}

fn aggregate_framework_metadata_graph(
    loaded: &crate::modules::Crate,
    local: &[zirk_decorators::TargetMetadataEmission],
    mut package_records: Vec<crate::zpkg::PortableFrameworkRecord>,
    sink: &mut DiagnosticSink,
) -> Option<(
    Vec<crate::zpkg::PortableFrameworkRecord>,
    zirk_decorators::ProviderPlan,
    Vec<crate::zpkg::PortableRouteParameterBinding>,
)> {
    let (root, package) = loaded.project.as_ref().map_or_else(
        || (loaded.module_roots.local_root.as_path(), "<local>"),
        |project| (project.root.as_path(), project.manifest.name.as_str()),
    );
    let local_records =
        crate::zpkg::build_reachable_framework_records(&loaded.sources, local, root, package);
    match local_records {
        Ok(local_records) => package_records.extend(local_records),
        Err(error) => {
            sink.emit(
                zirk_diagnostics::Diagnostic::error(
                    zirk_diagnostics::Code::new("E0497"),
                    "could not create portable framework metadata references",
                )
                .with_cause(error.0),
            );
            return None;
        }
    }
    package_records.sort_by(|left, right| {
        (
            &left.target.package,
            &left.target.module,
            left.target_source.start,
            &left.target.id,
            &left.schema,
            left.application.start,
        )
            .cmp(&(
                &right.target.package,
                &right.target.module,
                right.target_source.start,
                &right.target.id,
                &right.schema,
                right.application.start,
            ))
    });
    if let Err(error) = crate::zpkg::validate_framework_metadata_graph(&package_records) {
        sink.emit(
            zirk_diagnostics::Diagnostic::error(
                zirk_diagnostics::Code::new("E0497"),
                "framework metadata graph contains conflicting declarations",
            )
            .with_cause(error.0),
        );
        return None;
    }
    let route_parameter_bindings =
        match crate::zpkg::build_portable_route_parameter_bindings(&package_records) {
            Ok(bindings) => bindings,
            Err(error) => {
                sink.emit(
                    zirk_diagnostics::Diagnostic::error(
                        zirk_diagnostics::Code::new("E0497"),
                        "framework route parameter metadata is invalid",
                    )
                    .with_cause(error.0),
                );
                return None;
            }
        };
    let provider_plan = match crate::zpkg::resolve_framework_provider_graph(&package_records) {
        Ok(plan) => plan,
        Err(error) => {
            sink.emit(
                zirk_diagnostics::Diagnostic::error(
                    zirk_diagnostics::Code::new("E0497"),
                    "framework provider graph contains unresolved dependencies",
                )
                .with_cause(error.0)
                .with_help("provide one visible compatible provider for each injected constructor parameter"),
            );
            return None;
        }
    };
    Some((package_records, provider_plan, route_parameter_bindings))
}

fn provider_declaration_file<'a>(
    program: &zirk_ast::Program,
    sources: &'a SourceMap,
    reference: &zirk_decorators::DeclarationReference,
    local_package: &str,
) -> Option<&'a str> {
    let span = program
        .functions
        .iter()
        .find(|function| function.name.name == reference.declaration())
        .map(|function| function.span)
        .or_else(|| {
            program
                .classes
                .iter()
                .find(|class| class.name.name == reference.declaration())
                .map(|class| class.span)
        })?;
    let file = sources.file(span.file);
    if let Some(identity) = file.identity()
        && (!(identity.package == reference.package()
            || (identity.package == "local" && reference.package() == local_package))
            || !(identity.canonical_module_path == reference.module()
                || identity
                    .canonical_module_path
                    .ends_with(&format!(".{}", reference.module()))))
    {
        return None;
    }
    Some(file.name())
}

fn relative_import_path(from_file: &str, to_file: &str) -> Option<String> {
    let from_directory = Path::new(from_file).parent()?;
    let target = Path::new(to_file).with_extension("");
    let from_parts = from_directory.components().collect::<Vec<_>>();
    let target_parts = target.components().collect::<Vec<_>>();
    let common = from_parts
        .iter()
        .zip(&target_parts)
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts = vec!["..".to_owned(); from_parts.len().saturating_sub(common)];
    parts.extend(
        target_parts[common..]
            .iter()
            .map(|component| component.as_os_str().to_string_lossy().into_owned()),
    );
    if parts.is_empty() {
        return None;
    }
    let mut path = parts.join("/");
    if !path.starts_with('.') {
        path.insert_str(0, "./");
    }
    Some(path)
}

#[allow(clippy::too_many_arguments)]
fn check_generated_component_templates(
    sources: &mut SourceMap,
    program: &mut zirk_ast::Program,
    globals: &[zirk_sema::ProjectGlobalSpec],
    metadata_graph: &[crate::zpkg::PortableFrameworkRecord],
    emissions: &[zirk_decorators::TargetMetadataEmission],
    project: Option<&crate::modules::ProjectContext>,
    existing: zirk_sema::CheckedProgram,
    cancellation: Option<Arc<AtomicBool>>,
    sink: &mut DiagnosticSink,
) -> Option<(
    zirk_sema::CheckedProgram,
    Vec<crate::zpkg::PortableComponentTemplateMap>,
)> {
    // Portable references receive a package-qualified ID after aggregation, so
    // comparing that ID with the frontend's local reference ID drops local
    // records. Match the stable declaration coordinates and decorator instead.
    let local_emissions = emissions
        .iter()
        .map(|emission| {
            (
                emission.target_reference.module(),
                emission.target_reference.declaration(),
                emission.decorator_name.as_str(),
            )
        })
        .collect::<std::collections::HashSet<_>>();
    let components = metadata_graph
        .iter()
        .filter(|record| {
            record.schema == "component"
                && local_emissions.contains(&(
                    record.target.module.as_str(),
                    record.target.declaration.as_str(),
                    record.decorator_name.as_str(),
                ))
        })
        .collect::<Vec<_>>();
    if components.is_empty() {
        return Some((existing, Vec::new()));
    }
    let Some(project) = project else {
        sink.emit(zirk_diagnostics::Diagnostic::error(
            zirk_diagnostics::Code::new("E0498"),
            "component templates require a project with declared generator inputs",
        ));
        return None;
    };
    let root = project
        .root
        .canonicalize()
        .unwrap_or_else(|_| project.root.clone());
    let lock = match crate::project::read_lockfile(&root.join("zirk.lock")) {
        Ok(lock) => lock,
        Err(error) => {
            sink.emit(
                zirk_diagnostics::Diagnostic::error(
                    zirk_diagnostics::Code::new("E0498"),
                    "component template inputs require a valid `zirk.lock`",
                )
                .with_cause(error.to_string()),
            );
            return None;
        }
    };
    let generators = match crate::project::validate_generators(&project.manifest, &lock, &root) {
        Ok(generators) => generators,
        Err(error) => {
            sink.emit(
                zirk_diagnostics::Diagnostic::error(
                    zirk_diagnostics::Code::new("E0498"),
                    "component template generator declarations are invalid",
                )
                .with_cause(error.to_string()),
            );
            return None;
        }
    };
    let generated_file_name = Path::new(sources.entry().name())
        .with_file_name("zirk_framework_components_generated.zrk")
        .to_string_lossy()
        .into_owned();
    let generated_relative = Path::new(sources.entry().name())
        .canonicalize()
        .ok()?
        .with_file_name("zirk_framework_components_generated.zrk")
        .strip_prefix(&root)
        .ok()?
        .to_path_buf();
    let mut generated_source = String::new();
    let mut generated_origins = Vec::new();
    let mut template_maps = Vec::new();
    let mut imports = std::collections::BTreeSet::new();
    for record in &components {
        let Some(component_name) = portable_component_field(&record.descriptor, "component")
            .and_then(portable_framework_string)
        else {
            sink.emit(framework_record_error(
                sources,
                record,
                "component descriptor has no component name",
            ));
            return None;
        };
        if component_name != record.target.declaration || record.target.visibility != "public" {
            sink.emit(framework_record_error(
                sources,
                record,
                "component descriptor must name its public decorated class",
            ));
            return None;
        }
        let Some(template_path) = portable_component_field(&record.descriptor, "template_input")
            .and_then(portable_framework_string)
        else {
            sink.emit(framework_record_error(
                sources,
                record,
                "component descriptor has no template input path",
            ));
            return None;
        };
        let Some(bindings_value) = portable_component_field(&record.descriptor, "bindings") else {
            sink.emit(framework_record_error(
                sources,
                record,
                "component descriptor has no binding list",
            ));
            return None;
        };
        let crate::zpkg::PortableFrameworkValue::Sequence(binding_values) = bindings_value else {
            sink.emit(framework_record_error(
                sources,
                record,
                "component descriptor bindings must be a sequence",
            ));
            return None;
        };
        let mut bindings = Vec::with_capacity(binding_values.len());
        for binding in binding_values {
            let Some(template_name) = portable_component_field(binding, "template_name")
                .and_then(portable_framework_string)
            else {
                sink.emit(framework_record_error(
                    sources,
                    record,
                    "component binding has no template name",
                ));
                return None;
            };
            let Some(member) =
                portable_component_field(binding, "member").and_then(portable_framework_string)
            else {
                sink.emit(framework_record_error(
                    sources,
                    record,
                    "component binding has no member name",
                ));
                return None;
            };
            let Some(kind) =
                portable_component_field(binding, "kind").and_then(portable_framework_string)
            else {
                sink.emit(framework_record_error(
                    sources,
                    record,
                    "component binding has no binding kind",
                ));
                return None;
            };
            let kind = match kind {
                "text" => zirk_decorators::ComponentBindingKind::Text,
                "input" => zirk_decorators::ComponentBindingKind::Input,
                "output" => zirk_decorators::ComponentBindingKind::Output,
                "event" => zirk_decorators::ComponentBindingKind::Event,
                _ => {
                    sink.emit(framework_record_error(
                        sources,
                        record,
                        "component binding uses an unsupported kind",
                    ));
                    return None;
                }
            };
            bindings.push(zirk_decorators::ComponentBinding {
                template_name: template_name.to_owned(),
                member: member.to_owned(),
                kind,
            });
        }

        let Some(generator) = generators.values().find(|generator| {
            generator
                .declaration
                .inputs
                .iter()
                .position(|declared| declared == Path::new(template_path))
                .is_some()
        }) else {
            sink.emit(framework_record_error(
                sources,
                record,
                "component template must be listed as a declared generator input",
            ));
            return None;
        };
        let input_index = generator
            .declaration
            .inputs
            .iter()
            .position(|declared| declared == Path::new(template_path))?;
        let canonical_template = &generator.inputs[input_index];
        let bytes = match std::fs::read(canonical_template) {
            Ok(bytes) => bytes,
            Err(error) => {
                sink.emit(framework_record_error(
                    sources,
                    record,
                    &format!("could not read declared component template: {error}"),
                ));
                return None;
            }
        };
        if bytes.len() as u64 > generator.declaration.budget.max_input_bytes {
            sink.emit(framework_record_error(
                sources,
                record,
                "component template exceeds its declared input byte budget",
            ));
            return None;
        }
        let template = match String::from_utf8(bytes) {
            Ok(template) => template,
            Err(_) => {
                sink.emit(framework_record_error(
                    sources,
                    record,
                    "component template must be valid UTF-8",
                ));
                return None;
            }
        };
        let template_source = sources.add(SourceFile::new(
            canonical_template.to_string_lossy(),
            template.clone(),
        ));

        let Some(crate::zpkg::PortableFrameworkValue::Record(target_fields)) =
            Some(&record.target_metadata)
        else {
            sink.emit(framework_record_error(
                sources,
                record,
                "component target has no typed member snapshot",
            ));
            return None;
        };
        if target_fields.get(17).is_some_and(|value| {
            matches!(value, crate::zpkg::PortableFrameworkValue::Sequence(items) if !items.is_empty())
        }) {
            sink.emit(framework_record_error(
                sources,
                record,
                "generic component templates are not supported in v1",
            ));
            return None;
        }
        let member_values = match target_fields.get(15) {
            Some(crate::zpkg::PortableFrameworkValue::Sequence(values)) => values,
            _ => {
                sink.emit(framework_record_error(
                    sources,
                    record,
                    "component target has no member metadata",
                ));
                return None;
            }
        };
        let mut members = Vec::with_capacity(member_values.len());
        for member in member_values {
            let crate::zpkg::PortableFrameworkValue::Record(fields) = member else {
                continue;
            };
            let Some(name) = fields.first().and_then(portable_framework_string) else {
                continue;
            };
            let Some(kind) = fields.get(1).and_then(portable_framework_string) else {
                continue;
            };
            let Some(type_name) = fields.get(2).and_then(portable_framework_string) else {
                continue;
            };
            let signature = fields
                .get(3)
                .and_then(portable_framework_string)
                .unwrap_or_default();
            let visibility = fields
                .get(4)
                .and_then(portable_framework_string)
                .unwrap_or_default();
            let effects = signature
                .rsplit_once(" throws ")
                .map(|(_, throws)| throws.split(" | ").map(str::to_owned).collect())
                .unwrap_or_default();
            members.push(crate::component_templates::ComponentTemplateMember {
                name: name.to_owned(),
                kind: match kind {
                    "attribute" => crate::component_templates::ComponentMemberKind::Attribute,
                    "method" => crate::component_templates::ComponentMemberKind::Method,
                    _ => continue,
                },
                type_name: type_name.to_owned(),
                public: visibility == "public",
                parameter_count: callable_parameter_count(signature).unwrap_or(usize::MAX),
                effects,
            });
        }
        let alias = component_name.to_owned();
        let Some(emission) = emissions.iter().find(|emission| {
            emission.target_reference.module() == record.target.module
                && emission.target_reference.declaration() == record.target.declaration
                && emission.decorator_name == record.decorator_name
        }) else {
            continue;
        };
        let component_source = sources.file(emission.target_span.file);
        let Some(import_path) = relative_import_path(&generated_file_name, component_source.name())
        else {
            sink.emit(framework_record_error(
                sources,
                record,
                "could not determine component source import path",
            ));
            return None;
        };
        imports.insert(format!(
            "import {{ {component_name} -> {alias} }} from \"{import_path}\";\n"
        ));
        let generated = match crate::component_templates::compile_component_template(
            &alias, &template, &bindings, &members,
        ) {
            Ok(generated) => generated,
            Err(error) => {
                let start = u32::try_from(error.template_start).unwrap_or(0);
                let end = u32::try_from(error.template_end).unwrap_or(start);
                let span = zirk_diagnostics::Span::in_file(template_source, start, end);
                sink.emit(
                    zirk_diagnostics::Diagnostic::error(
                        zirk_diagnostics::Code::new("E0498"),
                        "component template binding is invalid",
                    )
                    .with_cause(error.message)
                    .at(sources.location(span))
                    .with_snippet(sources.snippet(span)),
                );
                return None;
            }
        };
        let base_line = u32::try_from(generated_source.lines().count() + 1).ok()?;
        for mapping in generated.source_map {
            let template_relative = canonical_template.strip_prefix(&root).ok()?;
            let template_file = format!(
                "{}/{}",
                project.manifest.name,
                normalize_component_path(template_relative).ok()?
            );
            let (start_line, start_column) = sources
                .file(template_source)
                .line_column(u32::try_from(mapping.template_start).ok()?);
            template_maps.push(crate::zpkg::PortableComponentTemplateMap {
                component_reference: record.target.id.clone(),
                template: crate::zpkg::PortableSourceRange {
                    file: template_file,
                    start: u32::try_from(mapping.template_start).ok()?,
                    end: u32::try_from(mapping.template_end).ok()?,
                    start_line,
                    start_column,
                },
                generated_file: normalize_component_path(&generated_relative).ok()?,
                generated_line: base_line + mapping.generated_line.saturating_sub(1),
                member: mapping.member.clone(),
            });
            generated_origins.push((
                base_line + mapping.generated_line.saturating_sub(1),
                template_source,
                mapping.template_start,
                mapping.template_end,
            ));
        }
        generated_source.push_str(&generated.source);
    }
    if generated_source.is_empty() {
        return Some((existing, template_maps));
    }
    let import_lines = u32::try_from(imports.len()).ok()?;
    for (line, _, _, _) in &mut generated_origins {
        *line = line.saturating_add(import_lines);
    }
    generated_source = format!(
        "{}{}",
        imports.into_iter().collect::<String>(),
        generated_source
    );
    for mapping in &mut template_maps {
        mapping.generated_line = mapping.generated_line.saturating_add(import_lines);
    }
    let mut generated_file = SourceFile::new(generated_file_name.clone(), generated_source);
    let module_path = generated_relative
        .with_extension("")
        .to_string_lossy()
        .replace(['/', '\\'], ".");
    let package_root = root.to_string_lossy().into_owned();
    let generated_written_path = generated_file_name.clone();
    generated_file.set_identity(zirk_diagnostics::SourceIdentity {
        // Generated components belong to the project that generates them. In
        // an application that is the application's requester; a package
        // publishes them under its own name.
        package: if project.manifest.kind == crate::project::ProjectKind::Application {
            "local".into()
        } else {
            project.manifest.name.clone()
        },
        canonical_module_path: module_path,
        written_path: generated_written_path,
        package_root,
    });
    let file_id = sources.add(generated_file);
    let file = sources.file(file_id);
    let tokens = zirk_lexer::tokenize(file, sink);
    let generated = zirk_parser::parse(file, &tokens, sink);
    if sink.has_errors() {
        return None;
    }
    program.imports.extend(generated.imports);
    program.functions.extend(generated.functions);
    let mut generated_diagnostics = DiagnosticSink::new();
    let checked = match cancellation {
        Some(cancellation) => zirk_sema::check_with_globals_cancellable(
            sources,
            program,
            globals,
            cancellation,
            &mut generated_diagnostics,
        )?,
        None => {
            zirk_sema::check_with_globals(sources, program, globals, &mut generated_diagnostics)
        }
    };
    sink.carry_dropped(&generated_diagnostics);
    for diagnostic in generated_diagnostics.diagnostics() {
        let mut diagnostic = diagnostic.clone();
        if let Some(line) = diagnostic
            .location
            .as_ref()
            .filter(|location| location.file == generated_file_name)
            .map(|location| location.line)
            && let Some((_, file, start, end)) = generated_origins
                .iter()
                .find(|(generated_line, _, _, _)| *generated_line == line)
        {
            let span = zirk_diagnostics::Span::in_file(*file, *start as u32, *end as u32);
            diagnostic.location = Some(sources.location(span));
            diagnostic.snippet = Some(sources.snippet(span));
        }
        sink.emit(diagnostic);
    }
    (!sink.has_errors()).then_some((checked, template_maps))
}

fn normalize_component_path(path: &Path) -> Result<String, ()> {
    let path = path
        .components()
        .map(|component| match component {
            std::path::Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(())?;
    if path.is_empty() {
        return Err(());
    }
    Ok(path.join("/"))
}

#[allow(clippy::too_many_arguments)]
fn check_generated_persistence_mappings(
    sources: &mut SourceMap,
    program: &mut zirk_ast::Program,
    globals: &[zirk_sema::ProjectGlobalSpec],
    metadata_graph: &[crate::zpkg::PortableFrameworkRecord],
    emissions: &[zirk_decorators::TargetMetadataEmission],
    project: Option<&crate::modules::ProjectContext>,
    existing: zirk_sema::CheckedProgram,
    cancellation: Option<Arc<AtomicBool>>,
    sink: &mut DiagnosticSink,
) -> Option<(
    zirk_sema::CheckedProgram,
    Vec<crate::zpkg::PortablePersistenceMappingMap>,
)> {
    use crate::zpkg::{PortableFrameworkRecord as Record, PortableFrameworkValue as Value};

    let local_targets = emissions
        .iter()
        .filter(|emission| emission.schema == "persistence")
        .map(|emission| {
            (
                emission.target_reference.module().to_owned(),
                emission.target_reference.declaration().to_owned(),
                emission.decorator_name.clone(),
            )
        })
        .collect::<std::collections::HashSet<_>>();
    let mappings = metadata_graph
        .iter()
        .filter(|record| {
            record.schema == "persistence"
                && local_targets.contains(&(
                    record.target.module.clone(),
                    record.target.declaration.clone(),
                    record.decorator_name.clone(),
                ))
        })
        .collect::<Vec<_>>();
    if mappings.is_empty() {
        return Some((existing, Vec::new()));
    }

    #[derive(Clone)]
    struct Field {
        name: String,
        codec: String,
        key: bool,
        relation: Option<String>,
        source_type: String,
        row_type: String,
    }
    #[derive(Clone)]
    struct Entity {
        record: Record,
        fields: Vec<Field>,
        generated_name: String,
        adapter_name: String,
    }

    let local_package = project
        .map(|project| project.manifest.name.as_str())
        .or_else(|| {
            emissions
                .iter()
                .find(|emission| emission.schema == "persistence")
                .map(|emission| emission.target_reference.package())
        })
        .unwrap_or("<local>");
    let mut entities = std::collections::BTreeMap::<String, Entity>::new();
    for record in &mappings {
        let fail = |cause: &str| persistence_record_error(sources, record, cause);
        if record.target.visibility != "public" || record.target_kind != "class" {
            sink.emit(fail("persistence metadata must target a public class"));
            return None;
        }
        let Some(entity_name) = portable_component_field(&record.descriptor, "entity")
            .and_then(portable_framework_string)
        else {
            sink.emit(fail("persistence descriptor has no entity name"));
            return None;
        };
        let Some(table) = portable_component_field(&record.descriptor, "table")
            .and_then(portable_framework_string)
        else {
            sink.emit(fail("persistence descriptor has no table name"));
            return None;
        };
        if entity_name != record.target.declaration || !is_framework_identifier(table) {
            sink.emit(fail(
                "persistence descriptor must name its public class and a valid table",
            ));
            return None;
        }
        let Some(Value::Sequence(field_values)) =
            portable_component_field(&record.descriptor, "fields")
        else {
            sink.emit(fail(
                "persistence descriptor fields must be a typed sequence",
            ));
            return None;
        };
        let Some(Value::Sequence(constraint_values)) =
            portable_component_field(&record.descriptor, "constraints")
        else {
            sink.emit(fail(
                "persistence descriptor constraints must be a typed sequence",
            ));
            return None;
        };
        let Some(Value::Record(target_fields)) = Some(&record.target_metadata) else {
            sink.emit(fail("persistence target has no typed member snapshot"));
            return None;
        };
        let Some(Value::Sequence(member_values)) = target_fields.get(15) else {
            sink.emit(fail("persistence target has no member metadata"));
            return None;
        };
        let mut members = std::collections::HashMap::<String, (String, bool, String)>::new();
        for member in member_values {
            let Value::Record(parts) = member else {
                continue;
            };
            let (Some(name), Some(kind), Some(type_name), Some(visibility)) = (
                parts.first().and_then(portable_framework_string),
                parts.get(1).and_then(portable_framework_string),
                parts.get(2).and_then(portable_framework_string),
                parts.get(4).and_then(portable_framework_string),
            ) else {
                continue;
            };
            members.insert(
                name.to_owned(),
                (
                    type_name.to_owned(),
                    visibility == "public",
                    kind.to_owned(),
                ),
            );
        }

        let mut fields = Vec::new();
        let mut columns = std::collections::HashSet::new();
        let mut field_names = std::collections::HashSet::new();
        for field_value in field_values {
            let Some(field_name) =
                portable_component_field(field_value, "field").and_then(portable_framework_string)
            else {
                sink.emit(fail("persistence field has no member name"));
                return None;
            };
            let Some(column) =
                portable_component_field(field_value, "column").and_then(portable_framework_string)
            else {
                sink.emit(fail("persistence field has no column name"));
                return None;
            };
            let Some(codec) =
                portable_component_field(field_value, "codec").and_then(portable_framework_string)
            else {
                sink.emit(fail("persistence field has no codec"));
                return None;
            };
            let Some(Value::Boolean(key)) = portable_component_field(field_value, "key") else {
                sink.emit(fail("persistence field key flag must be boolean"));
                return None;
            };
            let relation = match portable_component_field(field_value, "relation") {
                Some(Value::Null) | None => None,
                Some(Value::String(value)) if value.is_empty() => None,
                Some(Value::String(value)) => Some(value.clone()),
                _ => {
                    sink.emit(fail("persistence relation must be an entity name or null"));
                    return None;
                }
            };
            if !is_framework_identifier(field_name)
                || !is_framework_identifier(column)
                || !field_names.insert(field_name.to_owned())
                || !columns.insert(column.to_owned())
            {
                sink.emit(fail(
                    "persistence field and column names must be valid and unique",
                ));
                return None;
            }
            let Some((source_type, public, kind)) = members.get(field_name) else {
                sink.emit(fail(&format!(
                    "persistence field `{field_name}` is not declared on the entity"
                )));
                return None;
            };
            if !public || kind != "attribute" {
                sink.emit(fail(&format!(
                    "persistence field `{field_name}` must be a public attribute"
                )));
                return None;
            }
            let Some(row_type) = persistence_codec_type(codec) else {
                sink.emit(fail(&format!("unsupported persistence codec `{codec}`")));
                return None;
            };
            if relation.is_none() && source_type != row_type {
                sink.emit(fail(&format!("field `{field_name}` has type `{source_type}`, incompatible with codec `{codec}` for `{row_type}`")));
                return None;
            }
            fields.push(Field {
                name: field_name.to_owned(),
                codec: codec.to_owned(),
                key: *key,
                relation,
                source_type: source_type.clone(),
                row_type: row_type.to_owned(),
            });
        }
        if fields.is_empty() {
            sink.emit(fail("persistence descriptor must map at least one field"));
            return None;
        }
        let mut constraint_names = std::collections::HashSet::new();
        for constraint in constraint_values {
            let Some(name) =
                portable_component_field(constraint, "name").and_then(portable_framework_string)
            else {
                sink.emit(fail("persistence constraint has no name"));
                return None;
            };
            let Some(kind) =
                portable_component_field(constraint, "kind").and_then(portable_framework_string)
            else {
                sink.emit(fail("persistence constraint has no kind"));
                return None;
            };
            let Some(Value::Sequence(referenced)) = portable_component_field(constraint, "fields")
            else {
                sink.emit(fail("persistence constraint fields must be a sequence"));
                return None;
            };
            if !is_framework_identifier(name)
                || !constraint_names.insert(name.to_owned())
                || !matches!(kind, "not_null" | "unique" | "index")
                || referenced.is_empty()
            {
                sink.emit(fail(
                    "persistence constraint must have a valid name, kind, and non-empty field list",
                ));
                return None;
            }
            let mut seen = std::collections::HashSet::new();
            for item in referenced {
                let Some(field_name) = portable_framework_string(item) else {
                    sink.emit(fail("persistence constraint fields must be strings"));
                    return None;
                };
                if !fields.iter().any(|field| field.name == field_name) || !seen.insert(field_name)
                {
                    sink.emit(fail(&format!("persistence constraint `{name}` references an unmapped or duplicate field `{field_name}`")));
                    return None;
                }
            }
        }
        let suffix = &record
            .target
            .id
            .chars()
            .filter(char::is_ascii_hexdigit)
            .collect::<String>()[..12.min(
            record
                .target
                .id
                .chars()
                .filter(char::is_ascii_hexdigit)
                .count(),
        )];
        entities.insert(
            record.target.id.clone(),
            Entity {
                record: (*record).clone(),
                fields,
                generated_name: format!("ZirkPersistenceRow_{suffix}"),
                adapter_name: format!("_zirk_to_row_{suffix}"),
            },
        );
    }

    // Resolve relation metadata by declaration name and verify both the entity
    // field type and the referenced mapped key before generating any source.
    let local_entity_keys = entities
        .iter()
        .filter_map(|(id, entity)| {
            entity
                .fields
                .iter()
                .find(|field| field.key)
                .map(|field| (id.clone(), (field.row_type.clone(), field.codec.clone())))
        })
        .collect::<std::collections::HashMap<_, _>>();
    for entity in entities.values_mut() {
        for field in &mut entity.fields {
            let Some(relation_name) = field.relation.clone() else {
                continue;
            };
            let Some(target) = metadata_graph.iter().find(|candidate| {
                candidate.schema == "persistence" && candidate.target.declaration == relation_name
            }) else {
                sink.emit(persistence_record_error(sources, &entity.record, &format!("relation `{relation_name}` does not resolve to a reachable persistence entity")));
                return None;
            };
            let Some(target_key_type) = local_entity_keys.get(&target.target.id) else {
                // Package entities may have no local generation in this pass;
                // still require a closed portable descriptor and typed key.
                let Some(Value::Sequence(target_fields)) =
                    portable_component_field(&target.descriptor, "fields")
                else {
                    sink.emit(persistence_record_error(
                        sources,
                        &entity.record,
                        "related entity has no portable field mappings",
                    ));
                    return None;
                };
                let target_key = target_fields.iter().find(|candidate| {
                    matches!(
                        portable_component_field(candidate, "key"),
                        Some(Value::Boolean(true))
                    )
                });
                let Some(target_key) = target_key else {
                    sink.emit(persistence_record_error(
                        sources,
                        &entity.record,
                        &format!("related entity `{relation_name}` has no mapped key"),
                    ));
                    return None;
                };
                if !portable_component_field(target_key, "field")
                    .and_then(portable_framework_string)
                    .is_some_and(is_framework_identifier)
                {
                    sink.emit(persistence_record_error(
                        sources,
                        &entity.record,
                        "related entity key is not a valid field name",
                    ));
                    return None;
                }
                let key_codec = portable_component_field(target_key, "codec")
                    .and_then(portable_framework_string);
                let key_type = key_codec.and_then(persistence_codec_type);
                let Some(key_type) = key_type else {
                    sink.emit(persistence_record_error(
                        sources,
                        &entity.record,
                        "related entity key uses an unsupported codec",
                    ));
                    return None;
                };
                if field.source_type != relation_name {
                    sink.emit(persistence_record_error(
                        sources,
                        &entity.record,
                        &format!(
                            "relation field `{}` must have type `{relation_name}`",
                            field.name
                        ),
                    ));
                    return None;
                }
                if key_codec != Some(field.codec.as_str()) {
                    sink.emit(persistence_record_error(
                        sources,
                        &entity.record,
                        &format!(
                            "relation field `{}` codec does not match the referenced key codec",
                            field.name
                        ),
                    ));
                    return None;
                }
                field.row_type = key_type.to_owned();
                continue;
            };
            if field.source_type != relation_name {
                sink.emit(persistence_record_error(
                    sources,
                    &entity.record,
                    &format!(
                        "relation field `{}` must have type `{relation_name}`",
                        field.name
                    ),
                ));
                return None;
            }
            if field.codec != target_key_type.1 {
                sink.emit(persistence_record_error(
                    sources,
                    &entity.record,
                    &format!(
                        "relation field `{}` codec does not match the referenced key codec",
                        field.name
                    ),
                ));
                return None;
            }
            field.row_type = target_key_type.0.clone();
        }
    }

    let generated_source_path = Path::new(sources.entry().name())
        .with_file_name("zirk_framework_persistence_generated.zrk");
    let generated_file_name = generated_source_path.to_string_lossy().into_owned();
    let generated_relative = project.and_then(|project| {
        let root = project.root.canonicalize().ok()?;
        Path::new(sources.entry().name())
            .canonicalize()
            .ok()?
            .with_file_name("zirk_framework_persistence_generated.zrk")
            .strip_prefix(&root)
            .ok()
            .map(Path::to_path_buf)
    });
    let portable_generated_file = generated_relative
        .as_deref()
        .and_then(|path| normalize_component_path(path).ok())
        .unwrap_or_else(|| {
            Path::new(&generated_file_name)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
    let mut source = String::new();
    let mut imports = std::collections::BTreeSet::new();
    let mut maps = Vec::new();
    let mut origins = Vec::new();
    let mut generated_line = 1u32;
    for entity in entities.values() {
        let reference = &entity.record.target;
        let Some(emission) = emissions.iter().find(|emission| {
            emission.target_reference.module() == reference.module
                && emission.target_reference.declaration() == reference.declaration
                && emission.decorator_name == entity.record.decorator_name
        }) else {
            continue;
        };
        let source_file = sources.file(emission.target_span.file);
        let source_is_local = project.is_some_and(|project| {
            Path::new(source_file.name())
                .canonicalize()
                .ok()
                .zip(project.root.canonicalize().ok())
                .is_some_and(|(source, root)| source.starts_with(root))
        });
        let import = if source_is_local || reference.package == local_package {
            let Some(path) = relative_import_path(&generated_file_name, source_file.name()) else {
                sink.emit(persistence_record_error(
                    sources,
                    &entity.record,
                    "could not determine entity import path",
                ));
                return None;
            };
            format!("import {{ {} }} from \"{path}\";\n", reference.declaration)
        } else {
            let module = reference
                .module
                .strip_prefix("src.")
                .unwrap_or(&reference.module);
            let path = if module == "package" {
                reference.package.clone()
            } else {
                format!("{}::{module}", reference.package)
            };
            format!("import {{ {} }} from \"{path}\";\n", reference.declaration)
        };
        imports.insert(import);
        source.push_str(&format!(
            "share class {} {{ construct(",
            entity.generated_name
        ));
        for (index, field) in entity.fields.iter().enumerate() {
            if index > 0 {
                source.push_str(", ");
            }
            source.push_str(&format!("public {}: {}", field.name, field.row_type));
        }
        source.push_str(") {} }\n");
        let args = entity
            .fields
            .iter()
            .map(|field| {
                if let Some(relation) = &field.relation {
                    let relation_record = metadata_graph.iter().find(|candidate| {
                        candidate.schema == "persistence"
                            && candidate.target.declaration == *relation
                    });
                    let key_name = relation_record
                        .and_then(|related| {
                            let Value::Sequence(fields) =
                                portable_component_field(&related.descriptor, "fields")?
                            else {
                                return None;
                            };
                            fields
                                .iter()
                                .find(|item| {
                                    matches!(
                                        portable_component_field(item, "key"),
                                        Some(Value::Boolean(true))
                                    )
                                })
                                .and_then(|item| portable_component_field(item, "field"))
                                .and_then(portable_framework_string)
                        })
                        .unwrap_or("id");
                    format!("entity.{}.{}", field.name, key_name)
                } else {
                    format!("entity.{}", field.name)
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        source.push_str(&format!(
            "share fn {}(entity: {}): {} {{ return {}({args}); }}\n",
            entity.adapter_name,
            reference.declaration,
            entity.generated_name,
            entity.generated_name
        ));
        for field in &entity.fields {
            maps.push(crate::zpkg::PortablePersistenceMappingMap {
                entity_reference: reference.id.clone(),
                generated_file: portable_generated_file.clone(),
                generated_line: generated_line.saturating_add(1),
                field: field.name.clone(),
                source: record_source_range(&entity.record),
            });
        }
        origins.push((generated_line.saturating_add(1), entity.record.clone()));
        generated_line = generated_line.saturating_add(2);
    }
    if source.is_empty() {
        return Some((existing, maps));
    }
    source = format!("{}{}", imports.into_iter().collect::<String>(), source);
    let import_lines = u32::try_from(
        source
            .lines()
            .take_while(|line| line.starts_with("import "))
            .count(),
    )
    .ok()?;
    for mapping in &mut maps {
        mapping.generated_line = mapping.generated_line.saturating_add(import_lines);
    }
    for (line, _) in &mut origins {
        *line = line.saturating_add(import_lines);
    }
    let mut generated_file = SourceFile::new(generated_file_name.clone(), source);
    if let Some(project_context) = project {
        let project_identity = sources.entry().identity()?;
        let module_path = generated_relative
            .as_deref()
            .unwrap_or_else(|| Path::new("src/zirk_framework_persistence_generated.zrk"))
            .with_extension("")
            .to_string_lossy()
            .replace(['/', '\\'], ".");
        generated_file.set_identity(zirk_diagnostics::SourceIdentity {
            package: project_context.manifest.name.clone(),
            canonical_module_path: module_path,
            written_path: generated_file_name.clone(),
            package_root: project_identity.package_root.clone(),
        });
    }
    let file_id = sources.add(generated_file);
    let file = sources.file(file_id);
    let tokens = zirk_lexer::tokenize(file, sink);
    let generated = zirk_parser::parse(file, &tokens, sink);
    if sink.has_errors() {
        return None;
    }
    program.imports.extend(generated.imports);
    program.classes.extend(generated.classes);
    program.functions.extend(generated.functions);
    let mut generated_diagnostics = DiagnosticSink::new();
    let checked = match cancellation {
        Some(cancellation) => zirk_sema::check_with_globals_cancellable(
            sources,
            program,
            globals,
            cancellation,
            &mut generated_diagnostics,
        )?,
        None => {
            zirk_sema::check_with_globals(sources, program, globals, &mut generated_diagnostics)
        }
    };
    sink.carry_dropped(&generated_diagnostics);
    for diagnostic in generated_diagnostics.diagnostics() {
        let mut diagnostic = diagnostic.clone();
        if let Some(line) = diagnostic
            .location
            .as_ref()
            .filter(|location| location.file == generated_file_name)
            .map(|location| location.line)
            && let Some((_, record)) = origins
                .iter()
                .find(|(generated_line, _)| *generated_line == line)
        {
            let error = persistence_record_error(
                sources,
                record,
                "generated persistence row adapter failed ordinary Zirk checking",
            );
            diagnostic.location = error.location;
            diagnostic.snippet = error.snippet;
            diagnostic.related.extend(error.related);
        }
        sink.emit(diagnostic);
    }
    (!sink.has_errors()).then_some((checked, maps))
}

fn persistence_codec_type(codec: &str) -> Option<&'static str> {
    Some(match codec {
        "string" => "String",
        "bool" => "Boolean",
        "int8" => "Int8",
        "int16" => "Int16",
        "int32" => "Int32",
        "int64" => "Int64",
        "int128" => "Int128",
        "intsize" => "IntSize",
        "uint8" => "UInt8",
        "uint16" => "UInt16",
        "uint32" => "UInt32",
        "uint64" => "UInt64",
        "uint128" => "UInt128",
        "uintsize" => "UIntSize",
        "float32" => "Float32",
        "float64" => "Float64",
        _ => return None,
    })
}

fn is_framework_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
        && bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
}

fn record_source_range(
    record: &crate::zpkg::PortableFrameworkRecord,
) -> crate::zpkg::PortableSourceRange {
    record.application.clone()
}

fn persistence_record_error(
    sources: &SourceMap,
    record: &crate::zpkg::PortableFrameworkRecord,
    cause: &str,
) -> zirk_diagnostics::Diagnostic {
    let diagnostic = zirk_diagnostics::Diagnostic::error(
        zirk_diagnostics::Code::new("E0498"),
        "could not generate the declared persistence mapping",
    )
    .with_cause(cause.to_owned());
    let Some((file_id, _)) = sources.files().find(|(_, file)| {
        file.name()
            .ends_with(record.application.file.rsplit('/').next().unwrap_or(""))
    }) else {
        return diagnostic;
    };
    let span =
        zirk_diagnostics::Span::in_file(file_id, record.application.start, record.application.end);
    diagnostic
        .at(sources.location(span))
        .with_snippet(sources.snippet(span))
}

fn callable_parameter_count(signature: &str) -> Option<usize> {
    let open = signature.find('(')?;
    let bytes = signature.as_bytes();
    let mut depth = 0usize;
    let mut commas = 0usize;
    let mut has_content = false;
    for byte in &bytes[open + 1..] {
        match byte {
            b'(' | b'<' | b'[' => {
                depth += 1;
                has_content = true;
            }
            b')' if depth == 0 => return Some(if has_content { commas + 1 } else { 0 }),
            b')' | b'>' | b']' => depth = depth.checked_sub(1)?,
            b',' if depth == 0 => commas += 1,
            byte if !byte.is_ascii_whitespace() => has_content = true,
            _ => {}
        }
    }
    None
}

fn portable_component_field<'a>(
    value: &'a crate::zpkg::PortableFrameworkValue,
    name: &str,
) -> Option<&'a crate::zpkg::PortableFrameworkValue> {
    let crate::zpkg::PortableFrameworkValue::TypedRecord { fields, .. } = value else {
        return None;
    };
    fields
        .iter()
        .find_map(|(field, value)| (field == name).then_some(value))
}

fn portable_framework_string(value: &crate::zpkg::PortableFrameworkValue) -> Option<&str> {
    match value {
        crate::zpkg::PortableFrameworkValue::String(value) => Some(value),
        _ => None,
    }
}

fn framework_record_error(
    sources: &SourceMap,
    record: &crate::zpkg::PortableFrameworkRecord,
    cause: &str,
) -> zirk_diagnostics::Diagnostic {
    let message = zirk_diagnostics::Diagnostic::error(
        zirk_diagnostics::Code::new("E0498"),
        "could not generate the declared component view",
    )
    .with_cause(cause.to_owned());
    let Some((file_id, file)) = sources.files().find(|(_, file)| {
        file.name()
            .ends_with(record.target_source.file.rsplit('/').next().unwrap_or(""))
    }) else {
        return message;
    };
    let span = zirk_diagnostics::Span::in_file(
        file_id,
        record.target_source.start,
        record.target_source.end,
    );
    let _ = file;
    message
        .at(sources.location(span))
        .with_snippet(sources.snippet(span))
}

#[allow(clippy::too_many_arguments)]
fn check_generated_provider_factories(
    sources: &mut SourceMap,
    program: &mut zirk_ast::Program,
    globals: &[zirk_sema::ProjectGlobalSpec],
    plan: &zirk_decorators::ProviderPlan,
    emissions: &[zirk_decorators::TargetMetadataEmission],
    metadata_graph: &[crate::zpkg::PortableFrameworkRecord],
    route_parameter_bindings: &[crate::zpkg::PortableRouteParameterBinding],
    local_package: &str,
    existing: zirk_sema::CheckedProgram,
    cancellation: Option<Arc<AtomicBool>>,
    sink: &mut DiagnosticSink,
) -> Option<zirk_sema::CheckedProgram> {
    if plan.construction_order.is_empty() {
        return Some(existing);
    }

    let mut source = String::new();
    let mut factory_names = std::collections::HashMap::new();
    let mut callable_names = std::collections::HashMap::new();
    let mut generated_factory_origins = Vec::new();
    for (index, step) in plan.construction_order.iter().enumerate() {
        let mut name = format!("_zirk_provider_factory_{index}");
        while program
            .functions
            .iter()
            .any(|function| function.name.name == name)
        {
            name.push('_');
        }
        factory_names.insert(step.implementation.stable_id().to_owned(), name);
    }

    let mut callables = plan
        .construction_order
        .iter()
        .map(|step| step.factory.as_ref().unwrap_or(&step.implementation))
        .collect::<Vec<_>>();
    callables.sort_by(|left, right| left.stable_id().cmp(right.stable_id()));
    callables.dedup_by(|left, right| left.stable_id() == right.stable_id());
    let mut imported_effect_types = std::collections::HashSet::new();
    for callable in &callables {
        callable_names.insert(
            callable.stable_id().to_owned(),
            callable.declaration().to_owned(),
        );
    }
    for callable in &callables {
        let Some(alias) = callable_names.get(callable.stable_id()) else {
            continue;
        };
        let import_source = if callable.package() == local_package {
            let Some(target_file) =
                provider_declaration_file(program, sources, callable, local_package)
            else {
                continue;
            };
            let Some(path) = relative_import_path(sources.entry().name(), target_file) else {
                continue;
            };
            format!("\"{path}\"")
        } else {
            let module = callable
                .module()
                .strip_prefix("src.")
                .unwrap_or(callable.module());
            if module == "package" {
                callable.package().to_owned()
            } else {
                format!("{}::{module}", callable.package())
            }
        };
        source.push_str(&format!("import {{ {alias} }} from {import_source};\n",));
        for effect in provider_declared_effects(metadata_graph, callable) {
            if effect
                .chars()
                .next()
                .is_some_and(|first| first == '_' || first.is_alphabetic())
                && effect
                    .chars()
                    .all(|character| character == '_' || character.is_alphanumeric())
            {
                let effect_source = existing
                    .classes
                    .iter()
                    .find(|class| class.name == effect)
                    .and_then(|class| {
                        let declaration_source = sources.file(class.span.file);
                        match declaration_source.identity() {
                            Some(identity)
                                if identity.package != "local"
                                    && identity.package != local_package =>
                            {
                                let module = identity
                                    .canonical_module_path
                                    .strip_prefix("src.")
                                    .unwrap_or(&identity.canonical_module_path);
                                Some(if module == "package" {
                                    identity.package.clone()
                                } else {
                                    format!("{}::{module}", identity.package)
                                })
                            }
                            _ => relative_import_path(
                                sources.entry().name(),
                                declaration_source.name(),
                            )
                            .map(|path| format!("\"{path}\"")),
                        }
                    })
                    .unwrap_or_else(|| import_source.clone());
                if imported_effect_types.insert((effect_source.clone(), effect.clone())) {
                    source.push_str(&format!("import {{ {effect} }} from {effect_source};\n"));
                }
            }
        }
    }

    let mut factory_effects = std::collections::HashMap::<String, Vec<String>>::new();

    for step in &plan.construction_order {
        let Some(factory_name) = factory_names.get(step.implementation.stable_id()) else {
            continue;
        };
        let mut dependencies = plan
            .dependencies
            .iter()
            .filter(|dependency| dependency.consumer == step.implementation)
            .collect::<Vec<_>>();
        dependencies.sort_by_key(|dependency| dependency.position);
        let arguments = dependencies
            .iter()
            .filter_map(|dependency| {
                factory_names
                    .get(dependency.provider.stable_id())
                    .map(|provider_factory| format!("{provider_factory}()"))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let callable = step.factory.as_ref().unwrap_or(&step.implementation);
        let callable_name = callable_names.get(callable.stable_id())?;
        let mut effects = provider_declared_effects(metadata_graph, callable);
        for dependency in &dependencies {
            if let Some(dependency_effects) = factory_effects.get(dependency.provider.stable_id()) {
                effects.extend(dependency_effects.iter().cloned());
            }
        }
        effects.sort();
        effects.dedup();
        let throws = if effects.is_empty() {
            String::new()
        } else {
            format!(" throws {}", effects.join(" | "))
        };
        factory_effects.insert(step.implementation.stable_id().to_owned(), effects);
        let generated_line = u32::try_from(source.lines().count() + 1).ok()?;
        generated_factory_origins
            .push((generated_line, step.implementation.declaration().to_owned()));
        let call = format!("{callable_name}({arguments})");
        let body = if existing
            .functions
            .get(callable.declaration())
            .is_some_and(|signature| signature.returns == zirk_sema::Type::VOID)
        {
            format!("{call}; return;")
        } else {
            format!("return {call};")
        };
        source.push_str(&format!("fn {factory_name}(){throws} {{ {body} }}\n"));
    }

    let generated_file_name = Path::new(sources.entry().name())
        .with_file_name(".zirk-framework-di.generated.zrk")
        .to_string_lossy()
        .into_owned();
    match append_provider_scope_containers(
        &mut source,
        program,
        sources,
        &generated_file_name,
        &existing,
        plan,
        &callable_names,
        &factory_effects,
        metadata_graph,
        route_parameter_bindings,
        local_package,
    ) {
        Ok(imports) => {
            if !imports.is_empty() {
                source = format!("{}{}", imports.join("\n"), source);
            }
        }
        Err(error) => {
            sink.emit(
                zirk_diagnostics::Diagnostic::error(
                    zirk_diagnostics::Code::new("E0497"),
                    "could not generate typed provider scope containers",
                )
                .with_cause(error),
            );
            return None;
        }
    }
    let file_id = sources.add(SourceFile::new(generated_file_name.clone(), source));
    let file = sources.file(file_id);
    let tokens = zirk_lexer::tokenize(file, sink);
    let generated = zirk_parser::parse(file, &tokens, sink);
    if sink.has_errors() {
        return None;
    }
    program.imports.extend(generated.imports);
    program.classes.extend(generated.classes);
    for mut generated_function in generated.functions {
        if let Some(index) = program
            .functions
            .iter()
            .position(|function| is_framework_route_placeholder(function, sources))
            .filter(|index| program.functions[*index].name.name == generated_function.name.name)
        {
            // Keep the generated implementation in the entry module so call
            // sites in that module can use the reserved factory name.
            generated_function.span.file = program.functions[index].span.file;
            generated_function.name.span.file = program.functions[index].name.span.file;
            program.functions[index] = generated_function;
        } else {
            program.functions.push(generated_function);
        }
    }
    let mut generated_diagnostics = DiagnosticSink::new();
    let checked = match cancellation {
        Some(cancellation) => zirk_sema::check_with_globals_cancellable(
            sources,
            program,
            globals,
            cancellation,
            &mut generated_diagnostics,
        )?,
        None => {
            zirk_sema::check_with_globals(sources, program, globals, &mut generated_diagnostics)
        }
    };
    sink.carry_dropped(&generated_diagnostics);
    for diagnostic in generated_diagnostics.diagnostics() {
        let mut diagnostic = diagnostic.clone();
        let generated_location = diagnostic
            .location
            .as_ref()
            .filter(|location| location.file == generated_file_name)
            .cloned();
        if let Some(generated_location) = generated_location {
            let origin_id = generated_factory_origins
                .iter()
                .find(|(line, _)| *line == generated_location.line)
                .map(|(_, id)| id);
            if let Some(emission) = origin_id.and_then(|id| {
                emissions
                    .iter()
                    .find(|emission| emission.target_name == *id)
            }) {
                diagnostic.location = Some(sources.location(emission.target_span));
                diagnostic.snippet = None;
                diagnostic.related.push(zirk_diagnostics::RelatedLocation {
                    message: format!(
                        "framework factory was generated by `@{}`",
                        emission.decorator_name
                    ),
                    location: sources.location(emission.application_span),
                    snippet: None,
                });
            }
        }
        sink.emit(diagnostic);
    }
    (!sink.has_errors()).then_some(checked)
}

#[allow(clippy::too_many_arguments)]
fn append_provider_scope_containers(
    source: &mut String,
    program: &zirk_ast::Program,
    sources: &SourceMap,
    generated_file_name: &str,
    checked: &zirk_sema::CheckedProgram,
    plan: &zirk_decorators::ProviderPlan,
    callable_names: &std::collections::HashMap<String, String>,
    factory_effects: &std::collections::HashMap<String, Vec<String>>,
    metadata_graph: &[crate::zpkg::PortableFrameworkRecord],
    route_parameter_bindings: &[crate::zpkg::PortableRouteParameterBinding],
    local_package: &str,
) -> Result<Vec<String>, String> {
    use zirk_decorators::ProviderScope;

    let has_application = plan
        .construction_order
        .iter()
        .any(|step| step.scope == ProviderScope::Application);
    let has_request = plan
        .construction_order
        .iter()
        .any(|step| step.scope == ProviderScope::Request);
    if !has_application && !has_request {
        return Ok(Vec::new());
    }

    let mut application_type = "_zirk_application_scope".to_owned();
    while program
        .classes
        .iter()
        .any(|class| class.name.name == application_type)
    {
        application_type.push('_');
    }
    let mut request_type = "_zirk_request_scope".to_owned();
    while program
        .classes
        .iter()
        .any(|class| class.name.name == request_type)
        || request_type == application_type
    {
        request_type.push('_');
    }
    let mut indices = std::collections::HashMap::new();
    let mut value_types = std::collections::HashMap::new();
    let mut type_imports = std::collections::BTreeSet::new();
    for (index, step) in plan.construction_order.iter().enumerate() {
        let id = step.implementation.stable_id().to_owned();
        indices.insert(id.clone(), index);
        let callable = step.factory.as_ref().unwrap_or(&step.implementation);
        let ty = checked
            .functions
            .get(callable.declaration())
            .map(|signature| checked.describe_type(signature.returns))
            .or_else(|| {
                checked
                    .classes
                    .iter()
                    .any(|class| class.name == callable.declaration())
                    .then(|| callable.declaration().to_owned())
            })
            .filter(|ty| !ty.is_empty() && ty != "Void")
            .ok_or_else(|| {
                format!(
                    "provider `{}` factory `{}` has no representable value type",
                    step.implementation.declaration(),
                    callable.declaration()
                )
            })?;
        value_types.insert(id, ty);
    }
    for ty in value_types.values() {
        for class in &checked.classes {
            if !type_mentions_name(ty, &class.name) {
                continue;
            }
            let type_source = sources.file(class.span.file);
            let identity = type_source.identity();
            let (import_name, import_source) = match identity {
                Some(identity)
                    if identity.package != "local" && identity.package != local_package =>
                {
                    let module = identity
                        .canonical_module_path
                        .strip_prefix("src.")
                        .unwrap_or(&identity.canonical_module_path);
                    let import_source = if module == "package" {
                        identity.package.clone()
                    } else {
                        format!("{}::{module}", identity.package)
                    };
                    (class.name.clone(), import_source)
                }
                _ => {
                    let path = relative_import_path(generated_file_name, type_source.name())
                        .ok_or_else(|| {
                            format!(
                                "could not resolve import path for provider type `{}`",
                                class.name
                            )
                        })?;
                    (class.name.clone(), format!("\"{path}\""))
                }
            };
            type_imports.insert(format!("import {{ {import_name} }} from {import_source};"));
        }
    }

    let steps = &plan.construction_order;
    let mut application_create_name = None;
    let mut request_create_name = None;
    let dependencies_for = |step: &zirk_decorators::ProviderConstructionStep| {
        let mut dependencies = plan
            .dependencies
            .iter()
            .filter(|dependency| dependency.consumer == step.implementation)
            .collect::<Vec<_>>();
        dependencies.sort_by_key(|dependency| dependency.position);
        dependencies
    };
    let effect_suffix = |step: &zirk_decorators::ProviderConstructionStep| {
        let effects = factory_effects
            .get(step.implementation.stable_id())
            .cloned()
            .unwrap_or_default();
        if effects.is_empty() {
            String::new()
        } else {
            format!(" throws {}", effects.join(" | "))
        }
    };

    if has_application {
        source.push_str(&format!("class {application_type} {{\n"));
        let application_steps = steps
            .iter()
            .filter(|step| step.scope == ProviderScope::Application)
            .collect::<Vec<_>>();
        let application_resource_steps = application_steps
            .iter()
            .filter(|step| {
                type_implements_resource(checked, &value_types[step.implementation.stable_id()])
            })
            .collect::<Vec<_>>();
        if !application_resource_steps.is_empty() {
            source.push_str("    private mut _closed: Boolean;\n");
        }
        for step in &application_steps {
            let index = indices[step.implementation.stable_id()];
            source.push_str(&format!(
                "    private inmut _provider_{index}: {};\n",
                value_types[step.implementation.stable_id()]
            ));
        }
        let constructor_params = application_steps
            .iter()
            .map(|step| {
                let index = indices[step.implementation.stable_id()];
                format!(
                    "provider_{index}: {}",
                    value_types[step.implementation.stable_id()]
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        source.push_str(&format!("    construct({constructor_params}) {{\n"));
        if !application_resource_steps.is_empty() {
            source.push_str("        this._closed = false;\n");
        }
        for step in &application_steps {
            let index = indices[step.implementation.stable_id()];
            source.push_str(&format!(
                "        this._provider_{index} = provider_{index};\n"
            ));
        }
        source.push_str("    }\n");
        if !application_resource_steps.is_empty() {
            source.push_str("    close(): Void {\n        if this._closed { return; }\n        this._closed = true;\n");
            for step in application_resource_steps.iter().rev() {
                let index = indices[step.implementation.stable_id()];
                source.push_str(&format!("        _ = this._provider_{index}.close();\n"));
            }
            source.push_str("    }\n");
        }
        for step in &application_steps {
            let index = indices[step.implementation.stable_id()];
            source.push_str(&format!(
                "    provider_{index}(): {} {{ return this._provider_{index}; }}\n",
                value_types[step.implementation.stable_id()]
            ));
        }
        let effects = application_steps
            .iter()
            .flat_map(|step| {
                factory_effects
                    .get(step.implementation.stable_id())
                    .into_iter()
                    .flatten()
                    .cloned()
            })
            .collect::<std::collections::BTreeSet<_>>();
        let throws = if effects.is_empty() {
            String::new()
        } else {
            format!(
                " throws {}",
                effects.into_iter().collect::<Vec<_>>().join(" | ")
            )
        };
        source.push_str("}\n");
        let mut create_name = format!("{application_type}_create");
        while program
            .functions
            .iter()
            .any(|function| function.name.name == create_name)
        {
            create_name.push('_');
        }
        application_create_name = Some(create_name.clone());
        source.push_str(&format!(
            "fn {create_name}(): {application_type}{throws} {{\n"
        ));
        let mut constructed = std::collections::HashMap::<String, String>::new();
        for (step_position, step) in application_steps.iter().enumerate() {
            let index = indices[step.implementation.stable_id()];
            let arguments = dependencies_for(step).iter().map(|dependency| {
                let provider_id = dependency.provider.stable_id();
                constructed.get(provider_id).cloned().ok_or_else(|| format!("application provider `{}` depends on a non-application or later provider", step.implementation.declaration()))
            }).collect::<Result<Vec<_>, _>>()?.join(", ");
            let callable = step.factory.as_ref().unwrap_or(&step.implementation);
            let callable_name = callable_names.get(callable.stable_id()).ok_or_else(|| {
                format!(
                    "provider factory `{}` is not imported",
                    callable.declaration()
                )
            })?;
            let local = format!("provider_value_{index}");
            let provider_type = &value_types[step.implementation.stable_id()];
            let cleanup_resources = application_steps[..step_position]
                .iter()
                .filter(|previous| {
                    type_implements_resource(
                        checked,
                        &value_types[previous.implementation.stable_id()],
                    )
                })
                .collect::<Vec<_>>();
            let factory_can_fail = !factory_effects
                .get(step.implementation.stable_id())
                .is_none_or(|effects| effects.is_empty());
            if factory_can_fail && !cleanup_resources.is_empty() {
                let candidate = format!("provider_candidate_{index}");
                source.push_str(&format!("        mut {candidate}: {provider_type};\n"));
                source.push_str(&format!(
                    "        try {{ {candidate} = {callable_name}({arguments}); }}"
                ));
                let effects = factory_effects
                    .get(step.implementation.stable_id())
                    .cloned()
                    .unwrap_or_default();
                for effect in effects {
                    source.push_str(&format!(" catch {effect}(primary) {{\n"));
                    for previous in cleanup_resources.iter().rev() {
                        let previous_value = &constructed[previous.implementation.stable_id()];
                        source.push_str(&format!("            match {previous_value}.close() {{ Error(cleanup_error) => {{ primary.add_suppressed(cleanup_error); }} Ok(_) => {{}} }}\n"));
                    }
                    source.push_str("            throw primary;\n        }");
                }
                source.push('\n');
                source.push_str(&format!(
                    "        mut {local}: {provider_type} = {candidate};\n"
                ));
            } else {
                source.push_str(&format!(
                    "        mut {local}: {provider_type} = {callable_name}({arguments});\n"
                ));
            }
            constructed.insert(step.implementation.stable_id().to_owned(), local);
        }
        let values = application_steps
            .iter()
            .map(|step| constructed[step.implementation.stable_id()].clone())
            .collect::<Vec<_>>()
            .join(", ");
        source.push_str(&format!("    return {application_type}({values});\n}}\n"));
    }

    if has_request {
        source.push_str(&format!("class {request_type} {{\n"));
        if has_application {
            source.push_str(&format!(
                "    private inmut _application: {application_type};\n"
            ));
        }
        let request_steps = steps
            .iter()
            .filter(|step| step.scope == ProviderScope::Request)
            .collect::<Vec<_>>();
        let request_resource_steps = request_steps
            .iter()
            .filter(|step| {
                type_implements_resource(checked, &value_types[step.implementation.stable_id()])
            })
            .collect::<Vec<_>>();
        if !request_resource_steps.is_empty() {
            source.push_str("    private mut _closed: Boolean;\n");
        }
        for step in &request_steps {
            let index = indices[step.implementation.stable_id()];
            source.push_str(&format!(
                "    private inmut _provider_{index}: {};\n",
                value_types[step.implementation.stable_id()]
            ));
        }
        let mut params = Vec::new();
        if has_application {
            params.push(format!("application: {application_type}"));
        }
        params.extend(request_steps.iter().map(|step| {
            let index = indices[step.implementation.stable_id()];
            format!(
                "provider_{index}: {}",
                value_types[step.implementation.stable_id()]
            )
        }));
        source.push_str(&format!("    construct({}) {{\n", params.join(", ")));
        if !request_resource_steps.is_empty() {
            source.push_str("        this._closed = false;\n");
        }
        if has_application {
            source.push_str("        this._application = application;\n");
        }
        for step in &request_steps {
            let index = indices[step.implementation.stable_id()];
            source.push_str(&format!(
                "        this._provider_{index} = provider_{index};\n"
            ));
        }
        source.push_str("    }\n");
        if has_application {
            for step in steps
                .iter()
                .filter(|step| step.scope == ProviderScope::Application)
            {
                let index = indices[step.implementation.stable_id()];
                source.push_str(&format!("    application_provider_{index}(): {} {{ return this._application.provider_{index}(); }}\n", value_types[step.implementation.stable_id()]));
            }
        }
        for step in &request_steps {
            let index = indices[step.implementation.stable_id()];
            source.push_str(&format!(
                "    provider_{index}(): {} {{ return this._provider_{index}; }}\n",
                value_types[step.implementation.stable_id()]
            ));
        }
        if !request_resource_steps.is_empty() {
            source.push_str("    close(): Void {\n        if this._closed { return; }\n        this._closed = true;\n");
            for step in request_resource_steps.iter().rev() {
                let index = indices[step.implementation.stable_id()];
                source.push_str(&format!("        _ = this._provider_{index}.close();\n"));
            }
            source.push_str("    }\n");
        }
        let effects = request_steps
            .iter()
            .flat_map(|step| {
                factory_effects
                    .get(step.implementation.stable_id())
                    .into_iter()
                    .flatten()
                    .cloned()
            })
            .collect::<std::collections::BTreeSet<_>>();
        let throws = if effects.is_empty() {
            String::new()
        } else {
            format!(
                " throws {}",
                effects.into_iter().collect::<Vec<_>>().join(" | ")
            )
        };
        let create_params = if has_application {
            format!("application: {application_type}")
        } else {
            String::new()
        };
        source.push_str("}\n");
        let mut create_name = format!("{request_type}_create");
        while program
            .functions
            .iter()
            .any(|function| function.name.name == create_name)
        {
            create_name.push('_');
        }
        request_create_name = Some(create_name.clone());
        source.push_str(&format!(
            "fn {create_name}({create_params}): {request_type}{throws} {{\n"
        ));
        let mut constructed = std::collections::HashMap::<String, String>::new();
        for step in &request_steps {
            let index = indices[step.implementation.stable_id()];
            let arguments = dependencies_for(step)
                .iter()
                .map(|dependency| {
                    let provider_id = dependency.provider.stable_id();
                    let provider = steps
                        .iter()
                        .find(|candidate| candidate.implementation.stable_id() == provider_id)
                        .ok_or_else(|| {
                            "request dependency is missing from the construction plan".to_owned()
                        })?;
                    match provider.scope {
                        ProviderScope::Application if has_application => {
                            Ok(format!("application.provider_{}()", indices[provider_id]))
                        }
                        ProviderScope::Request => {
                            constructed.get(provider_id).cloned().ok_or_else(|| {
                                format!(
                                    "request provider `{}` depends on a later request provider",
                                    step.implementation.declaration()
                                )
                            })
                        }
                        _ => Err(format!(
                            "request provider `{}` has an unsupported dependency scope",
                            step.implementation.declaration()
                        )),
                    }
                })
                .collect::<Result<Vec<_>, _>>()?
                .join(", ");
            let callable = step.factory.as_ref().unwrap_or(&step.implementation);
            let callable_name = callable_names.get(callable.stable_id()).ok_or_else(|| {
                format!(
                    "provider factory `{}` is not imported",
                    callable.declaration()
                )
            })?;
            let local = format!("provider_value_{index}");
            source.push_str(&format!(
                "        mut {local}: {} = {callable_name}({arguments});\n",
                value_types[step.implementation.stable_id()]
            ));
            constructed.insert(step.implementation.stable_id().to_owned(), local);
        }
        let mut values = Vec::new();
        if has_application {
            values.push("application".to_owned());
        }
        values.extend(
            request_steps
                .iter()
                .map(|step| constructed[step.implementation.stable_id()].clone()),
        );
        source.push_str(&format!(
            "    return {request_type}({});\n}}\n",
            values.join(", ")
        ));
    }

    // A transient resolver always constructs a fresh instance, but receives the
    // existing application scope so its application dependencies are shared.
    for step in steps
        .iter()
        .filter(|step| step.scope == ProviderScope::Transient)
    {
        let index = indices[step.implementation.stable_id()];
        let resolver = format!("_zirk_resolve_provider_{index}");
        let mut params = Vec::new();
        if has_application {
            params.push(format!("application: {application_type}"));
        }
        let args = dependencies_for(step)
            .iter()
            .map(|dependency| {
                let provider_id = dependency.provider.stable_id();
                let provider = steps
                    .iter()
                    .find(|candidate| candidate.implementation.stable_id() == provider_id)
                    .ok_or_else(|| {
                        "transient dependency is missing from the construction plan".to_owned()
                    })?;
                match provider.scope {
                    ProviderScope::Application if has_application => {
                        Ok(format!("application.provider_{}()", indices[provider_id]))
                    }
                    ProviderScope::Transient => Ok(format!(
                        "_zirk_resolve_provider_{}({})",
                        indices[provider_id],
                        if has_application { "application" } else { "" }
                    )),
                    _ => Err(format!(
                        "transient provider `{}` has an unsupported dependency scope",
                        step.implementation.declaration()
                    )),
                }
            })
            .collect::<Result<Vec<_>, _>>()?
            .join(", ");
        let callable = step.factory.as_ref().unwrap_or(&step.implementation);
        let callable_name = callable_names.get(callable.stable_id()).ok_or_else(|| {
            format!(
                "provider factory `{}` is not imported",
                callable.declaration()
            )
        })?;
        source.push_str(&format!(
            "fn {resolver}({}): {}{} {{ return {callable_name}({args}); }}\n",
            params.join(", "),
            value_types[step.implementation.stable_id()],
            effect_suffix(step)
        ));
    }
    append_generated_dependency_routes(
        source,
        program,
        sources,
        generated_file_name,
        checked,
        metadata_graph,
        factory_effects,
        route_parameter_bindings,
        steps,
        &indices,
        &value_types,
        has_application,
        has_application
            && steps.iter().any(|step| {
                step.scope == ProviderScope::Application
                    && value_types
                        .get(step.implementation.stable_id())
                        .is_some_and(|ty| type_implements_resource(checked, ty))
            }),
        has_request,
        &application_type,
        &request_type,
        application_create_name.as_deref(),
        request_create_name.as_deref(),
        local_package,
        &mut type_imports,
    )?;
    Ok(type_imports.into_iter().collect())
}

#[allow(clippy::too_many_arguments)]
fn append_generated_dependency_routes(
    source: &mut String,
    program: &zirk_ast::Program,
    sources: &SourceMap,
    generated_file_name: &str,
    checked: &zirk_sema::CheckedProgram,
    metadata_graph: &[crate::zpkg::PortableFrameworkRecord],
    factory_effects: &std::collections::HashMap<String, Vec<String>>,
    route_parameter_bindings: &[crate::zpkg::PortableRouteParameterBinding],
    steps: &[zirk_decorators::ProviderConstructionStep],
    indices: &std::collections::HashMap<String, usize>,
    value_types: &std::collections::HashMap<String, String>,
    has_application: bool,
    has_application_resources: bool,
    has_request: bool,
    application_type: &str,
    request_type: &str,
    application_create_name: Option<&str>,
    request_create_name: Option<&str>,
    local_package: &str,
    imports: &mut std::collections::BTreeSet<String>,
) -> Result<(), String> {
    let routes = metadata_graph
        .iter()
        .filter(|record| record.schema == "route" && record.target_kind == "function")
        .collect::<Vec<_>>();
    if routes.is_empty() {
        return Ok(());
    }

    let mut generated_routes = Vec::new();
    let mut route_imports = std::collections::BTreeSet::new();
    for (route_index, route) in routes.into_iter().enumerate() {
        let Some(signature) = checked.functions.get(&route.target.declaration) else {
            continue;
        };
        let response_type = checked.describe_type(signature.returns);
        let Some(descriptor_method) = portable_component_field(&route.descriptor, "method")
            .and_then(portable_framework_string)
        else {
            continue;
        };
        let Some(path) =
            portable_component_field(&route.descriptor, "path").and_then(portable_framework_string)
        else {
            continue;
        };
        let Some(_declared_response) = portable_component_field(&route.descriptor, "response_type")
            .and_then(portable_framework_string)
        else {
            continue;
        };
        // `HTTPResponse` is the transport adapter returned by a generated
        // handler. The route descriptor separately declares the typed body
        // schema consumed by OpenAPI.
        if !response_type.ends_with("HTTPResponse") {
            continue;
        }

        let route_errors = metadata_graph
            .iter()
            .filter(|record| record.schema == "route_error" && record.target.id == route.target.id)
            .collect::<Vec<_>>();
        let mut error_mappings = Vec::new();
        let mut error_types = std::collections::BTreeSet::new();
        let mut error_mapping_supported = true;
        for error in &route_errors {
            let error_type = portable_component_field(&error.descriptor, "error_type")
                .and_then(portable_framework_string);
            let status = match portable_component_field(&error.descriptor, "status") {
                Some(crate::zpkg::PortableFrameworkValue::Integer { value, .. }) => {
                    value.parse::<u16>().ok()
                }
                _ => None,
            };
            let public_message = portable_component_field(&error.descriptor, "public_message")
                .and_then(portable_framework_string);
            let (Some(error_type), Some(status), Some(public_message)) =
                (error_type, status, public_message)
            else {
                error_mapping_supported = false;
                break;
            };
            if !signature
                .throws
                .iter()
                .any(|thrown| checked.describe_type(*thrown) == error_type)
                || !error_types.insert(error_type.to_owned())
            {
                error_mapping_supported = false;
                break;
            }
            error_mappings.push((error_type.to_owned(), status, public_message.to_owned()));
        }
        if !error_mapping_supported
            || signature
                .throws
                .iter()
                .any(|thrown| !error_types.contains(&checked.describe_type(*thrown)))
        {
            continue;
        }

        let bindings = route_parameter_bindings
            .iter()
            .filter(|binding| binding.route.id == route.target.id)
            .collect::<Vec<_>>();
        if signature.params.len() != bindings.len()
            || bindings.iter().any(|binding| {
                !matches!(
                    binding.binding,
                    zirk_decorators::RouteParameterBinding::Dependency
                        | zirk_decorators::RouteParameterBinding::Path
                        | zirk_decorators::RouteParameterBinding::JsonBody
                ) || binding.is_optional
                    || binding.is_variadic
                    || binding.has_default
            })
        {
            continue;
        }

        let mut bindings = bindings;
        bindings.sort_by_key(|binding| binding.position);
        if bindings
            .iter()
            .enumerate()
            .any(|(position, binding)| binding.position as usize != position)
        {
            continue;
        }

        let route_alias = format!("_zirk_framework_route_{route_index}");
        let route_reference = zirk_decorators::DeclarationReference::compiler_generated(
            route.target.package.clone(),
            route.target.module.clone(),
            route.target.declaration.clone(),
            route.target.source_anchor.clone(),
            route.target.visibility.clone(),
            route.target.contract_fingerprint.clone(),
        );
        let import_source = if route.target.package == local_package {
            let Some(target_file) =
                provider_declaration_file(program, sources, &route_reference, local_package)
            else {
                continue;
            };
            let Some(path) = relative_import_path(generated_file_name, target_file) else {
                continue;
            };
            format!("\"{path}\"")
        } else {
            let module = route
                .target
                .module
                .strip_prefix("src.")
                .unwrap_or(&route.target.module);
            if module == "package" {
                route.target.package.clone()
            } else {
                format!("{}::{module}", route.target.package)
            }
        };
        route_imports.insert(format!(
            "import {{ {} -> {route_alias} }} from {import_source};",
            route.target.declaration
        ));
        for (error_type, _, _) in &error_mappings {
            let Some(class) = checked
                .classes
                .iter()
                .find(|class| class.name == *error_type)
            else {
                error_mapping_supported = false;
                break;
            };
            let error_source = sources.file(class.span.file);
            let Some(error_import_path) =
                relative_import_path(generated_file_name, error_source.name())
            else {
                error_mapping_supported = false;
                break;
            };
            route_imports.insert(format!(
                "import {{ {error_type} }} from \"{error_import_path}\";"
            ));
        }
        if !error_mapping_supported {
            route_imports.remove(&format!(
                "import {{ {} -> {route_alias} }} from {import_source};",
                route.target.declaration
            ));
            continue;
        }

        let mut arguments = Vec::with_capacity(bindings.len());
        let mut binding_prelude = Vec::new();
        let mut supported = true;
        for binding in &bindings {
            if binding.binding == zirk_decorators::RouteParameterBinding::Path {
                let key = binding.key.as_deref().unwrap_or(&binding.label);
                let parameter = format!("_zirk_route_{route_index}_arg_{}", binding.position);
                let raw_parameter = format!("{parameter}_raw");
                let raw_key = format!("{:?}", key);
                let bad_request = "HTTPResponse.from_text(400, \"Invalid route parameter\")";
                match binding.type_name.as_str() {
                    "String" => binding_prelude.push(format!(
                        "mut {parameter}: String = parameters.get({raw_key}) ?? \"\";"
                    )),
                    "Int32" => {
                        binding_prelude.push(format!(
                            "mut {raw_parameter}: String = parameters.get({raw_key}) ?? \"\"; mut {parameter}: Int32 = 0; match Int32.parse({raw_parameter}) {{ Ok(value) => {{ {parameter} = value; }} Error(_) => {{ return {bad_request}; }} }}"
                        ));
                    }
                    _ => {
                        supported = false;
                        break;
                    }
                }
                for validator in &binding.validators {
                    let check = match validator {
                        zirk_decorators::RouteValidator::MinValue(value) => {
                            Some(format!("{parameter} < {value}"))
                        }
                        zirk_decorators::RouteValidator::MaxValue(value) => {
                            Some(format!("{parameter} > {value}"))
                        }
                        zirk_decorators::RouteValidator::Required => None,
                        _ => {
                            supported = false;
                            break;
                        }
                    };
                    if let Some(check) = check {
                        binding_prelude.push(format!("if {check} {{ return {bad_request}; }}"));
                    }
                }
                if !supported {
                    break;
                }
                arguments.push(parameter);
                continue;
            }

            if binding.binding == zirk_decorators::RouteParameterBinding::JsonBody {
                if binding.type_name != "Int32" {
                    supported = false;
                    break;
                }
                route_imports.insert("import { JSON } from std.json;".to_owned());
                let parameter = format!("_zirk_route_{route_index}_arg_{}", binding.position);
                let body_text = format!("{parameter}_text");
                let body_json = format!("{parameter}_json");
                let body_serialized = format!("{parameter}_serialized");
                let content_types = format!("{parameter}_content_types");
                let bad_text = "HTTPResponse.from_text(400, \"Invalid UTF-8 request body\")";
                let bad_json = "HTTPResponse.from_text(400, \"Malformed JSON request body\")";
                let bad_scalar = "HTTPResponse.from_text(400, \"Invalid JSON scalar\")";
                let bad_media = "HTTPResponse.from_text(415, \"Unsupported media type\")";
                binding_prelude.push(format!(
                    "mut {content_types}: List<String> = List(); match request.header_values(\"content-type\") {{ Ok(values) => {{ {content_types} = values; }} Error(_) => {{ return {bad_media}; }} }} if {content_types}.length != 1 || !{content_types}[0].starts_with(\"application/json\") {{ return {bad_media}; }}"
                ));
                binding_prelude.push(format!(
                    "mut {body_text}: String = \"\"; match request.text_body() {{ Ok(value) => {{ {body_text} = value; }} Error(_) => {{ return {bad_text}; }} }}"
                ));
                binding_prelude.push(format!(
                    "mut {body_json}: Dynamic = JSON.null_value(); try {{ {body_json} = JSON.parse({body_text}); }} catch JsonConversionError(_) {{ return {bad_json}; }}"
                ));
                binding_prelude.push(format!(
                    "mut {body_serialized}: String = \"\"; try {{ {body_serialized} = JSON.stringify({body_json}); }} catch JsonConversionError(_) {{ return {bad_json}; }}"
                ));
                binding_prelude.push(format!(
                    "mut {parameter}: Int32 = 0; match Int32.parse({body_serialized}) {{ Ok(value) => {{ {parameter} = value; }} Error(_) => {{ return {bad_scalar}; }} }}"
                ));
                for validator in &binding.validators {
                    let check = match validator {
                        zirk_decorators::RouteValidator::MinValue(value) => {
                            Some(format!("{parameter} < {value}"))
                        }
                        zirk_decorators::RouteValidator::MaxValue(value) => {
                            Some(format!("{parameter} > {value}"))
                        }
                        zirk_decorators::RouteValidator::Required => None,
                        _ => {
                            supported = false;
                            break;
                        }
                    };
                    if let Some(check) = check {
                        binding_prelude.push(format!(
                            "if {check} {{ return HTTPResponse.from_text(400, \"JSON body validation failed\"); }}"
                        ));
                    }
                }
                if !supported {
                    break;
                }
                arguments.push(parameter);
                continue;
            }

            let provider = metadata_graph.iter().find(|candidate| {
                if candidate.schema != "provider"
                    || portable_component_field(&candidate.descriptor, "token")
                        .and_then(portable_framework_string)
                        != Some(binding.type_name.as_str())
                {
                    return false;
                }
                let implementation =
                    portable_component_field(&candidate.descriptor, "implementation")
                        .and_then(portable_framework_string)
                        .unwrap_or(&candidate.target_name);
                steps.iter().any(|step| {
                    step.implementation.declaration() == implementation
                        || step.implementation.stable_id() == candidate.target.id
                })
            });
            let Some(provider) = provider else {
                supported = false;
                break;
            };
            let implementation = portable_component_field(&provider.descriptor, "implementation")
                .and_then(portable_framework_string)
                .unwrap_or(&provider.target_name);
            let Some(step) = steps
                .iter()
                .find(|step| step.implementation.declaration() == implementation)
            else {
                supported = false;
                break;
            };
            let Some(index) = indices.get(step.implementation.stable_id()) else {
                supported = false;
                break;
            };
            if value_types
                .get(step.implementation.stable_id())
                .map(String::as_str)
                != Some(binding.type_name.as_str())
            {
                supported = false;
                break;
            }
            let expression = match step.scope {
                zirk_decorators::ProviderScope::Application if has_application && has_request => {
                    format!("request_scope.application_provider_{index}()")
                }
                zirk_decorators::ProviderScope::Application if has_application => {
                    format!("application.provider_{index}()")
                }
                zirk_decorators::ProviderScope::Request if has_request => {
                    format!("request_scope.provider_{index}()")
                }
                zirk_decorators::ProviderScope::Transient => format!(
                    "_zirk_resolve_provider_{index}({})",
                    if has_application { "application" } else { "" }
                ),
                _ => {
                    supported = false;
                    break;
                }
            };
            arguments.push(expression);
        }
        if !supported {
            route_imports.remove(&format!(
                "import {{ {} -> {route_alias} }} from {import_source};",
                route.target.declaration
            ));
            continue;
        }

        let mut callback = String::from(
            "(request: HTTPRequest, parameters: HTTPRouteParameters): HTTPResponse => { ",
        );
        if has_request {
            let Some(create_name) = request_create_name else {
                return Err("request provider container has no generated constructor".into());
            };
            let args = if has_application {
                "application".to_owned()
            } else {
                String::new()
            };
            callback.push_str(&format!(
                "mut request_scope: {request_type} = {create_name}({args}); "
            ));
        }
        let has_request_resources = has_request
            && steps.iter().any(|step| {
                step.scope == zirk_decorators::ProviderScope::Request
                    && type_implements_resource(
                        checked,
                        value_types
                            .get(step.implementation.stable_id())
                            .map(String::as_str)
                            .unwrap_or_default(),
                    )
            });
        if has_request_resources {
            callback.push_str("mut response: HTTPResponse = HTTPResponse.from_text(500, \"handler cancelled\"); try { ");
        }
        callback.push_str(&binding_prelude.join(" "));
        if !signature.throws.is_empty() {
            if !has_request_resources {
                callback.push_str("mut response: HTTPResponse = HTTPResponse.from_text(500, \"Internal Server Error\"); ");
            }
            callback.push_str(&format!(
                "try {{ response = {route_alias}({}); }}",
                arguments.join(", ")
            ));
            for (error_type, status, message) in &error_mappings {
                callback.push_str(&format!(" catch {error_type}(_) {{ response = HTTPResponse.from_text({status}, {message:?}); }}"));
            }
        } else if has_request_resources {
            callback.push_str(&format!(
                "response = {route_alias}({});",
                arguments.join(", ")
            ));
        } else {
            callback.push_str(&format!(
                "return {route_alias}({}); }}",
                arguments.join(", ")
            ));
        }
        if has_request_resources {
            callback.push_str(" } finally { request_scope.close(); } return response; }");
        } else if !signature.throws.is_empty() {
            callback.push_str(" return response; }");
        }
        let dispatch_path = framework_http_dispatch_path(path);
        if has_application_resources {
            generated_routes.push(format!(
                "routes.add(HTTPRouteHandler.create_with_lifecycle(\"{descriptor_method}\", \"{dispatch_path}\", -1, {callback}, (): Void => {{ application.close(); }}));"
            ));
        } else {
            generated_routes.push(format!(
                "routes.add(HTTPRouteHandler.create(\"{descriptor_method}\", \"{dispatch_path}\", -1, {callback}));"
            ));
        }
    }

    if generated_routes.is_empty() {
        return Ok(());
    }
    imports.insert(
        "import { HTTPRequest, HTTPResponse, HTTPRouteHandler, HTTPRouteParameters } from std.http;"
            .to_owned(),
    );
    imports.extend(route_imports);
    let mut function_name = FRAMEWORK_ROUTE_FACTORY.to_owned();
    let has_placeholder = program
        .functions
        .iter()
        .any(|function| is_framework_route_placeholder(function, sources));
    while !has_placeholder
        && program
            .functions
            .iter()
            .any(|function| function.name.name == function_name)
    {
        function_name.push('_');
    }
    let mut generated = String::new();
    let startup_effects = steps
        .iter()
        .filter(|step| step.scope == zirk_decorators::ProviderScope::Application)
        .flat_map(|step| {
            factory_effects
                .get(step.implementation.stable_id())
                .into_iter()
                .flatten()
                .cloned()
        })
        .collect::<std::collections::BTreeSet<_>>();
    let startup_throws = if startup_effects.is_empty() {
        String::new()
    } else {
        format!(
            " throws {}",
            startup_effects.into_iter().collect::<Vec<_>>().join(" | ")
        )
    };
    if has_application {
        let Some(create_name) = application_create_name else {
            return Err("application provider container has no generated constructor".into());
        };
        generated.push_str(&format!(
            "share fn {function_name}(): List<HTTPRouteHandler>{startup_throws} {{ mut application: {application_type} = {create_name}(); "
        ));
    } else {
        generated.push_str(&format!(
            "share fn {function_name}(): List<HTTPRouteHandler>{startup_throws} {{ "
        ));
    }
    generated.push_str("mut routes: List<HTTPRouteHandler> = List(); ");
    generated.push_str(&generated_routes.join(" "));
    generated.push_str(" return routes; }\n");
    source.push_str(&generated);
    Ok(())
}

fn framework_http_dispatch_path(path: &str) -> String {
    let mut result = String::with_capacity(path.len());
    let mut in_parameter = false;
    for character in path.chars() {
        match character {
            '{' if !in_parameter => {
                result.push(':');
                in_parameter = true;
            }
            '}' if in_parameter => in_parameter = false,
            _ => result.push(character),
        }
    }
    result
}

fn type_mentions_name(ty: &str, name: &str) -> bool {
    ty.match_indices(name).any(|(index, _)| {
        let before = ty[..index].chars().next_back();
        let after = ty[index + name.len()..].chars().next();
        before.is_none_or(|character| !character.is_alphanumeric() && character != '_')
            && after.is_none_or(|character| !character.is_alphanumeric() && character != '_')
    })
}

fn type_implements_resource(checked: &zirk_sema::CheckedProgram, type_name: &str) -> bool {
    let short_name = type_name.rsplit("::").next().unwrap_or(type_name);
    let Some(class) = checked
        .classes
        .iter()
        .find(|class| class.name == short_name)
    else {
        return false;
    };
    let Some(resource_contract) = checked
        .contracts
        .iter()
        .position(|contract| contract.name == "Resource")
    else {
        return false;
    };
    class.contract_instances.iter().any(|instance| {
        checked
            .contract_instances
            .get(*instance as usize)
            .is_some_and(|instance| instance.contract as usize == resource_contract)
    })
}

fn provider_declared_effects(
    records: &[crate::zpkg::PortableFrameworkRecord],
    callable: &zirk_decorators::DeclarationReference,
) -> Vec<String> {
    let Some(record) = records.iter().find(|record| {
        record.schema == "provider"
            && record.target.package == callable.package()
            && record.target.module == callable.module()
            && record.target.declaration == callable.declaration()
    }) else {
        return Vec::new();
    };
    let crate::zpkg::PortableFrameworkValue::Record(fields) = &record.target_metadata else {
        return Vec::new();
    };
    let Some(crate::zpkg::PortableFrameworkValue::String(signature)) = fields.get(3) else {
        return Vec::new();
    };
    let Some((_, throws)) = signature.rsplit_once(" throws ") else {
        return Vec::new();
    };
    throws
        .split(" | ")
        .map(str::trim)
        .filter(|effect| !effect.is_empty() && crate::zpkg::is_source_reference_text(effect))
        .map(str::to_owned)
        .collect()
}

fn project_global_specs(
    project: Option<&crate::modules::ProjectContext>,
) -> Vec<zirk_sema::ProjectGlobalSpec> {
    let Some(project) =
        project.filter(|project| project.manifest.kind == crate::project::ProjectKind::Application)
    else {
        return Vec::new();
    };
    project
        .manifest
        .globals
        .iter()
        .enumerate()
        .map(|(index, (name, global))| zirk_sema::ProjectGlobalSpec {
            name: name.clone(),
            type_name: global.type_name.clone(),
            type_source: global
                .from
                .as_ref()
                // Match the loader's file names, whose separators are native.
                .map(|source| {
                    crate::modules::absolute_normalize(&project.root.join(source))
                        .display()
                        .to_string()
                }),
            readonly: global.readonly,
            has_explicit_default: global.default.is_some(),
            default_function: Some(format!("$zirk.global.default.{index}")),
            // `.zkinit` spans belong to a separate source file and are kept
            // by the manifest parser. The frontend does not yet add that file
            // to the Zirk SourceMap, so the checker uses the entry span for
            // diagnostics until manifest diagnostics move to a shared map.
            span: None,
        })
        .collect()
}

const FRAMEWORK_ROUTE_FACTORY: &str = "_zirk_framework_routes_create";
const FRAMEWORK_ROUTE_PLACEHOLDER_FILE: &str = ".zirk-framework-routes.placeholder.zrk";

fn install_framework_route_factory_placeholder(
    sources: &mut SourceMap,
    program: &mut zirk_ast::Program,
    sink: &mut DiagnosticSink,
) -> bool {
    if !sources
        .files()
        .any(|(_, file)| file.text().contains(FRAMEWORK_ROUTE_FACTORY))
    {
        return true;
    }
    if program
        .functions
        .iter()
        .any(|function| function.name.name == FRAMEWORK_ROUTE_FACTORY)
    {
        sink.emit(
            zirk_diagnostics::Diagnostic::error(
                zirk_diagnostics::Code::new("E0497"),
                "framework route factory name is reserved",
            )
            .with_cause(format!(
                "`{FRAMEWORK_ROUTE_FACTORY}` is compiler-generated when decorated HTTP routes are present"
            )),
        );
        return false;
    }
    let generated_file_name = Path::new(sources.entry().name())
        .with_file_name(FRAMEWORK_ROUTE_PLACEHOLDER_FILE)
        .to_string_lossy()
        .into_owned();
    let placeholder = format!(
        "import {{ HTTPRouteHandler }} from std.http;\nshare fn {FRAMEWORK_ROUTE_FACTORY}(): List<HTTPRouteHandler> {{ return List(); }}\n"
    );
    let file_id = sources.add(SourceFile::new(generated_file_name, placeholder));
    let file = sources.file(file_id);
    let tokens = zirk_lexer::tokenize(file, sink);
    let mut generated = zirk_parser::parse(file, &tokens, sink);
    if sink.has_errors() {
        return false;
    }
    let entry_file = sources
        .files()
        .find(|(_, candidate)| candidate.name() == sources.entry().name())
        .map(|(id, _)| id);
    if let Some(entry_file) = entry_file {
        for function in &mut generated.functions {
            function.span.file = entry_file;
            function.name.span.file = entry_file;
        }
    }
    program.imports.extend(generated.imports);
    program.functions.extend(generated.functions);
    true
}

fn is_framework_route_placeholder(function: &zirk_ast::FnDecl, sources: &SourceMap) -> bool {
    function.name.name == FRAMEWORK_ROUTE_FACTORY
        // The placeholder's declaration span is remapped to the entry module
        // so same-module call sites resolve before generated functions exist.
        // Its dedicated synthetic source file remains the stable marker.
        && sources
            .files()
            .any(|(_, file)| file.name().ends_with(FRAMEWORK_ROUTE_PLACEHOLDER_FILE))
}

fn check_and_expand_decorators(
    sources: &mut zirk_diagnostics::SourceMap,
    program: &zirk_ast::Program,
    globals: &[zirk_sema::ProjectGlobalSpec],
    project: Option<&crate::modules::ProjectContext>,
    cancellation: Option<Arc<AtomicBool>>,
    sink: &mut DiagnosticSink,
) -> Option<(
    zirk_ast::Program,
    zirk_sema::CheckedProgram,
    Vec<zirk_decorators::ExpansionOrigin>,
    Vec<zirk_decorators::TargetMetadataEmission>,
)> {
    if program.decorator_syntax_spans.is_empty() && program.decorator_declarations.is_empty() {
        let checked = match cancellation {
            Some(cancellation) => zirk_sema::check_with_globals_cancellable(
                sources,
                program,
                globals,
                cancellation,
                sink,
            )?,
            None => zirk_sema::check_with_globals(sources, program, globals, sink),
        };
        let expanded = checked
            .expanded_program
            .clone()
            .unwrap_or_else(|| program.clone());
        return Some((expanded, checked, Vec::new(), Vec::new()));
    }
    let cache_context = project.map(project_decorator_cache_context);
    let result = match (cancellation, cache_context) {
        (Some(cancellation), Some((directory, identity))) => {
            zirk_decorators::expand_with_project_cache_cancellable(
                sources,
                program,
                globals,
                cancellation,
                directory,
                identity,
                sink,
            )?
        }
        (Some(cancellation), None) => zirk_decorators::expand_with_globals_cancellable(
            sources,
            program,
            globals,
            cancellation,
            sink,
        )?,
        (None, Some((directory, identity))) => zirk_decorators::expand_with_project_cache(
            sources, program, globals, directory, identity, sink,
        )?,
        (None, None) => zirk_decorators::expand_with_globals(sources, program, globals, sink)?,
    };
    Some((
        result.program,
        result.checked,
        result.origins,
        result.framework_metadata,
    ))
}

fn project_decorator_cache_context(project: &crate::modules::ProjectContext) -> (PathBuf, String) {
    let canonical_root =
        std::fs::canonicalize(&project.root).unwrap_or_else(|_| project.root.clone());
    let identity = format!(
        "{}@{}:{}",
        project.manifest.name,
        project.manifest.version,
        canonical_root.to_string_lossy()
    );
    (project.root.join(".zirk/cache/decorators"), identity)
}

/// Renders the checker's type map as structured JSON — sibling to the
/// diagnostics, on stdout (spec `zirk-check`, "Type-map output mode").
pub fn render_type_map(checked: &zirk_sema::CheckedProgram, sources: &SourceMap) -> String {
    let mut out = String::from("{\"types\":[");
    for (index, entry) in checked.type_map.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let file = sources.file(entry.span.file).name();
        out.push_str(&format!(
            "{{\"file\":\"{}\",\"start\":{},\"end\":{},\"kind\":\"{}\"",
            json_escape(file),
            entry.span.start,
            entry.span.end,
            entry.kind.as_str(),
        ));
        if let Some(name) = &entry.name {
            out.push_str(&format!(",\"name\":\"{}\"", json_escape(name)));
        }
        out.push_str(&format!(
            ",\"type\":\"{}\",\"inferred\":{}}}",
            json_escape(&entry.text),
            entry.inferred,
        ));
    }
    out.push_str("]}");
    out
}

/// Escapes a string for embedding in the JSON `render_type_map` writes —
/// quotes, backslashes and control characters only; the type map's own
/// field names are fixed ASCII.
fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Merges the files of a crate into the program the checker sees.
fn merge(loaded: &mut crate::modules::Crate, sink: &mut DiagnosticSink) -> zirk_ast::Program {
    let mut program = zirk_ast::Program {
        package: None,
        imports: Vec::new(),
        modules: Vec::new(),
        module_reexports: Vec::new(),
        uses: Vec::new(),
        enums: Vec::new(),
        classes: Vec::new(),
        contracts: Vec::new(),
        functions: Vec::new(),
        decorator_declarations: Vec::new(),
        decorator_syntax_spans: Vec::new(),
        type_aliases: Vec::new(),
        externs: Vec::new(),
        body: Vec::new(),
        span: loaded.sources.entry().span(0, 0),
    };

    let mut initializer_calls = Vec::new();
    for unit in &loaded.units {
        if unit.program.span.file == zirk_diagnostics::FileId::ENTRY {
            program.package = unit.program.package.clone();
        }
        program.imports.extend(unit.program.imports.iter().cloned());
        program.modules.extend(unit.program.modules.iter().cloned());
        program
            .module_reexports
            .extend(unit.program.module_reexports.iter().cloned());
        program.uses.extend(unit.program.uses.iter().cloned());
        program.enums.extend(unit.program.enums.iter().cloned());
        program.classes.extend(unit.program.classes.iter().cloned());
        program
            .contracts
            .extend(unit.program.contracts.iter().cloned());
        program
            .functions
            .extend(unit.program.functions.iter().cloned());
        program
            .decorator_declarations
            .extend(unit.program.decorator_declarations.iter().cloned());
        program
            .decorator_syntax_spans
            .extend(unit.program.decorator_syntax_spans.iter().copied());
        program
            .type_aliases
            .extend(unit.program.type_aliases.iter().cloned());
        program.externs.extend(unit.program.externs.iter().cloned());
        if !unit.program.body.is_empty()
            && !loaded.type_only_files.contains(&unit.program.span.file)
        {
            let name = format!("$zirk.module.{}", unit.program.span.file.0);
            let span = unit.program.span;
            program.functions.push(zirk_ast::FnDecl {
                name: zirk_ast::Ident::new(name.clone(), span),
                type_params: Vec::new(),
                params: Vec::new(),
                decorators: Vec::new(),
                return_type: Some(zirk_ast::TypeRef::new("Void", span)),
                throws: None,
                body: zirk_ast::Block {
                    statements: unit.program.body.clone(),
                    span,
                },
                shared: true,
                is_unsafe: false,
                is_const: false,
                span,
            });
            initializer_calls.push(zirk_ast::Stmt::Expr(zirk_ast::ExprStmt {
                expr: zirk_ast::Expr::Call(zirk_ast::CallExpr {
                    callee: Box::new(zirk_ast::Expr::Path(zirk_ast::Ident::new(name, span))),
                    type_args: Vec::new(),
                    args: Vec::new(),
                    span,
                }),
                span,
            }));
        }
    }

    let entry_span = loaded.sources.entry().span(0, 0);
    program.functions.push(zirk_ast::FnDecl {
        name: zirk_ast::Ident::new(zirk_ast::GENERATED_ENTRYPOINT, entry_span),
        type_params: Vec::new(),
        params: Vec::new(),
        decorators: Vec::new(),
        return_type: Some(zirk_ast::TypeRef::new("Void", entry_span)),
        throws: None,
        body: zirk_ast::Block {
            statements: initializer_calls,
            span: entry_span,
        },
        shared: false,
        is_unsafe: false,
        is_const: false,
        span: entry_span,
    });

    append_project_global_defaults(loaded, &mut program, sink);

    program
}

fn append_project_global_defaults(
    loaded: &mut crate::modules::Crate,
    program: &mut zirk_ast::Program,
    sink: &mut DiagnosticSink,
) {
    let Some(project) = loaded.project.as_ref() else {
        return;
    };
    if project.manifest.kind != crate::project::ProjectKind::Application {
        return;
    }
    if !project.manifest.globals.is_empty() {
        let source = loaded.sources.add(SourceFile::new(
            "std.global/types.zrk",
            "share class GlobalSnapshot<T> {\n\
                 public inmut value: T;\n\
                 public inmut revision: UInt64;\n\
             }\n\
             share class GlobalChange<T> {\n\
                 public inmut previous: T;\n\
                 public inmut current: T;\n\
                 public inmut revision: UInt64;\n\
             }\n\
             share enum GlobalWatchError { Lagged, Closed, RuntimeFailure }\n\
             share abstract class GlobalSubscription<T> {\n\
                 private inmut token: UInt64;\n\
                 private inmut snapshot_value: T;\n\
                 private inmut snapshot_revision: UInt64;\n\
             }\n",
        ));
        let file = loaded.sources.file(source);
        let tokens = zirk_lexer::tokenize(file, sink);
        let mut parsed = zirk_parser::parse(file, &tokens, sink);
        program.classes.append(&mut parsed.classes);
        program.enums.append(&mut parsed.enums);
    }
    let globals = project
        .manifest
        .globals
        .iter()
        .enumerate()
        .map(|(index, (name, global))| {
            (
                index,
                name.clone(),
                global.type_name.clone(),
                global.default.clone(),
            )
        })
        .collect::<Vec<_>>();
    let class_sources = class_source_files(&loaded.units);
    let entry_span = loaded.sources.entry().span(0, 0);
    let mut initializer_calls = Vec::new();

    for (index, name, type_name, explicit_default) in globals {
        let expression = explicit_default
            .or_else(|| default_expression_for_type(&type_name, &program.classes, &mut Vec::new()));
        let Some(expression) = expression else {
            // Semantic analysis reports the specific unsupported or ambiguous
            // type default. Do not manufacture a fallback value here.
            continue;
        };
        let source =
            format!("fn __zkinit_global_default(): {type_name} {{ return {expression}; }}\n");
        let file_id = loaded.sources.add(SourceFile::new(
            format!(".zkinit/globals/{index}-{name}.zrk"),
            source,
        ));
        let file = loaded.sources.file(file_id);
        let tokens = zirk_lexer::tokenize(file, sink);
        let mut parsed = zirk_parser::parse(file, &tokens, sink);
        let Some(mut function) = parsed.functions.pop() else {
            continue;
        };
        let initializer_name = format!("$zirk.global.default.{index}");
        function.name = zirk_ast::Ident::new(initializer_name.clone(), entry_span);
        function.span = entry_span;
        if let Some(return_type) = &mut function.return_type {
            let class_name = type_name.split(['<', '?']).next().unwrap_or(&type_name);
            if let Some(source_file) = class_sources.get(class_name) {
                return_type.span.file = *source_file;
            }
        }
        if let Some(zirk_ast::Stmt::Return(statement)) = function.body.statements.first_mut()
            && let Some(value) = &mut statement.value
        {
            patch_constructor_source_context(value, &class_sources);
        }
        program.functions.push(function);
        initializer_calls.push(zirk_ast::Stmt::Expr(zirk_ast::ExprStmt {
            expr: zirk_ast::Expr::Call(zirk_ast::CallExpr {
                callee: Box::new(zirk_ast::Expr::Path(zirk_ast::Ident::new(
                    initializer_name,
                    entry_span,
                ))),
                type_args: Vec::new(),
                args: Vec::new(),
                span: entry_span,
            }),
            span: entry_span,
        }));
    }

    if let Some(entry) = program
        .functions
        .iter_mut()
        .find(|function| function.name.name == zirk_ast::GENERATED_ENTRYPOINT)
    {
        initializer_calls.append(&mut entry.body.statements);
        entry.body.statements = initializer_calls;
    }
}

fn class_source_files(
    units: &[crate::modules::Unit],
) -> std::collections::HashMap<String, zirk_diagnostics::FileId> {
    fn add_class(
        class: &zirk_ast::ClassDecl,
        sources: &mut std::collections::HashMap<String, zirk_diagnostics::FileId>,
    ) {
        sources.insert(class.name.name.clone(), class.name.span.file);
        for nested in &class.nested {
            add_class(nested, sources);
        }
    }

    let mut sources = std::collections::HashMap::new();
    for unit in units {
        for class in &unit.program.classes {
            add_class(class, &mut sources);
        }
    }
    sources
}

fn default_expression_for_type(
    type_name: &str,
    classes: &[zirk_ast::ClassDecl],
    active: &mut Vec<String>,
) -> Option<String> {
    let type_name = type_name.trim();
    if type_name.ends_with('?') {
        return Some("null".into());
    }
    if let Some(ty) = zirk_sema::Type::from_name(type_name)
        && ty.has_default()
    {
        return Some(match ty.base {
            zirk_sema::Base::Boolean => "false".into(),
            zirk_sema::Base::String => "\"\"".into(),
            zirk_sema::Base::Int(_) | zirk_sema::Base::Float(_) | zirk_sema::Base::Decimal => {
                "0".into()
            }
            _ => return None,
        });
    }

    let class_name = type_name.split('<').next().unwrap_or(type_name).trim();
    if active.iter().any(|entry| entry == class_name) {
        return None;
    }
    let class = classes
        .iter()
        .find_map(|class| find_class(class, class_name))?;
    active.push(class_name.to_owned());
    let result = if class.constructors.is_empty() {
        Some(format!("{type_name}()"))
    } else {
        let mut eligible = Vec::new();
        for constructor in &class.constructors {
            let mut arguments = Vec::new();
            let mut derivable = true;
            for parameter in &constructor.params {
                if parameter.default.is_some() || parameter.optional {
                    continue;
                }
                let Some(value) = default_expression_for_type(&parameter.ty.name, classes, active)
                else {
                    derivable = false;
                    break;
                };
                arguments.push(format!("{}: {value}", parameter.name.name));
            }
            if derivable {
                eligible.push(format!("{type_name}({})", arguments.join(", ")));
            }
        }
        (eligible.len() == 1).then(|| eligible.remove(0))
    };
    active.pop();
    result
}

fn find_class<'a>(class: &'a zirk_ast::ClassDecl, name: &str) -> Option<&'a zirk_ast::ClassDecl> {
    if class.name.name == name {
        return Some(class);
    }
    class
        .nested
        .iter()
        .find_map(|nested| find_class(nested, name))
}

fn patch_constructor_source_context(
    expression: &mut zirk_ast::Expr,
    class_sources: &std::collections::HashMap<String, zirk_diagnostics::FileId>,
) {
    match expression {
        zirk_ast::Expr::Call(call) => {
            if let zirk_ast::Expr::Path(callee) = &mut *call.callee
                && let Some(source_file) = class_sources.get(&callee.name)
            {
                callee.span.file = *source_file;
            }
            for argument in &mut call.args {
                patch_constructor_source_context(&mut argument.value, class_sources);
            }
        }
        zirk_ast::Expr::Field(field) => {
            patch_constructor_source_context(&mut field.object, class_sources);
        }
        zirk_ast::Expr::Unary(unary) => {
            patch_constructor_source_context(&mut unary.operand, class_sources);
        }
        zirk_ast::Expr::Binary(binary) => {
            patch_constructor_source_context(&mut binary.left, class_sources);
            patch_constructor_source_context(&mut binary.right, class_sources);
        }
        zirk_ast::Expr::Ternary(ternary) => {
            patch_constructor_source_context(&mut ternary.condition, class_sources);
            patch_constructor_source_context(&mut ternary.when_true, class_sources);
            patch_constructor_source_context(&mut ternary.when_false, class_sources);
        }
        _ => {}
    }
}

/// Renders the accumulated diagnostics.
pub fn render(sink: &DiagnosticSink, json: bool, color: Color) -> String {
    let style = if json {
        RenderStyle::Json
    } else {
        RenderStyle::Human
    };
    sink.render_colored(style, color)
}

/// Resolves a source argument to the path the compiler reads.
///
/// If the argument already ends with `.zrk`, it is used verbatim. Otherwise,
/// `.zrk` is appended. This lets `zirk run main` resolve to `main.zrk` without
/// any ambiguity.
pub fn resolve_source_path(arg: &str) -> PathBuf {
    if arg.ends_with(".zrk") {
        PathBuf::from(arg)
    } else {
        PathBuf::from(format!("{arg}.zrk"))
    }
}

/// Decides whether the diagnostics carry colour.
///
/// `ZIRK_COMPILER_SPEC.md` section 9 requires deterministic output, so colour
/// only appears when the destination is a terminal a person is reading. Piping
/// the output must yield exactly the same bytes as an uncoloured run.
pub fn resolve_color(requested: Option<&str>) -> Color {
    match requested {
        Some("always") => return Color::Ansi,
        Some("never") => return Color::Never,
        _ => {}
    }

    if std::env::var_os("NO_COLOR").is_some() {
        return Color::Never;
    }

    // Standard error and not output: that is where diagnostics go.
    if std::io::stderr().is_terminal() {
        Color::Ansi
    } else {
        Color::Never
    }
}
