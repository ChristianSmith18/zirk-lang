//! The compilation driver: coordinates the backend pipeline stages.
//!
//! The CLI implements no compilation logic of its own. Each stage lives in its
//! crate; here they are coordinated, the linker is invoked and the result is
//! turned into terminal output and exit codes.
//!
//! This module is only compiled when the `backend` feature is enabled.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(unix)]
use std::process::ExitStatus;
pub use zirk_codegen_llvm::CodegenOptimizationLevel;
use zirk_codegen_llvm::{
    compile_to_object, compile_to_object_for_loading, compile_to_object_with_debug_info,
    compile_to_object_with_optimization,
};
use zirk_diagnostics::{Diagnostic, DiagnosticSink};

use crate::codes;

/// What to do with a source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Produce an executable.
    Build,
    /// Produce an executable and run it.
    Run,
}

/// Result of a compilation.
pub struct Compilation {
    pub executable: Option<PathBuf>,
    pub sink: DiagnosticSink,
    /// The files of the user that were loaded, as they were read.
    pub inputs: Vec<crate::reuse::Input>,
    /// What [`compile_for_loading`] made instead of an executable.
    pub objects: Vec<PathBuf>,
}

/// What a compilation ends with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Product {
    Executable,
    /// An executable with source-level DWARF.
    Debuggable,
    /// Objects for a running process to load.
    Objects,
}

impl Compilation {
    fn failed(sink: DiagnosticSink) -> Self {
        Self {
            executable: None,
            sink,
            inputs: Vec::new(),
            objects: Vec::new(),
        }
    }
}

/// Compiles a source file into a native executable.
pub fn compile(path: &Path, output_dir: &Path) -> Compilation {
    compile_with_optimization(path, output_dir, CodegenOptimizationLevel::None)
}

/// [`compile`] with `edit` applied to the loaded program before it is checked:
/// how `zirk test` appends its registry without rewriting the file.
pub fn compile_editing(
    path: &Path,
    output_dir: &Path,
    optimization: CodegenOptimizationLevel,
    edit: crate::frontend::ProgramEdit<'_>,
) -> Compilation {
    compile_internal(path, output_dir, optimization, Product::Executable, edit)
}

/// Compiles a source file at an explicit optimization level. `--release`
/// selects [`CodegenOptimizationLevel::Default`].
pub fn compile_with_optimization(
    path: &Path,
    output_dir: &Path,
    optimization: CodegenOptimizationLevel,
) -> Compilation {
    compile_internal(
        path,
        output_dir,
        optimization,
        Product::Executable,
        &|_, _| {},
    )
}

/// Builds one program many times, as it changes.
pub struct Session {
    path: PathBuf,
    output_dir: PathBuf,
    product: Product,
    kept: Option<Kept>,
}

/// A program that was built, to change it instead of loading it again.
struct Kept {
    program: crate::frontend::FrontendResult,
    surroundings: crate::reuse::Surroundings,
}

impl Session {
    /// With `loading` it makes objects for [`crate::loaded`] to run instead of
    /// an executable.
    pub fn new(path: &Path, output_dir: &Path, loading: bool) -> Self {
        Self {
            path: path.to_path_buf(),
            output_dir: output_dir.to_path_buf(),
            product: if loading {
                Product::Objects
            } else {
                Product::Executable
            },
            kept: None,
        }
    }

    /// Builds the program as its files are now.
    pub fn build(&mut self) -> Compilation {
        // What is kept is put back only once it is known to be right.
        let mut kept = self
            .kept
            .take()
            .and_then(|kept| kept.changed_as_the_files(&self.path));
        if let Some(kept) = kept.take_if(|kept| crate::patch::check(&mut kept.program).is_some()) {
            let compilation = self.finish(&kept.program, DiagnosticSink::new());
            self.kept = Some(kept);
            return compilation;
        }
        // It has an error, or a warning, and a build from the start tells it
        // as every other build does.
        let surroundings = crate::reuse::Surroundings::of(&self.path);
        let mut sink = DiagnosticSink::new();
        let Some(program) =
            crate::frontend::run_frontend_to_build(&self.path, &|_, _| {}, &mut sink)
        else {
            self.kept = kept;
            return Compilation::failed(sink);
        };
        let silent = sink.is_empty();
        let compilation = self.finish(&program, sink);
        self.kept = surroundings
            .filter(|_| silent && !compilation.sink.has_errors())
            .map(|surroundings| Kept {
                program,
                surroundings,
            });
        compilation
    }

    fn finish(
        &self,
        program: &crate::frontend::FrontendResult,
        sink: DiagnosticSink,
    ) -> Compilation {
        finish(
            &self.path,
            &self.output_dir,
            CodegenOptimizationLevel::None,
            self.product,
            program,
            sink,
        )
    }
}

impl Kept {
    /// This program with the bodies that its files have now, or `None` when
    /// something else changed.
    fn changed_as_the_files(mut self, path: &Path) -> Option<Self> {
        if crate::reuse::Surroundings::of(path)? != self.surroundings {
            return None;
        }
        for index in 0..self.program.inputs.len() {
            let before = &self.program.inputs[index];
            let (now, content) = crate::reuse::Input::read_with_content(before.path())?;
            if now == *before {
                continue;
            }
            if !now.is_in_the_place_of(before) {
                return None;
            }
            let text = String::from_utf8(content).ok()?;
            crate::patch::replace_body(&mut self.program, now.path(), &text)?;
            self.program.inputs[index] = now;
        }
        Some(self)
    }
}

/// Compiles a native executable with source-level DWARF for native debugging.
pub fn compile_with_debug_info(
    path: &Path,
    output_dir: &Path,
    optimization: CodegenOptimizationLevel,
) -> Compilation {
    compile_internal(
        path,
        output_dir,
        optimization,
        Product::Debuggable,
        &|_, _| {},
    )
}

fn compile_internal(
    path: &Path,
    output_dir: &Path,
    optimization: CodegenOptimizationLevel,
    product: Product,
    edit: crate::frontend::ProgramEdit<'_>,
) -> Compilation {
    let mut sink = DiagnosticSink::new();
    match crate::frontend::run_frontend_to_build(path, edit, &mut sink) {
        Some(program) => finish(path, output_dir, optimization, product, &program, sink),
        None => Compilation::failed(sink),
    }
}

/// Generates the code of a program that is checked.
fn finish(
    path: &Path,
    output_dir: &Path,
    optimization: CodegenOptimizationLevel,
    product: Product,
    program: &crate::frontend::FrontendResult,
    mut sink: DiagnosticSink,
) -> Compilation {
    let debug_info = product == Product::Debuggable;
    let crate::frontend::FrontendResult {
        program,
        checked,
        sources,
        module_roots,
        project,
        inputs,
        ..
    } = program;

    let mut ir = zirk_ir::lower(program, checked);
    let mut portable_packages = match load_portable_package_links(module_roots) {
        Ok(packages) => packages,
        Err(error) => {
            sink.emit(
                Diagnostic::error(
                    codes::PACKAGE_RESOLUTION,
                    "could not load a dependency's portable package IR",
                )
                .with_cause(error)
                .with_help("reinstall the package artifact or rebuild it with this compiler"),
            );
            return Compilation::failed(sink);
        }
    };
    if let Err(error) = wire_portable_package_dependencies(&mut portable_packages) {
        sink.emit(
            Diagnostic::error(
                codes::PACKAGE_RESOLUTION,
                "could not validate a portable package dependency",
            )
            .with_cause(error)
            .with_help("install the exact dependency artifact used to build the package"),
        );
        return Compilation::failed(sink);
    }
    // A package's code is compiled apart, but its `Weak<T>` can observe what
    // the program holds, and the other way around.
    let observes_liveness = ir.observes_reference_lifetime()
        || portable_packages
            .iter()
            .any(|package| package.module.observes_reference_lifetime());
    ir.observes_liveness = observes_liveness;
    for package in &mut portable_packages {
        package.module.observes_liveness = observes_liveness;
    }
    let package_refs = portable_packages.iter().collect::<Vec<_>>();
    if let Err(error) = wire_portable_package_imports(&mut ir, &package_refs) {
        sink.emit(
            Diagnostic::error(
                codes::PACKAGE_RESOLUTION,
                "could not link the imported package API to its portable IR",
            )
            .with_cause(error)
            .with_help("rebuild the package artifact and its client with the same Zirk compiler"),
        );
        return Compilation::failed(sink);
    }

    if let Some((_, size_bytes, span)) = ir.oversized_union_payloads().into_iter().next() {
        sink.emit(
            Diagnostic::error(
                codes::UNION_PAYLOAD_TOO_LARGE,
                format!(
                    "union payload is {size_bytes} bytes, exceeding the {}-byte inline limit",
                    zirk_ir::MAX_INLINE_UNION_PAYLOAD_BYTES
                ),
            )
            .at(sources.location(span))
            .with_cause("large union payloads do not use an implicit boxed fallback")
            .with_help(
                "split the payload into smaller alternatives or pass it by managed reference",
            ),
        );
        return Compilation::failed(sink);
    }

    // A debug build keeps every function, so that a breakpoint can be put in
    // one that nothing calls yet.
    if !debug_info {
        let calls = |module: &zirk_ir::Module| {
            let names = module.externs.iter().map(|function| function.name.clone());
            names.collect::<std::collections::BTreeSet<_>>()
        };
        let mut outside = calls(&ir);
        for package in &portable_packages {
            outside.extend(calls(&package.module));
        }
        for package in &mut portable_packages {
            package.module.called_from_outside = Some(outside.clone());
        }
        ir.called_from_outside = Some(outside);
    }

    // A malformed IR is a compiler bug, not a user error. It is reported as
    // such so nobody wastes time looking for the mistake in their own code.
    if let Err(errors) = zirk_ir::verify(&ir) {
        // What a lock view forbids is partly known only from the lowered
        // program: those are mistakes in the source, reported where they are.
        if errors
            .iter()
            .all(|error| error.lock_view_boundary.is_some())
        {
            let mut spans: Vec<_> = errors
                .iter()
                .filter_map(|error| error.lock_view_boundary)
                .collect();
            spans.sort_by_key(|span| (span.file.0, span.start));
            spans.dedup();
            for span in spans {
                sink.emit(
                    Diagnostic::error(
                        zirk_sema::codes::TYPE_MISMATCH,
                        "this operation is not available while a lock view is live",
                    )
                    .at(sources.location(span))
                    .with_snippet(sources.snippet(span))
                    .with_cause(
                        "it calls the runtime or the host, and a lock view cannot be held across that",
                    )
                    .with_help("compute the value outside the callback"),
                );
            }
            return Compilation::failed(sink);
        }
        let detail = errors
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        sink.emit(
            Diagnostic::error(codes::INTERNAL_ERROR, "the compiler produced invalid IR")
                .with_cause(detail)
                .with_help(
                    "this is a compiler bug: please report it with the source that triggered it",
                ),
        );
        return Compilation::failed(sink);
    }

    if let Some(project) = project.as_ref()
        && let Err(error) = validate_package_abis(&ir, program, sources, module_roots, project)
    {
        sink.emit(
            Diagnostic::error(
                codes::PACKAGE_RESOLUTION,
                "a dependency's package ABI is incompatible with this project",
            )
            .with_cause(error)
            .with_help("rebuild the dependency and project with the same Zirk compiler"),
        );
        return Compilation::failed(sink);
    }

    let built_as_project = path.is_dir() || path.file_name().is_some_and(|name| name == ".zkinit");
    let stem = match project.as_ref() {
        Some(project) if built_as_project => project_program_name(&project.manifest.name),
        _ => path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "program".to_string()),
    };

    if let Err(error) = std::fs::create_dir_all(output_dir) {
        sink.emit(
            Diagnostic::error(
                codes::OUTPUT_UNAVAILABLE,
                format!("could not create `{}`", output_dir.display()),
            )
            .with_cause(error.to_string()),
        );
        return Compilation::failed(sink);
    }

    let object = output_dir.join(format!("{stem}{}", object_extension()));
    let executable = output_dir.join(exe_name(&stem));

    let mut link_objects = vec![object.clone()];
    let emission = if debug_info {
        compile_to_object_with_debug_info(&ir, &stem, sources, &object, optimization)
    } else if product == Product::Objects {
        compile_to_object_for_loading(&ir, &stem, &object).map(|objects| link_objects = objects)
    } else if optimization == CodegenOptimizationLevel::None {
        compile_to_object(&ir, &stem, &object)
    } else {
        compile_to_object_with_optimization(&ir, &stem, &object, optimization)
    };
    if let Err(diagnostic) = emission {
        sink.emit(*diagnostic);
        return Compilation::failed(sink);
    }

    for package in &portable_packages {
        let package_object = output_dir.join(format!(
            "package-{}{}",
            package.object_stem,
            object_extension()
        ));
        let mut written = vec![package_object.clone()];
        let emission = if product == Product::Objects {
            compile_to_object_for_loading(&package.module, &package.object_stem, &package_object)
                .map(|objects| written = objects)
        } else if optimization == CodegenOptimizationLevel::None {
            compile_to_object(&package.module, &package.object_stem, &package_object)
        } else {
            compile_to_object_with_optimization(
                &package.module,
                &package.object_stem,
                &package_object,
                optimization,
            )
        };
        if let Err(diagnostic) = emission {
            sink.emit(*diagnostic);
            return Compilation::failed(sink);
        }
        link_objects.extend(written);
    }

    if product == Product::Objects {
        return Compilation {
            executable: None,
            sink,
            inputs: inputs.clone(),
            objects: link_objects,
        };
    }
    if let Err(diagnostic) = link(&link_objects, &executable, debug_info) {
        sink.emit(*diagnostic);
        return Compilation::failed(sink);
    }
    if debug_info && let Err(diagnostic) = write_native_debug_symbols(&executable) {
        sink.emit(*diagnostic);
        return Compilation::failed(sink);
    }

    if let Some(project) = project.as_ref()
        && project.manifest.kind == crate::project::ProjectKind::Package
        && let Err(error) = write_compiled_package_union_metadata(&ir, program, sources, project)
    {
        sink.emit(
            Diagnostic::error(
                codes::OUTPUT_UNAVAILABLE,
                "could not write compiled package union ABI metadata",
            )
            .with_cause(error)
            .with_help("check that the package build directory is writable"),
        );
        return Compilation::failed(sink);
    }

    Compilation {
        executable: Some(executable),
        sink,
        inputs: inputs.clone(),
        objects: Vec::new(),
    }
}

/// The file name of the program of the project called `name`. A project can
/// have any name, so what could leave the output directory or hide the file is
/// taken out. Its dots become `_` on every system: macOS takes some endings,
/// such as `.app` and `.service`, for an application folder, and kills a
/// program with that name when it starts.
fn project_program_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let file: String = last
        .trim()
        .trim_start_matches('.')
        .chars()
        .map(|c| match c {
            '-' | '_' => c,
            c if c.is_alphanumeric() => c,
            _ => '_',
        })
        .collect();
    if file.is_empty() {
        "program".to_string()
    } else {
        file
    }
}

/// The sidecar is package build output, not source input; it is intentionally
/// omitted from package source-integrity hashes. Portable `.zpkg` packaging
/// can carry these same bounded bytes when that artifact format is introduced.
const COMPILED_PACKAGE_UNION_METADATA: &str = "union-package-metadata.zku";
const COMPILED_PACKAGE_GENERIC_CONTRACT_METADATA: &str = "generic-contract-metadata.zkc";
/// The files a build may read from the `build` directory of a package.
pub(crate) const COMPILED_PACKAGE_METADATA: [&str; 2] = [
    COMPILED_PACKAGE_UNION_METADATA,
    COMPILED_PACKAGE_GENERIC_CONTRACT_METADATA,
];
const MAX_COMPILED_PACKAGE_UNION_METADATA_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct GenericContractPackageMetadata {
    schema: u16,
    contracts: std::collections::BTreeMap<String, String>,
}

const GENERIC_CONTRACT_PACKAGE_METADATA_SCHEMA: u16 = 1;

/// Returns the public union layouts whose declarations belong to a package.
fn package_public_union_layouts(
    ir: &zirk_ir::Module,
    program: &zirk_ast::Program,
    sources: &zirk_diagnostics::SourceMap,
    project_root: &Path,
) -> Result<Vec<zirk_ir::UnionTypeLayout>, String> {
    package_public_union_layouts_within(ir, program, sources, project_root)
}

fn package_public_union_layouts_within(
    ir: &zirk_ir::Module,
    program: &zirk_ast::Program,
    sources: &zirk_diagnostics::SourceMap,
    package_root: &Path,
) -> Result<Vec<zirk_ir::UnionTypeLayout>, String> {
    use std::collections::{BTreeSet, HashSet};

    let package_root = package_root
        .canonicalize()
        .unwrap_or_else(|_| package_root.to_path_buf());
    let union_aliases = ir
        .union_types
        .iter()
        .flat_map(|layout| layout.source_aliases.iter().cloned())
        .collect::<HashSet<_>>();

    let exported_aliases = program
        .type_aliases
        .iter()
        .filter(|alias| alias.shared && union_aliases.contains(&alias.name.name))
        .filter_map(|alias| {
            let source = PathBuf::from(sources.location(alias.span).file);
            let source = source.canonicalize().unwrap_or(source);
            source
                .starts_with(&package_root)
                .then(|| alias.name.name.clone())
        })
        .collect::<BTreeSet<_>>();
    Ok(ir
        .union_types
        .iter()
        .filter_map(|layout| {
            let aliases = layout
                .source_aliases
                .iter()
                .filter(|alias| exported_aliases.contains(*alias))
                .cloned()
                .collect::<Vec<_>>();
            (!aliases.is_empty()).then(|| {
                let mut package_layout = layout.clone();
                package_layout.source_aliases = aliases;
                package_layout
            })
        })
        .collect())
}

/// Validates dependency artifact metadata before object emission. Packages
/// without a compiled sidecar remain source packages and use the current
/// verified graph's metadata; an existing sidecar is authoritative and stale
/// fingerprints fail closed with rebuild guidance.
fn validate_package_abis(
    ir: &zirk_ir::Module,
    program: &zirk_ast::Program,
    sources: &zirk_diagnostics::SourceMap,
    module_roots: &crate::modules::ModuleRoots,
    project: &crate::modules::ProjectContext,
) -> Result<(), String> {
    for package_name in project.manifest.dependencies.keys() {
        let package_source_root = module_roots
            .packages
            .get(package_name)
            .ok_or_else(|| format!("dependency `{package_name}` has no resolved package root"))?;
        let package_root = package_manifest_root(package_source_root)
            .ok_or_else(|| format!("dependency `{package_name}` has no package manifest root"))?;
        let required_unions =
            package_public_union_layouts_within(ir, program, sources, package_source_root)?;
        if !required_unions.is_empty() {
            let metadata_path = package_root
                .join("build")
                .join(COMPILED_PACKAGE_UNION_METADATA);
            let package_metadata = match std::fs::symlink_metadata(&metadata_path) {
                Ok(info) => {
                    if !info.file_type().is_file() {
                        return Err(format!(
                            "dependency `{package_name}` union metadata `{}` is not a regular file",
                            metadata_path.display()
                        ));
                    }
                    if info.len() > MAX_COMPILED_PACKAGE_UNION_METADATA_BYTES {
                        return Err(format!(
                            "dependency `{package_name}` union metadata exceeds the 64 MiB limit"
                        ));
                    }
                    std::fs::read(&metadata_path).map_err(|error| {
                    format!(
                        "could not read dependency `{package_name}` union metadata `{}`: {error}",
                        metadata_path.display()
                    )
                })?
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    zirk_ir::UnionPackageMetadata::current(required_unions.clone())
                        .and_then(|metadata| metadata.encode())
                        .map_err(|error| format!("dependency `{package_name}`: {error}"))?
                }
                Err(error) => {
                    return Err(format!(
                        "could not inspect dependency `{package_name}` union metadata `{}`: {error}",
                        metadata_path.display()
                    ));
                }
            };
            zirk_ir::validate_package_union_imports(&package_metadata, &required_unions)
                .map_err(|error| format!("dependency `{package_name}`: {error}"))?;
        }

        let required_contracts =
            package_public_generic_contracts_within(program, sources, &package_root)?;
        if !required_contracts.is_empty() {
            let contract_metadata_path = package_root
                .join("build")
                .join(COMPILED_PACKAGE_GENERIC_CONTRACT_METADATA);
            let bytes = read_bounded_package_metadata(
                &contract_metadata_path,
                package_name,
                "generic contract",
            )?;
            let metadata: GenericContractPackageMetadata = serde_json::from_slice(&bytes)
                .map_err(|error| {
                    format!(
                        "dependency `{package_name}` generic contract metadata is invalid: {error}; rebuild the package"
                    )
                })?;
            if metadata.schema != GENERIC_CONTRACT_PACKAGE_METADATA_SCHEMA {
                return Err(format!(
                    "dependency `{package_name}` generic contract metadata schema {} is unsupported; rebuild the package",
                    metadata.schema
                ));
            }
            for (contract, expected) in required_contracts {
                match metadata.contracts.get(&contract) {
                    Some(actual) if actual == &expected => {}
                    Some(_) => {
                        return Err(format!(
                            "dependency `{package_name}` exports an incompatible generic contract `{contract}`; rebuild the package"
                        ));
                    }
                    None => {
                        return Err(format!(
                            "dependency `{package_name}` does not provide generic contract metadata for `{contract}`; rebuild the package"
                        ));
                    }
                }
            }
        }
    }

    Ok(())
}

fn read_bounded_package_metadata(
    path: &Path,
    package_name: &str,
    metadata_kind: &str,
) -> Result<Vec<u8>, String> {
    let info = std::fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!(
                "dependency `{package_name}` has no compiled {metadata_kind} metadata; build the dependency package first"
            )
        } else {
            format!(
                "could not inspect dependency `{package_name}` {metadata_kind} metadata `{}`: {error}",
                path.display()
            )
        }
    })?;
    if !info.file_type().is_file() {
        return Err(format!(
            "dependency `{package_name}` {metadata_kind} metadata `{}` is not a regular file",
            path.display()
        ));
    }
    if info.len() > MAX_COMPILED_PACKAGE_UNION_METADATA_BYTES {
        return Err(format!(
            "dependency `{package_name}` {metadata_kind} metadata exceeds the 64 MiB limit"
        ));
    }
    std::fs::read(path).map_err(|error| {
        format!(
            "could not read dependency `{package_name}` {metadata_kind} metadata `{}`: {error}",
            path.display()
        )
    })
}

fn package_public_generic_contracts_within(
    program: &zirk_ast::Program,
    sources: &zirk_diagnostics::SourceMap,
    package_root: &Path,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    use sha2::{Digest, Sha256};

    let package_root = package_root
        .canonicalize()
        .unwrap_or_else(|_| package_root.to_path_buf());
    let mut contracts = std::collections::BTreeMap::new();
    for contract in &program.contracts {
        if !contract.shared
            || !contract
                .methods
                .iter()
                .any(|method| !method.type_params.is_empty())
        {
            continue;
        }
        let source_path = PathBuf::from(sources.location(contract.span).file);
        let canonical_source = source_path.canonicalize().unwrap_or(source_path);
        let Ok(relative_source) = canonical_source.strip_prefix(&package_root) else {
            continue;
        };
        let identity = format!(
            "{}::{}",
            relative_source.to_string_lossy(),
            contract.name.name
        );
        let source = sources.slice(contract.span);
        let fingerprint = Sha256::digest(source.as_bytes());
        let fingerprint = fingerprint
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        contracts.insert(identity, fingerprint);
    }
    Ok(contracts)
}

fn package_manifest_root(package_source_root: &Path) -> Option<PathBuf> {
    package_source_root
        .ancestors()
        .find(|candidate| candidate.join(".zkinit").is_file())
        .map(Path::to_path_buf)
}

fn write_compiled_package_union_metadata(
    ir: &zirk_ir::Module,
    program: &zirk_ast::Program,
    sources: &zirk_diagnostics::SourceMap,
    project: &crate::modules::ProjectContext,
) -> Result<(), String> {
    let layouts = package_public_union_layouts(ir, program, sources, &project.root)?;
    let bytes = zirk_ir::UnionPackageMetadata::current(layouts)
        .and_then(|metadata| metadata.encode())
        .map_err(|error| error.to_string())?;
    let build_dir = project.root.join("build");
    if let Ok(info) = std::fs::symlink_metadata(&build_dir)
        && !info.file_type().is_dir()
    {
        return Err(format!(
            "package build directory `{}` is not a regular directory",
            build_dir.display()
        ));
    }
    std::fs::create_dir_all(&build_dir)
        .map_err(|error| format!("could not create `{}`: {error}", build_dir.display()))?;
    let destination = build_dir.join(COMPILED_PACKAGE_UNION_METADATA);
    let temporary = build_dir.join(format!(
        ".{COMPILED_PACKAGE_UNION_METADATA}.{}.tmp",
        std::process::id()
    ));
    if let Ok(info) = std::fs::symlink_metadata(&temporary)
        && !info.file_type().is_file()
    {
        return Err(format!(
            "temporary metadata path `{}` is not a regular file",
            temporary.display()
        ));
    }
    std::fs::write(&temporary, bytes)
        .map_err(|error| format!("could not write `{}`: {error}", temporary.display()))?;
    // Windows does not replace an existing destination with `rename`; remove
    // the previous sidecar first so rebuilding a package works there too.
    #[cfg(windows)]
    if destination.exists() {
        std::fs::remove_file(&destination).map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            format!("could not replace `{}`: {error}", destination.display())
        })?;
    }
    std::fs::rename(&temporary, &destination).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        format!("could not replace `{}`: {error}", destination.display())
    })?;
    let generic_contracts =
        package_public_generic_contracts_within(program, sources, &project.root)?;
    let contract_metadata = GenericContractPackageMetadata {
        schema: GENERIC_CONTRACT_PACKAGE_METADATA_SCHEMA,
        contracts: generic_contracts,
    };
    let contract_bytes = serde_json::to_vec(&contract_metadata)
        .map_err(|error| format!("could not encode generic contract metadata: {error}"))?;
    let contract_destination = build_dir.join(COMPILED_PACKAGE_GENERIC_CONTRACT_METADATA);
    let contract_temporary = build_dir.join(format!(
        ".{COMPILED_PACKAGE_GENERIC_CONTRACT_METADATA}.{}.tmp",
        std::process::id()
    ));
    if let Ok(info) = std::fs::symlink_metadata(&contract_temporary)
        && !info.file_type().is_file()
    {
        return Err(format!(
            "temporary metadata path `{}` is not a regular file",
            contract_temporary.display()
        ));
    }
    std::fs::write(&contract_temporary, contract_bytes).map_err(|error| {
        format!(
            "could not write `{}`: {error}",
            contract_temporary.display()
        )
    })?;
    if let Ok(info) = std::fs::symlink_metadata(&contract_destination)
        && !info.file_type().is_file()
    {
        let _ = std::fs::remove_file(&contract_temporary);
        return Err(format!(
            "metadata path `{}` is not a regular file",
            contract_destination.display()
        ));
    }
    std::fs::rename(&contract_temporary, &contract_destination).map_err(|error| {
        let _ = std::fs::remove_file(&contract_temporary);
        format!(
            "could not replace `{}`: {error}",
            contract_destination.display()
        )
    })?;
    Ok(())
}

/// Links the object with the Zirk runtime.
fn link(
    objects: &[PathBuf],
    executable: &Path,
    preserve_debug_info: bool,
) -> Result<(), Box<Diagnostic>> {
    let runtime = locate_runtime()?;
    let driver = link_driver();

    let run = |libraries: Vec<String>| {
        Command::new(&driver)
            .args(objects)
            .arg(&runtime)
            .args(libraries)
            .arg(dead_strip_flag())
            .args(if preserve_debug_info {
                &[][..]
            } else {
                strip_debug_info_args()
            })
            .arg("-o")
            .arg(executable)
            .output()
            .map_err(|error| {
                Diagnostic::error(codes::LINK_FAILED, "could not invoke the linker")
                    .with_cause(format!("`{}`: {error}", driver.display()))
                    .with_help(linker_help())
                    .boxed()
            })
    };
    // Loading the frameworks takes a third of the time a small program needs to
    // start, and only secure connections use them. The linker ignores what dead
    // code asks for, so without them it fails just when they are needed.
    // `-dead_strip_dylibs` does not do: it counts what dead code asks for.
    let mut output = None;
    let mut unknown = None;
    if cfg!(target_os = "macos") {
        let needs = crate::link_needs::LinkNeeds::of(objects, &runtime);
        let known = needs.as_ref().and_then(crate::link_needs::LinkNeeds::known);
        if known != Some(true) {
            output = Some(run(Vec::new())?).filter(|output| output.status.success());
        }
        if known.is_none() {
            unknown = needs;
        }
    }
    let without_frameworks = output.is_some();
    let output = match output {
        Some(output) => output,
        None => run(system_libraries())?,
    };
    if let Some(needs) = unknown
        && output.status.success()
    {
        needs.remember(!without_frameworks);
    }

    if !output.status.success() {
        // Both streams are included: on Windows the linker writes the
        // unresolved symbols to stdout and only the summary to stderr, and
        // without them the diagnostic says nothing actionable.
        let mut detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let out = String::from_utf8_lossy(&output.stdout);
        if !out.trim().is_empty() {
            detail.push('\n');
            detail.push_str(out.trim());
        }
        if detail.is_empty() {
            detail = format!("clang exited with {} and produced no output", output.status);
        }

        return Err(Diagnostic::error(codes::LINK_FAILED, "linking failed")
            .with_cause(detail)
            .with_help(linker_help())
            .boxed());
    }

    Ok(())
}

pub(crate) struct PortablePackageLink {
    pub(crate) package: String,
    pub(crate) version: String,
    pub(crate) api_fingerprint: String,
    pub(crate) module: zirk_ir::Module,
    pub(crate) object_stem: String,
    pub(crate) exports: BTreeMap<String, String>,
    pub(crate) export_records: Vec<crate::zpkg::PortableIrExport>,
    pub(crate) generic_prefixes: Vec<String>,
    dependencies: Vec<crate::zpkg::PortableIrDependency>,
}

#[cfg(test)]
impl PortablePackageLink {
    pub(crate) fn for_test(package: &str, module: zirk_ir::Module) -> Self {
        Self {
            package: package.to_owned(),
            version: "1.0.0".to_owned(),
            api_fingerprint: String::new(),
            module,
            object_stem: String::new(),
            exports: BTreeMap::new(),
            export_records: Vec::new(),
            generic_prefixes: Vec::new(),
            dependencies: Vec::new(),
        }
    }
}

pub(crate) fn load_portable_package_links(
    module_roots: &crate::modules::ModuleRoots,
) -> Result<Vec<PortablePackageLink>, String> {
    let mut packages = module_roots.precompiled.iter().collect::<Vec<_>>();
    packages.sort_by(|left, right| left.0.cmp(right.0));
    let mut links = Vec::new();
    let mut native_call_required = Vec::new();
    for (package_name, package_root) in packages {
        crate::build_record::check_built_against(
            package_name,
            package_root,
            &module_roots.contents,
        )
        .map_err(|error| error.0)?;
        let sidecar = package_root.join(".zirk/portable.ir.json");
        let ir_bytes = match std::fs::read(&sidecar) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "could not read portable IR for `{package_name}` at `{}`: {error}",
                    sidecar.display()
                ));
            }
        };
        if ir_bytes.len() > 64 * 1024 * 1024 {
            return Err(format!(
                "portable IR for `{package_name}` exceeds the 64 MiB limit"
            ));
        }
        let api_path = package_root.join(".zirk/public.api.json");
        let api_bytes = std::fs::read(&api_path).map_err(|error| {
            format!(
                "could not read portable API for `{package_name}` at `{}`: {error}",
                api_path.display()
            )
        })?;
        if api_bytes.len() > 64 * 1024 * 1024 {
            return Err(format!(
                "portable API for `{package_name}` exceeds the 64 MiB limit"
            ));
        }
        let envelope: crate::zpkg::PortableIrEnvelope = serde_json::from_slice(&ir_bytes)
            .map_err(|error| format!("portable IR for `{package_name}` is invalid: {error}"))?;
        let api: crate::zpkg::PortableApi = serde_json::from_slice(&api_bytes)
            .map_err(|error| format!("portable API for `{package_name}` is invalid: {error}"))?;
        let manifest = crate::project::read_manifest(&package_root.join(".zkinit"))
            .map_err(|error| format!("manifest for `{package_name}` is invalid: {error}"))?;
        if envelope.schema_version != zirk_package_core::PORTABLE_IR_SCHEMA_VERSION
            || api.schema_version != 1
            || envelope.package != *package_name
            || api.package != *package_name
            || envelope.version != api.version
            || manifest.name != *package_name
            || envelope.version != manifest.version
        {
            return Err(format!(
                "portable API/IR identity or schema does not match `{package_name}`"
            ));
        }
        crate::zpkg::validate_portable_ir_dependencies(&envelope.package, &envelope.dependencies)
            .map_err(|error| {
            format!("portable dependencies for `{package_name}` are invalid: {error}")
        })?;
        let mut module = envelope.module;
        module
            .functions
            .retain(|function| function.name != "$zirk.entry");
        attribute_to_package(&mut module, package_name)?;
        crate::precompiled::check_conversions(&mut module);
        zirk_ir::verify(&module).map_err(|errors| {
            format!(
                "portable IR for `{package_name}` failed verification: {}",
                errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        })?;
        crate::precompiled::recompute_roots(&mut module);
        crate::zpkg::validate_portable_ir_exports(&module, &envelope.exports)
            .map_err(|error| error.0)?;
        if crate::zpkg::build_portable_ir_exports(&api, &module).map_err(|error| error.0)?
            != envelope.exports
        {
            return Err(format!(
                "portable IR exports for `{package_name}` differ from the typed public API"
            ));
        }
        let exports = envelope
            .exports
            .iter()
            .map(|export| {
                (
                    export.api_symbol.clone(),
                    format!("zk_{}", export.ir_symbol),
                )
            })
            .collect();
        let mut hasher = sha2::Sha256::new();
        use sha2::Digest;
        hasher.update(package_name.as_bytes());
        let digest = hasher.finalize();
        let object_stem = format!(
            "zpkg-{}",
            digest[..8]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        native_call_required.push(
            manifest
                .requires
                .contains(&crate::project::Capability::NativeCall),
        );
        links.push(PortablePackageLink {
            package: package_name.clone(),
            version: envelope.version,
            api_fingerprint: api.fingerprint.clone(),
            module,
            object_stem,
            exports,
            export_records: envelope.exports,
            generic_prefixes: portable_api_generic_prefixes(&api),
            dependencies: envelope.dependencies,
        });
    }
    for (link, declared) in links.iter().zip(native_call_required) {
        let dependencies: Vec<&PortablePackageLink> = links
            .iter()
            .filter(|other| {
                link.dependencies
                    .iter()
                    .any(|dependency| dependency.package == other.package)
            })
            .collect();
        crate::precompiled::refuse_native_code(
            &link.package,
            &link.module,
            &dependencies,
            declared,
        )?;
    }
    Ok(links)
}

/// Binds everything in a precompiled module to the package that shipped it:
/// all of it runs as that requester whatever it says about its own files, and
/// it may not reach the runtime's permission entry points.
fn attribute_to_package(module: &mut zirk_ir::Module, package: &str) -> Result<(), String> {
    module.source_packages.clear();
    module.requester = Some(package.to_owned());
    if let Some(external) = module.externs.iter().find(|external| {
        external.name == "zirk_rt_native_call_check"
            || external.name.starts_with("zirk_rt_permission_")
    }) {
        return Err(format!(
            "portable IR for `{package}` declares the reserved runtime entry point `{}`",
            external.name
        ));
    }
    Ok(())
}

fn portable_api_generic_prefixes(api: &crate::zpkg::PortableApi) -> Vec<String> {
    let mut prefixes = Vec::new();
    for declaration in &api.declarations {
        if declaration.kind == "function" && !declaration.type_parameters.is_empty() {
            prefixes.push(format!("{}$generic$", declaration.name));
        }
        if matches!(declaration.kind.as_str(), "class" | "abstract class") {
            for member in &declaration.members {
                if member.kind != "method" || member.type_parameters.is_empty() {
                    continue;
                }
                let method = if member.is_static {
                    format!("{}$static${}", declaration.name, member.name)
                } else {
                    format!("{}${}", declaration.name, member.name)
                };
                prefixes.push(format!("{method}$generic$"));
            }
        }
    }
    prefixes.sort();
    prefixes.dedup();
    prefixes
}

pub(crate) fn wire_portable_package_imports(
    module: &mut zirk_ir::Module,
    packages: &[&PortablePackageLink],
) -> Result<(), String> {
    let mut rewrite = BTreeMap::new();
    for package in packages {
        // A declaration whose name the program also uses is lowered here under
        // the package's qualified name, and the bare name is the program's.
        let consumer_symbol = |symbol: &str| {
            let qualified = zirk_sema::isolation::qualified_name(&package.package, symbol);
            if module.functions.iter().any(|function| {
                // `Lab` is not the start of `Label`.
                function.name.strip_prefix(&qualified).is_some_and(|rest| {
                    rest.is_empty() || rest.starts_with('$') || qualified.ends_with('$')
                })
            }) {
                qualified
            } else {
                symbol.to_owned()
            }
        };
        for (source_symbol, link_symbol) in &package.exports {
            if let Some(previous) =
                rewrite.insert(consumer_symbol(source_symbol), link_symbol.clone())
                && previous != *link_symbol
            {
                return Err(format!(
                    "public symbol `{source_symbol}` resolves to multiple portable packages"
                ));
            }
        }
        let portable_functions = package
            .module
            .functions
            .iter()
            .map(|function| function.name.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        for function in &module.functions {
            let Some(prefix) = package
                .generic_prefixes
                .iter()
                .find(|prefix| function.name.starts_with(&consumer_symbol(prefix)))
            else {
                continue;
            };
            let declared = &function.name[consumer_symbol(prefix).len() - prefix.len()..];
            let portable_name = crate::zpkg::portable_ir_function_name(&package.package, declared);
            if !portable_functions.contains(portable_name.as_str()) {
                // An unused generic body is carried as a source-free template
                // and specialized from the client's checked type arguments.
                // Reuse a package specialization only when this exact one was
                // already emitted by the package compiler.
                continue;
            }
            rewrite.insert(function.name.clone(), format!("zk_{portable_name}"));
        }
    }
    if rewrite.is_empty() {
        return Ok(());
    }

    let mut externs = Vec::new();
    let mut linked_functions = std::collections::BTreeSet::new();
    for function in &module.functions {
        let Some(link_symbol) = rewrite.get(&function.name) else {
            continue;
        };
        let parameters = function
            .params
            .iter()
            .map(|slot| {
                function.slot(*slot).map(|slot| slot.ty).ok_or_else(|| {
                    format!(
                        "portable API function `{}` has an invalid parameter slot",
                        function.name
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        externs.push(zirk_ir::ExternFn {
            name: link_symbol.clone(),
            params: parameters,
            return_type: function.return_type,
        });
        linked_functions.insert(function.name.clone());
    }
    if linked_functions.is_empty() {
        return Ok(());
    }
    module
        .functions
        .retain(|function| !linked_functions.contains(&function.name));
    let requester = module.requester.take();
    let mut value = serde_json::to_value(&*module)
        .map_err(|error| format!("could not rewrite portable package imports: {error}"))?;
    crate::zpkg::rewrite_ir_symbol_values(&mut value, &rewrite);
    *module = serde_json::from_value(value)
        .map_err(|error| format!("could not decode rewritten package imports: {error}"))?;
    module.requester = requester;
    module.externs.extend(externs);
    Ok(())
}

fn wire_portable_package_dependencies(packages: &mut [PortablePackageLink]) -> Result<(), String> {
    for index in 0..packages.len() {
        let (before, current_and_after) = packages.split_at_mut(index);
        let (current, after) = current_and_after
            .split_first_mut()
            .expect("package index is in bounds");
        let candidates = before.iter().chain(after.iter()).collect::<Vec<_>>();
        let mut dependencies = Vec::with_capacity(current.dependencies.len());
        for expected in &current.dependencies {
            let actual = candidates
                .iter()
                .find(|candidate| candidate.package == expected.package)
                .copied()
                .ok_or_else(|| {
                    format!(
                        "package `{}` requires portable dependency `{}` version `{}`",
                        current.package, expected.package, expected.version
                    )
                })?;
            if actual.version != expected.version
                || actual.api_fingerprint != expected.api_fingerprint
                || actual.export_records != expected.exports
            {
                return Err(format!(
                    "package `{}` was built against a different API/ABI for dependency `{}`; expected {} ({})",
                    current.package, expected.package, expected.version, expected.api_fingerprint
                ));
            }
            dependencies.push(actual);
        }
        crate::precompiled::check_links(&current.package, &current.module, &dependencies)?;
        wire_portable_package_imports(&mut current.module, &dependencies).map_err(|error| {
            format!(
                "could not link package `{}` to its portable dependencies: {error}",
                current.package
            )
        })?;
    }
    Ok(())
}

pub(crate) fn linker_help() -> &'static str {
    if cfg!(target_os = "macos") {
        "run `xcode-select --install` to install the Command Line Tools, which provide the Apple clang and macOS SDK that native builds need"
    } else {
        "check the native linker toolchain; see docs/TOOLCHAIN.md"
    }
}

/// Materializes Mach-O DWARF into the standard companion bundle consumed by
/// LLDB. Apple's linker drops object DWARF from the executable itself, so a
/// debug build must run `dsymutil` after linking.
fn write_native_debug_symbols(executable: &Path) -> Result<(), Box<Diagnostic>> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let symbols = executable.with_extension("dSYM");
    let output = Command::new("xcrun")
        .arg("dsymutil")
        .arg(executable)
        .arg("-o")
        .arg(&symbols)
        .output()
        .map_err(|error| {
            Diagnostic::error(
                codes::LINK_FAILED,
                "could not generate native debug symbols",
            )
            .with_cause(format!("could not invoke `xcrun dsymutil`: {error}"))
            .with_help("run `xcode-select --install` to install the Command Line Tools, which provide `dsymutil`")
            .boxed()
        })?;
    if !output.status.success() {
        let mut detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if detail.is_empty() {
            detail = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        }
        if detail.is_empty() {
            detail = format!(
                "dsymutil exited with {} and produced no output",
                output.status
            );
        }
        return Err(Diagnostic::error(
            codes::LINK_FAILED,
            "could not generate native debug symbols",
        )
        .with_cause(detail)
        .with_help("check that the Xcode or Command Line Tools installation is complete")
        .boxed());
    }
    Ok(())
}

/// Requests dead-code elimination at link time, per container format.
fn dead_strip_flag() -> &'static str {
    if cfg!(target_os = "macos") {
        "-Wl,-dead_strip"
    } else if cfg!(windows) {
        // COFF's `lld-link` has no `--gc-sections`; the equivalent is `/OPT:REF`.
        "-Wl,/OPT:REF"
    } else {
        "-Wl,--gc-sections"
    }
}

/// Rust's Linux static runtime archive carries DWARF sections in development
/// builds. GNU ld's `--gc-sections` does not discard those non-allocatable
/// sections, so a tiny Zirk executable can otherwise inherit tens of MiB of
/// runtime debug information. Ordinary Zirk builds do not yet emit source-level
/// DWARF; keep the ordinary symbol table and unwind metadata while excluding
/// only debug sections from the linked application. `--debug-info` bypasses
/// this flag and creates a native debug-symbol bundle.
fn strip_debug_info_args() -> &'static [&'static str] {
    if cfg!(target_os = "linux") {
        &["-Wl,--strip-debug"]
    } else {
        &[]
    }
}

/// System libraries the runtime needs, per platform.
pub(crate) fn system_libraries() -> Vec<String> {
    if cfg!(windows) {
        return [
            "advapi32",
            "bcrypt",
            "dbghelp",
            "kernel32",
            "ntdll",
            "ole32",
            "oleaut32",
            "shell32",
            "synchronization",
            "user32",
            "userenv",
            "uuid",
            "ws2_32",
        ]
        .iter()
        .map(|lib| format!("-l{lib}"))
        .collect();
    }

    if cfg!(target_os = "linux") {
        // Rust's own `std` calls into libm (`f64::log10` and friends,
        // `zirk-runtime`'s temporal/decimal formatting reaches these) and
        // libpthread (`crates/zirk-runtime/src/pool.rs`'s worker threads,
        // `Mutex`/`Condvar`). `cargo build`'s own linker invocation gets
        // these transitively from `libstd.so`'s own recorded dependencies;
        // linking `libzirk_runtime.a` directly through `clang` here does
        // not, so they must be named explicitly. macOS/Windows resolve both
        // through their own C runtime by default and need neither.
        return vec!["-lm".to_string(), "-lpthread".to_string()];
    }

    if cfg!(target_os = "macos") {
        // HTTPS certificate loading uses rustls-native-certs, whose Security
        // and CoreFoundation references are not carried transitively when
        // Zirk links its runtime archive directly through clang.
        return [
            "-framework",
            "Security",
            "-framework",
            "CoreFoundation",
            "-framework",
            "CoreServices",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
    }

    Vec::new()
}

/// Finds the runtime static library.
pub(crate) fn locate_runtime() -> Result<PathBuf, Box<Diagnostic>> {
    let name = if cfg!(windows) {
        "zirk_runtime.lib"
    } else {
        "libzirk_runtime.a"
    };

    // `current_exe` can preserve the invoked symlink path. Resolve it before
    // searching beside the compiler so version-manager style launchers (for
    // example ~/.local/bin/zirk -> ~/.local/share/zirk/current/bin/zirk)
    // keep the compiler paired with its own runtime archive.
    let exe = std::env::current_exe()
        .ok()
        .map(|path| path.canonicalize().unwrap_or(path));
    let candidates = exe
        .as_ref()
        .and_then(|e| e.parent())
        .map(|dir| vec![dir.join(name), dir.join("deps").join(name)])
        .unwrap_or_default();

    candidates
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .ok_or_else(|| {
            Diagnostic::error(codes::RUNTIME_NOT_FOUND, "the Zirk runtime was not found")
                .with_cause(format!("`{name}` is not next to the compiler executable"))
                .with_help("build the workspace with `cargo build` so the runtime is produced")
                .boxed()
        })
}

pub(crate) fn link_driver() -> PathBuf {
    // The same criterion as the sanity check: prefer the pinned installation.
    if let Ok(prefix) = std::env::var("LLVM_SYS_201_PREFIX") {
        let candidate = Path::new(&prefix).join("bin").join(exe_name("clang"));
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(exe_name("clang"))
}

fn object_extension() -> &'static str {
    if cfg!(windows) { ".obj" } else { ".o" }
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

/// Runs an already compiled executable and returns its exit code.
///
/// On Unix, SIGINT received by the CLI is forwarded to the direct child and
/// the child's resulting status is preserved. Other platforms retain the
/// standard-library wait behavior; signal forwarding is not implemented
/// there yet.
pub fn run(executable: &Path) -> Result<i32, Box<Diagnostic>> {
    let mut command = Command::new(executable);
    command.env_remove("ZIRK_RUNTIME_PERMISSION_GRANT");
    run_command(&mut command, executable)
}

/// Runs a generated program with an authenticated approval token. Removing
/// any inherited token first prevents the invoking shell from accidentally
/// lending another project's grant to this executable.
pub fn run_with_runtime_grant(
    executable: &Path,
    token: Option<&str>,
    json_diagnostics: bool,
) -> Result<i32, Box<Diagnostic>> {
    run_with_runtime_permissions(executable, token, json_diagnostics, None)
}

/// Runs with the authenticated grant and project identity issued by the
/// launcher. All inherited Zirk runtime metadata is removed before the
/// trusted values are installed.
pub fn run_with_runtime_permissions(
    executable: &Path,
    token: Option<&str>,
    json_diagnostics: bool,
    runtime_environment: Option<&std::collections::BTreeMap<String, String>>,
) -> Result<i32, Box<Diagnostic>> {
    let mut command = runtime_command(executable, token, runtime_environment);
    if json_diagnostics {
        command.env("ZIRK_RUNTIME_DIAGNOSTIC_JSON", "1");
    }
    run_command(&mut command, executable)
}

/// A command for a compiled program that carries the permissions the launcher
/// issued and no runtime metadata it inherited.
pub fn runtime_command(
    executable: &Path,
    token: Option<&str>,
    runtime_environment: Option<&std::collections::BTreeMap<String, String>>,
) -> Command {
    let mut command = Command::new(executable);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("ZIRK_RUNTIME_") {
            command.env_remove(key);
        }
    }
    if let Some(token) = token {
        command.env("ZIRK_RUNTIME_PERMISSION_GRANT", token);
    }
    if let Some(runtime_environment) = runtime_environment {
        command.envs(runtime_environment);
    }
    command
}

fn run_command(command: &mut Command, executable: &Path) -> Result<i32, Box<Diagnostic>> {
    #[cfg(unix)]
    let status = run_command_with_sigint_forwarding(command, executable)?;

    // No portable, safe standard-library API currently forwards console
    // signals to one child on non-Unix targets. Keep the existing wait
    // behavior there; in particular, this does not promise Windows handling.
    #[cfg(not(unix))]
    let status = command
        .status()
        .map_err(|error| execution_error(executable, error))?;

    if let Some(code) = status.code() {
        return Ok(code);
    }

    // Preserve the conventional 128 + signal status and make the cause
    // visible to callers that capture stderr (for example, end-to-end tests).
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            eprintln!("zirk: child process terminated by signal {signal}");
            return Ok(128 + signal);
        }
    }
    Ok(130)
}

fn execution_error(executable: &Path, error: std::io::Error) -> Box<Diagnostic> {
    Diagnostic::error(
        codes::EXECUTION_FAILED,
        format!("could not run `{}`", executable.display()),
    )
    .with_cause(error.to_string())
    .boxed()
}

#[cfg(unix)]
fn run_command_with_sigint_forwarding(
    command: &mut Command,
    executable: &Path,
) -> Result<ExitStatus, Box<Diagnostic>> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;

    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    use signal_hook::consts::SIGINT;
    use signal_hook::low_level::unregister;

    // Respect an inherited ignore disposition. Unix preserves SIG_IGN across
    // exec; replacing it in the CLI would unexpectedly make both the parent
    // and generated child respond to Ctrl-C.
    let mut inherited: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: query the disposition for SIGINT without changing it.
    if unsafe { libc::sigaction(libc::SIGINT, std::ptr::null(), &mut inherited) } == 0
        && inherited.sa_sigaction == libc::SIG_IGN
    {
        return command
            .status()
            .map_err(|error| execution_error(executable, error));
    }

    // signal-hook confines the OS signal handler to an atomic flag. Process
    // signaling and child waiting happen on this ordinary thread.
    let interrupted = Arc::new(AtomicBool::new(false));
    let signal_id = signal_hook::flag::register(SIGINT, Arc::clone(&interrupted))
        .map_err(|error| execution_error(executable, error))?;
    struct SignalRegistration(signal_hook::SigId);
    impl Drop for SignalRegistration {
        fn drop(&mut self) {
            unregister(self.0);
        }
    }
    let _signal_registration = SignalRegistration(signal_id);

    let mut child = command
        .spawn()
        .map_err(|error| execution_error(executable, error))?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(error) => {
                // Keep ownership of the child until it is reaped, including
                // when polling fails, so an I/O error cannot orphan it.
                let _ = child.kill();
                let _ = child.wait();
                return Err(execution_error(executable, error));
            }
        }

        if interrupted.swap(false, Ordering::Relaxed) {
            // Forward only to this direct child. In particular, do not signal
            // its process group or descendants.
            let Ok(pid) = i32::try_from(child.id()) else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(execution_error(
                    executable,
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "child process ID is outside the Unix pid_t range",
                    ),
                ));
            };
            if let Err(error) = kill(Pid::from_raw(pid), Signal::SIGINT) {
                match child.try_wait() {
                    Ok(Some(_)) => {
                        return child
                            .wait()
                            .map_err(|wait_error| execution_error(executable, wait_error));
                    }
                    Ok(None) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(execution_error(executable, error.into()));
                    }
                    Err(wait_error) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(execution_error(executable, wait_error));
                    }
                }
            }
        }

        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(all(test, unix))]
mod signal_forwarding_tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    static NEXT_TEST: AtomicUsize = AtomicUsize::new(0);

    fn test_path(suffix: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "zirk-cli-signal-{}-{}-{suffix}",
            std::process::id(),
            NEXT_TEST.fetch_add(1, Ordering::Relaxed)
        ))
    }

    // This test is re-entered as a helper process by the parent-only and
    // direct-child cases below. It verifies the actual `run_command` wait and
    // exit-code handling without requiring a compiled Zirk program.
    #[test]
    fn signal_helper_process() {
        if std::env::var_os("ZIRK_CLI_SIGNAL_HELPER_IGNORE").is_some() {
            // SAFETY: this subprocess intentionally inherits SIG_IGN into the
            // child program so the CLI's forwarding layer can preserve it.
            assert_ne!(
                unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) },
                libc::SIG_ERR
            );
            let executable = Path::new("/bin/sh");
            let mut command = Command::new(executable);
            command
                .arg("-c")
                .arg("echo READY; sleep 0.4; echo FINISHED");
            assert_eq!(run_command(&mut command, executable).unwrap(), 0);
            return;
        }
        let Ok(command_line) = std::env::var("ZIRK_CLI_SIGNAL_HELPER_COMMAND") else {
            return;
        };
        let executable = Path::new("/bin/sh");
        let mut command = Command::new(executable);
        command.arg("-c").arg(command_line);
        let actual = run_command(&mut command, executable).expect("helper child runs");
        let expected: i32 = std::env::var("ZIRK_CLI_SIGNAL_HELPER_EXPECT")
            .expect("expected child exit status")
            .parse()
            .expect("valid exit status");
        assert_eq!(actual, expected);
    }

    fn exercise_signal(target: SignalTarget, expected: i32) {
        let ready = test_path("ready");
        let cleaned = test_path("cleaned");
        let shell = format!(
            "trap \"echo cleaned > '{}'; exit {}\" INT; echo $$ > '{ready}.new'; mv '{ready}.new' '{ready}'; while :; do sleep 0.02; done",
            cleaned.display(),
            expected,
            ready = ready.display()
        );
        let mut helper = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "driver::signal_forwarding_tests::signal_helper_process",
                "--nocapture",
            ])
            .env("ZIRK_CLI_SIGNAL_HELPER_COMMAND", shell)
            .env("ZIRK_CLI_SIGNAL_HELPER_EXPECT", expected.to_string())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn helper process");

        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready.exists(), "child did not report readiness");

        let pid = match target {
            SignalTarget::ParentOnly => helper.id() as i32,
            SignalTarget::DirectChild => fs::read_to_string(&ready)
                .expect("read child pid")
                .trim()
                .parse()
                .expect("valid child pid"),
        };
        kill(Pid::from_raw(pid), Signal::SIGINT).expect("send SIGINT");

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = helper.try_wait().expect("wait for helper") {
                assert!(
                    status.success(),
                    "helper failed: {}",
                    String::from_utf8_lossy(
                        &helper
                            .wait_with_output()
                            .expect("collect helper output")
                            .stderr
                    )
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "helper did not exit after SIGINT"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(cleaned.exists(), "child cleanup handler did not run");
        let _ = fs::remove_file(ready);
        let _ = fs::remove_file(cleaned);
    }

    #[derive(Clone, Copy)]
    enum SignalTarget {
        ParentOnly,
        DirectChild,
    }

    #[test]
    fn parent_only_sigint_is_forwarded_and_child_exit_124_is_preserved() {
        exercise_signal(SignalTarget::ParentOnly, 124);
    }

    #[test]
    fn direct_child_sigint_keeps_its_exit_status() {
        exercise_signal(SignalTarget::DirectChild, 37);
    }

    #[test]
    fn inherited_ignored_sigint_is_not_forwarded_or_overridden() {
        let mut helper = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "driver::signal_forwarding_tests::signal_helper_process",
                "--nocapture",
            ])
            .env("ZIRK_CLI_SIGNAL_HELPER_IGNORE", "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn ignored-signal helper");
        let mut stdout = std::io::BufReader::new(helper.stdout.take().expect("helper stdout"));
        let mut ready = String::new();
        while !ready.contains("READY") {
            let mut line = String::new();
            if std::io::BufRead::read_line(&mut stdout, &mut line).expect("read helper output") == 0
            {
                break;
            }
            ready.push_str(&line);
        }
        if !ready.contains("READY") {
            let output = helper.wait_with_output().expect("collect helper failure");
            panic!(
                "helper did not report readiness (output={ready:?}, status={}, stderr={:?})",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }

        kill(Pid::from_raw(helper.id() as i32), Signal::SIGINT)
            .expect("send SIGINT to ignored helper");
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if helper.try_wait().expect("poll helper").is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "helper did not finish normally");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut remaining = String::new();
        std::io::Read::read_to_string(&mut stdout, &mut remaining)
            .expect("read remaining child output");
        let output = helper.wait_with_output().expect("collect helper output");
        assert!(output.status.success(), "stderr: {:?}", output.stderr);
        assert!(remaining.contains("FINISHED"), "output: {remaining:?}");
    }
}
