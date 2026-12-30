//! Explicit, isolated execution of locked package build generators.
//!
//! Generator functions run through the same fail-closed interpreter profile
//! used for deterministic compile-time code. This module reads declared input
//! snapshots in the host, passes bytes and canonical configuration to a
//! verified package function, and validates returned output paths before any
//! caller stages files.

use crate::project::{
    GeneratorConfigValue, GeneratorResourceBudget, ProjectError, ValidatedGeneratorDeclaration,
};
use crate::zpkg::{PortableIrEnvelope, portable_ir_function_name};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use zirk_interpreter::{
    CompileTimeExecutor, CompileTimeInput, CompileTimeLimits, ExecutionResult, InterpreterLimits,
    Value,
};
use zirk_ir::{IntWidth, IrType, Module};

const GENERATOR_OUTPUT_SCHEMA_VERSION: u16 = 1;
const GENERATOR_MAX_HEAP_BYTES: usize = 64 * 1024 * 1024;
const GENERATOR_MAX_CALL_DEPTH: u32 = 64;
static NEXT_GENERATOR_STAGE: AtomicU64 = AtomicU64::new(0);

/// Runs only explicitly declared generators from the exact lockfile and
/// publishes the complete set of generated roots as one rollback-capable batch.
pub fn run_project_generators(root: &Path, check: bool) -> Result<Vec<String>, ProjectError> {
    let root = root
        .canonicalize()
        .map_err(|error| ProjectError(format!("could not resolve project root: {error}")))?;
    let manifest = crate::project::read_manifest(&root.join(".zkinit"))?;
    let lock = crate::project::read_lockfile(&root.join("zirk.lock"))?;
    crate::project::validate_lockfile(&root, &manifest, Some(&lock))?;
    let declarations = crate::project::validate_generators(&manifest, &lock, &root)?;
    let mut runs = Vec::with_capacity(declarations.len());
    for (id, generator) in declarations {
        let dependency = manifest
            .dependencies
            .get(&generator.declaration.package)
            .ok_or_else(|| {
                ProjectError(format!(
                    "generator `{id}` package is not a direct locked dependency"
                ))
            })?;
        let locked = lock
            .packages
            .get(&generator.declaration.package)
            .expect("validated lock entry");
        let package_root = crate::project::resolved_dependency_root(&root, dependency, locked)
            .ok_or_else(|| {
                ProjectError(format!(
                    "generator `{id}` has no resolved locked package root"
                ))
            })?;
        let run = if crate::project::is_artifact_dependency(&dependency.source) {
            execute_locked_generator(&generator, &package_root)?
        } else {
            let built = build_source_generator(&root, &package_root)?;
            execute_portable_generator(&generator, built)?
        };
        runs.push((generator, run));
    }
    if check {
        let mut messages = Vec::new();
        for (generator, run) in &runs {
            verify_generated_root(generator, run)?;
            messages.push(format!("{}: up to date ({})", run.id, run.fingerprint));
        }
        return Ok(messages);
    }
    publish_generated_roots(&runs)?;
    Ok(runs
        .iter()
        .map(|(_, run)| {
            format!(
                "{}: generated {} file(s) ({})",
                run.id,
                run.files.len(),
                run.fingerprint
            )
        })
        .collect())
}

/// Compiles a generator package that is a source dependency, and returns its
/// portable IR.
fn build_source_generator(root: &Path, package_root: &Path) -> Result<Vec<u8>, ProjectError> {
    let id = NEXT_GENERATOR_STAGE.fetch_add(1, Ordering::Relaxed);
    let output = root.join(format!(
        ".zirk/generator-build-{}-{id}.zpkg",
        std::process::id()
    ));
    std::fs::create_dir_all(root.join(".zirk"))
        .map_err(|error| ProjectError(format!("could not create the build directory: {error}")))?;
    let built = crate::zpkg::create_from_project(package_root, &output);
    let _ = std::fs::remove_file(&output);
    built?
        .entries
        .remove("portable.ir.json")
        .ok_or_else(|| ProjectError("built generator package has no portable IR".into()))
}

/// Returns verified generated Zirk sources without executing their generator.
/// Normal build/check/run may consume only a published output set whose
/// fingerprint still matches the declared inputs, config, and locked package.
pub(crate) fn generated_zirk_sources(
    root: &Path,
    manifest: &crate::project::ProjectManifest,
    lock: &crate::project::Lockfile,
) -> Result<Vec<PathBuf>, ProjectError> {
    let declarations = crate::project::validate_generators(manifest, lock, root)?;
    let mut sources = Vec::new();
    for (id, generator) in declarations {
        if !generator.output_root.exists() {
            continue;
        }
        let inputs = read_declared_inputs(&generator)?;
        let config = canonical_config_json(&generator.declaration.config)?;
        let fingerprint = generator_fingerprint(&generator, &inputs, &config);
        let canonical_output = generator.output_root.canonicalize().map_err(|error| {
            ProjectError(format!(
                "generator `{id}` output root cannot be resolved: {error}"
            ))
        })?;
        let marker_path = generator.output_root.join(".zirk-generator.json");
        let canonical_marker = marker_path.canonicalize().map_err(|error| {
            ProjectError(format!(
                "generator `{id}` output is not a published artifact; run `zirk generate`: {error}"
            ))
        })?;
        if !canonical_marker.starts_with(&canonical_output) || !canonical_marker.is_file() {
            return Err(ProjectError(format!(
                "generator `{id}` output marker escapes its declared output root"
            )));
        }
        let marker_size = canonical_marker
            .metadata()
            .map_err(|error| {
                ProjectError(format!(
                    "could not inspect generator `{id}` marker: {error}"
                ))
            })?
            .len();
        let maximum_marker_size = generator
            .declaration
            .budget
            .max_output_bytes
            .saturating_add(generator.declaration.budget.max_files.saturating_mul(4096))
            .saturating_add(2048);
        if marker_size > maximum_marker_size {
            return Err(ProjectError(format!(
                "generator `{id}` output marker exceeds its bounded artifact size"
            )));
        }
        let marker_bytes = std::fs::read(&canonical_marker).map_err(|error| {
            ProjectError(format!(
                "generator `{id}` output is not a published artifact; run `zirk generate`: {error}"
            ))
        })?;
        let marker: PublishedGeneratorMarker =
            serde_json::from_slice(&marker_bytes).map_err(|error| {
                ProjectError(format!(
                    "generator `{id}` output marker is invalid: {error}"
                ))
            })?;
        if marker.schema_version != GENERATOR_OUTPUT_SCHEMA_VERSION
            || marker.id != id
            || marker.fingerprint != fingerprint
        {
            return Err(ProjectError(format!(
                "generator `{id}` output is stale; run `zirk generate`"
            )));
        }
        if marker.files.len() as u64 > generator.declaration.budget.max_files {
            return Err(ProjectError(format!(
                "generator `{id}` output marker exceeds max_files"
            )));
        }
        let mut expected = BTreeSet::new();
        for file in &marker.files {
            let relative = file.path.as_str();
            validate_relative_output_path(&id, relative)?;
            let digest = file.sha256.as_str();
            let path = generator.output_root.join(relative);
            let canonical_path = path.canonicalize().map_err(|error| {
                ProjectError(format!(
                    "generator `{id}` output `{relative}` is missing: {error}"
                ))
            })?;
            if !canonical_path.starts_with(&canonical_output) || !canonical_path.is_file() {
                return Err(ProjectError(format!(
                    "generator `{id}` output `{relative}` escapes its declared output root"
                )));
            }
            let bytes = std::fs::read(&canonical_path).map_err(|error| {
                ProjectError(format!(
                    "could not read generator `{id}` output `{relative}`: {error}"
                ))
            })?;
            if content_sha256(&bytes) != digest {
                return Err(ProjectError(format!(
                    "generator `{id}` output `{relative}` failed its integrity check"
                )));
            }
            if !expected.insert(relative.replace('\\', "/")) {
                return Err(ProjectError(format!(
                    "generator `{id}` output marker contains a duplicate path"
                )));
            }
            if path.extension().is_some_and(|extension| extension == "zrk") {
                sources.push(path);
            }
        }
        let mut actual = BTreeSet::new();
        collect_generated_paths(&generator.output_root, &generator.output_root, &mut actual)?;
        if actual != expected {
            return Err(ProjectError(format!(
                "generator `{id}` output root contains missing or undeclared files"
            )));
        }
    }
    sources.sort();
    Ok(sources)
}

fn verify_generated_root(
    generator: &ValidatedGeneratorDeclaration,
    run: &GeneratorRun,
) -> Result<(), ProjectError> {
    let marker = generator.output_root.join(".zirk-generator.json");
    let marker_value = serde_json::json!({"schema_version": 1, "id": run.id, "fingerprint": run.fingerprint, "files": run.files.iter().map(|file| serde_json::json!({"path": file.path, "sha256": file.sha256})).collect::<Vec<_>>()});
    if std::fs::read_to_string(&marker).ok().as_deref()
        != serde_json::to_string(&marker_value).ok().as_deref()
    {
        return Err(ProjectError(format!(
            "generator `{}` output is stale; run `zirk generate`",
            run.id
        )));
    }
    for file in &run.files {
        let path = generator.output_root.join(&file.path);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(file.content.as_str())
            || content_sha256(file.content.as_bytes()) != file.sha256
        {
            return Err(ProjectError(format!(
                "generator `{}` output `{}` is stale",
                run.id,
                file.path.display()
            )));
        }
    }
    let mut actual = BTreeSet::new();
    collect_generated_paths(&generator.output_root, &generator.output_root, &mut actual)?;
    let expected = run
        .files
        .iter()
        .map(|file| file.path.to_string_lossy().replace('\\', "/"))
        .collect::<BTreeSet<_>>();
    if actual != expected {
        return Err(ProjectError(format!(
            "generator `{}` output root contains missing or undeclared files",
            run.id
        )));
    }
    Ok(())
}

fn collect_generated_paths(
    root: &Path,
    directory: &Path,
    paths: &mut BTreeSet<String>,
) -> Result<(), ProjectError> {
    for entry in std::fs::read_dir(directory)
        .map_err(|error| ProjectError(format!("could not inspect generated output: {error}")))?
    {
        let entry = entry.map_err(|error| {
            ProjectError(format!("could not inspect generated output: {error}"))
        })?;
        let file_type = entry.file_type().map_err(|error| {
            ProjectError(format!("could not inspect generated output type: {error}"))
        })?;
        if file_type.is_symlink() {
            return Err(ProjectError(
                "generated output contains an unexpected symbolic link".into(),
            ));
        }
        if file_type.is_dir() {
            collect_generated_paths(root, &entry.path(), paths)?;
        } else if entry.file_name() != ".zirk-generator.json" {
            let relative = entry
                .path()
                .strip_prefix(root)
                .map_err(|_| ProjectError("generated output escaped its declared root".into()))?
                .to_string_lossy()
                .replace('\\', "/");
            paths.insert(relative);
        }
    }
    Ok(())
}

fn content_sha256(content: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content);
    format!("sha256:{:x}", hasher.finalize())
}

/// Publishing replaces the whole output directory, so an existing one must be
/// empty or come from an earlier run.
fn require_replaceable_output(id: &str, output_root: &Path) -> Result<(), ProjectError> {
    let inspect = |error: std::io::Error| {
        ProjectError(format!(
            "could not inspect generator `{id}` output: {error}"
        ))
    };
    let mut entries = match std::fs::read_dir(output_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(inspect(error)),
    };
    let published = std::fs::symlink_metadata(output_root.join(".zirk-generator.json"))
        .is_ok_and(|marker| marker.is_file());
    if published || entries.next().transpose().map_err(inspect)?.is_none() {
        return Ok(());
    }
    Err(ProjectError(format!(
        "generator `{id}` output `{}` holds files that `zirk generate` did not publish; move them or choose another output directory",
        output_root.display()
    )))
}

fn publish_generated_roots(
    runs: &[(ValidatedGeneratorDeclaration, GeneratorRun)],
) -> Result<(), ProjectError> {
    for (generator, run) in runs {
        require_replaceable_output(&run.id, &generator.output_root)?;
    }
    let mut stages = Vec::new();
    for (generator, run) in runs {
        let parent = generator
            .output_root
            .parent()
            .ok_or_else(|| ProjectError("generated output root has no parent".into()))?;
        std::fs::create_dir_all(parent).map_err(|error| {
            ProjectError(format!("could not create generated output parent: {error}"))
        })?;
        let id = NEXT_GENERATOR_STAGE.fetch_add(1, Ordering::Relaxed);
        let stage = parent.join(format!(".zirk-stage-{}-{id}", std::process::id()));
        std::fs::create_dir(&stage).map_err(|error| {
            ProjectError(format!(
                "could not create generated staging directory: {error}"
            ))
        })?;
        let write_result = (|| {
            for file in &run.files {
                let destination = stage.join(&file.path);
                if let Some(parent) = destination.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(destination, &file.content)?;
            }
            let marker = serde_json::json!({"schema_version": 1, "id": run.id, "fingerprint": run.fingerprint, "files": run.files.iter().map(|file| serde_json::json!({"path": file.path, "sha256": file.sha256})).collect::<Vec<_>>()});
            std::fs::write(
                stage.join(".zirk-generator.json"),
                serde_json::to_vec(&marker).map_err(std::io::Error::other)?,
            )
        })();
        if let Err(error) = write_result {
            let _ = std::fs::remove_dir_all(&stage);
            for (_, staged, _) in stages {
                let _ = std::fs::remove_dir_all(staged);
            }
            return Err(ProjectError(format!(
                "could not stage generator `{}` outputs: {error}",
                run.id
            )));
        }
        stages.push((
            generator.output_root.clone(),
            stage,
            generator
                .output_root
                .with_extension(format!("zirk-backup-{}-{id}", std::process::id())),
        ));
    }
    let mut published = Vec::new();
    for (target, stage, backup) in &stages {
        let had_target = target.exists();
        if had_target && let Err(error) = std::fs::rename(target, backup) {
            rollback_generator_batch(&published);
            for (_, staged, _) in &stages {
                let _ = std::fs::remove_dir_all(staged);
            }
            return Err(ProjectError(format!(
                "could not preserve prior generated output: {error}"
            )));
        }
        if let Err(error) = std::fs::rename(stage, target) {
            if had_target {
                let _ = std::fs::rename(backup, target);
            }
            rollback_generator_batch(&published);
            for (_, staged, _) in &stages {
                let _ = std::fs::remove_dir_all(staged);
            }
            return Err(ProjectError(format!(
                "could not publish staged generated output: {error}"
            )));
        }
        published.push((target.clone(), backup.clone(), had_target));
    }
    for (_, backup, had_target) in published {
        if had_target {
            let _ = std::fs::remove_dir_all(backup);
        }
    }
    Ok(())
}

fn rollback_generator_batch(published: &[(PathBuf, PathBuf, bool)]) {
    for (target, backup, had_target) in published.iter().rev() {
        let _ = std::fs::remove_dir_all(target);
        if *had_target {
            let _ = std::fs::rename(backup, target);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedFile {
    pub path: PathBuf,
    pub content: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratorRun {
    pub id: String,
    pub package: String,
    pub version: String,
    pub fingerprint: String,
    pub files: Vec<GeneratedFile>,
    pub steps_limit: u64,
    pub memory_limit_bytes: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GeneratorOutputBundle {
    schema_version: u16,
    files: Vec<GeneratorOutputFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GeneratorOutputFile {
    path: String,
    content: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishedGeneratorMarker {
    schema_version: u16,
    id: String,
    fingerprint: String,
    files: Vec<PublishedGeneratorFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishedGeneratorFile {
    path: String,
    sha256: String,
}

/// Runs a generator from a package materialized from its verified `.zpkg`.
pub fn execute_locked_generator(
    generator: &ValidatedGeneratorDeclaration,
    package_root: &Path,
) -> Result<GeneratorRun, ProjectError> {
    let package_root = package_root.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve generator package `{}`: {error}",
            package_root.display()
        ))
    })?;
    let ir_path = package_root.join(".zirk/portable.ir.json");
    let ir_bytes = std::fs::read(&ir_path).map_err(|error| {
        ProjectError(format!(
            "generator package `{}` has no readable verified portable IR: {error}",
            generator.declaration.package
        ))
    })?;
    execute_portable_generator(generator, ir_bytes)
}

/// Verifies portable IR and runs the manifest-bound `generate_<id>` export over
/// immutable input snapshots.
fn execute_portable_generator(
    generator: &ValidatedGeneratorDeclaration,
    ir_bytes: Vec<u8>,
) -> Result<GeneratorRun, ProjectError> {
    if ir_bytes.len() > crate::zpkg::MAX_ENTRY_BYTES {
        return Err(ProjectError(format!(
            "generator package `{}` portable IR exceeds the package entry limit",
            generator.declaration.package
        )));
    }
    let envelope: PortableIrEnvelope = serde_json::from_slice(&ir_bytes).map_err(|error| {
        ProjectError(format!(
            "generator package `{}` portable IR is invalid: {error}",
            generator.declaration.package
        ))
    })?;
    if envelope.schema_version != zirk_package_core::PORTABLE_IR_SCHEMA_VERSION
        || envelope.package != generator.declaration.package
        || envelope.version != generator.declaration.version
        || envelope.package != generator.locked_package.name
        || envelope.version != generator.locked_package.version
    {
        return Err(ProjectError(format!(
            "generator `{}` portable IR identity does not match its exact locked package",
            generator.declaration.id
        )));
    }
    zirk_ir::verify(&envelope.module).map_err(|errors| {
        ProjectError(format!(
            "generator `{}` portable IR failed verification: {}",
            generator.declaration.id,
            errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        ))
    })?;

    let package_function = generator_function_name(&generator.declaration.id)?;
    let entry = portable_ir_function_name(&generator.declaration.package, &package_function);
    if !envelope
        .exports
        .iter()
        .any(|export| export.ir_symbol == entry)
    {
        return Err(ProjectError(format!(
            "locked generator package `{}` does not export `{package_function}`",
            generator.declaration.package
        )));
    }
    validate_generator_signature(&envelope.module, &entry)?;

    let input_snapshots = read_declared_inputs(generator)?;
    let config_json = canonical_config_json(&generator.declaration.config)?;
    let limits = generator_compile_time_limits(generator.declaration.budget);
    let executor =
        CompileTimeExecutor::new(envelope.module, entry.clone(), limits).map_err(|failures| {
            ProjectError(format!(
                "generator `{}` failed isolated compile-time preflight: {}",
                generator.declaration.id,
                failures
                    .iter()
                    .map(|failure| format!("{}: {}", failure.code, failure.message))
                    .collect::<Vec<_>>()
                    .join("; ")
            ))
        })?;
    let inputs = input_snapshots
        .iter()
        .map(|bytes| {
            CompileTimeInput::Sequence(
                bytes
                    .iter()
                    .map(|byte| {
                        CompileTimeInput::Value(
                            Value::integer(i128::from(*byte), IntWidth::U8)
                                .expect("u8 always fits the compile-time integer width"),
                        )
                    })
                    .collect(),
            )
        })
        .collect();
    let execution = executor.execute_inputs_with_intrinsics(vec![
        CompileTimeInput::Sequence(inputs),
        CompileTimeInput::String(config_json.clone()),
    ]);
    let output_json = match (&execution.result, execution.detached_result) {
        (ExecutionResult::Completed { value: Some(_) }, Some(CompileTimeInput::String(value))) => {
            value
        }
        (ExecutionResult::Completed { .. }, _) => {
            return Err(ProjectError(format!(
                "generator `{}` must return a UTF-8 JSON string",
                generator.declaration.id
            )));
        }
        (result, _) => {
            return Err(ProjectError(format!(
                "generator `{}` failed during isolated execution: {result:?}",
                generator.declaration.id
            )));
        }
    };
    let files = parse_output_bundle(
        &generator.declaration.id,
        &output_json,
        generator.declaration.budget,
    )?;
    let fingerprint = generator_fingerprint(generator, &input_snapshots, &config_json);
    Ok(GeneratorRun {
        id: generator.declaration.id.clone(),
        package: generator.declaration.package.clone(),
        version: generator.declaration.version.clone(),
        fingerprint,
        files,
        steps_limit: limits.fuel,
        memory_limit_bytes: limits.allocations_bytes,
    })
}

fn generator_function_name(id: &str) -> Result<String, ProjectError> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(ProjectError(format!(
            "generator id `{id}` cannot be mapped to a public package function"
        )));
    }
    Ok(format!("generate_{}", id.replace('-', "_")))
}

fn validate_generator_signature(module: &Module, entry: &str) -> Result<(), ProjectError> {
    let function = module
        .functions
        .iter()
        .find(|function| function.name == entry)
        .ok_or_else(|| {
            ProjectError(format!(
                "generator export `{entry}` is missing from portable IR"
            ))
        })?;
    if function.params.len() != 2 || function.return_type != IrType::String {
        return Err(ProjectError(format!(
            "generator `{entry}` must have signature `(List<Array<UInt8>>, String): String`"
        )));
    }
    let input_type = function
        .slot(function.params[0])
        .map(|slot| slot.ty)
        .ok_or_else(|| {
            ProjectError(format!(
                "generator `{entry}` has an invalid first parameter"
            ))
        })?;
    let config_type = function
        .slot(function.params[1])
        .map(|slot| slot.ty)
        .ok_or_else(|| {
            ProjectError(format!(
                "generator `{entry}` has an invalid second parameter"
            ))
        })?;
    let IrType::List(list_id) = input_type else {
        return Err(ProjectError(format!(
            "generator `{entry}` first parameter must be `List<Array<UInt8>>`"
        )));
    };
    let Some(IrType::Array(array_id)) = module.list_types.get(list_id as usize) else {
        return Err(ProjectError(format!(
            "generator `{entry}` first parameter must be `List<Array<UInt8>>`"
        )));
    };
    if module.array_types.get(*array_id as usize) != Some(&IrType::Int(IntWidth::U8))
        || config_type != IrType::String
    {
        return Err(ProjectError(format!(
            "generator `{entry}` must have signature `(List<Array<UInt8>>, String): String`"
        )));
    }
    Ok(())
}

fn read_declared_inputs(
    generator: &ValidatedGeneratorDeclaration,
) -> Result<Vec<Vec<u8>>, ProjectError> {
    let mut bytes_total = 0u64;
    let mut snapshots = Vec::with_capacity(generator.inputs.len());
    for (declared, path) in generator.declaration.inputs.iter().zip(&generator.inputs) {
        let bytes = std::fs::read(path).map_err(|error| {
            ProjectError(format!(
                "generator `{}` could not read declared input `{}`: {error}",
                generator.declaration.id,
                declared.display()
            ))
        })?;
        bytes_total = bytes_total
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| ProjectError("generator input byte count overflowed".into()))?;
        if bytes_total > generator.declaration.budget.max_input_bytes {
            return Err(ProjectError(format!(
                "generator `{}` declared inputs exceed max_input_bytes",
                generator.declaration.id
            )));
        }
        snapshots.push(bytes);
    }
    Ok(snapshots)
}

fn canonical_config_json(
    config: &std::collections::BTreeMap<String, GeneratorConfigValue>,
) -> Result<String, ProjectError> {
    let mut values = serde_json::Map::new();
    for (key, value) in config {
        values.insert(key.clone(), config_json_value(value));
    }
    serde_json::to_string(&serde_json::Value::Object(values))
        .map_err(|error| ProjectError(format!("could not encode generator config: {error}")))
}

fn config_json_value(value: &GeneratorConfigValue) -> serde_json::Value {
    match value {
        GeneratorConfigValue::String(value) => serde_json::Value::String(value.clone()),
        GeneratorConfigValue::Integer(value) => serde_json::Value::Number((*value).into()),
        GeneratorConfigValue::Boolean(value) => serde_json::Value::Bool(*value),
        GeneratorConfigValue::Array(values) => {
            serde_json::Value::Array(values.iter().map(config_json_value).collect())
        }
    }
}

fn generator_compile_time_limits(budget: GeneratorResourceBudget) -> CompileTimeLimits {
    CompileTimeLimits {
        fuel: budget.max_steps.min(InterpreterLimits::MAX_INSTRUCTIONS),
        allocations_bytes: GENERATOR_MAX_HEAP_BYTES,
        call_depth: GENERATOR_MAX_CALL_DEPTH,
        builder_operations: 1,
    }
}

fn parse_output_bundle(
    id: &str,
    output_json: &str,
    budget: GeneratorResourceBudget,
) -> Result<Vec<GeneratedFile>, ProjectError> {
    let bundle: GeneratorOutputBundle = serde_json::from_str(output_json).map_err(|error| {
        ProjectError(format!(
            "generator `{id}` returned invalid output JSON: {error}"
        ))
    })?;
    if bundle.schema_version != GENERATOR_OUTPUT_SCHEMA_VERSION {
        return Err(ProjectError(format!(
            "generator `{id}` returned unsupported output schema version {}",
            bundle.schema_version
        )));
    }
    if bundle.files.len() as u64 > budget.max_files {
        return Err(ProjectError(format!(
            "generator `{id}` returned more than max_files {}",
            budget.max_files
        )));
    }
    let mut seen = BTreeSet::new();
    let mut total_bytes = 0u64;
    let mut files = Vec::with_capacity(bundle.files.len());
    for file in bundle.files {
        validate_relative_output_path(id, &file.path)?;
        let path = PathBuf::from(&file.path);
        let key = path.to_string_lossy().replace('\\', "/");
        if !seen.insert(key) {
            return Err(ProjectError(format!(
                "generator `{id}` returned duplicate output path `{}`",
                file.path
            )));
        }
        total_bytes = total_bytes
            .checked_add(file.content.len() as u64)
            .ok_or_else(|| ProjectError(format!("generator `{id}` output size overflowed")))?;
        if total_bytes > budget.max_output_bytes {
            return Err(ProjectError(format!(
                "generator `{id}` output exceeds max_output_bytes {}",
                budget.max_output_bytes
            )));
        }
        let sha256 = content_sha256(file.content.as_bytes());
        files.push(GeneratedFile {
            path,
            content: file.content,
            sha256,
        });
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(files)
}

fn validate_relative_output_path(id: &str, value: &str) -> Result<(), ProjectError> {
    if value.is_empty()
        || value.starts_with('/')
        || value.contains('\\')
        || value.contains(':')
        || Path::new(value).is_absolute()
        || Path::new(value)
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(ProjectError(format!(
            "generator `{id}` returned unsafe output path `{value}`"
        )));
    }
    Ok(())
}

fn generator_fingerprint(
    generator: &ValidatedGeneratorDeclaration,
    inputs: &[Vec<u8>],
    config_json: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"zirk-framework-generator-v1\0");
    hasher.update(env!("CARGO_PKG_VERSION").as_bytes());
    hasher.update([0]);
    hasher.update(generator.declaration.id.as_bytes());
    hasher.update([0]);
    hasher.update(generator.locked_package.name.as_bytes());
    hasher.update([0]);
    hasher.update(generator.locked_package.version.as_bytes());
    hasher.update([0]);
    hasher.update(generator.locked_package.hash.as_bytes());
    for input in inputs {
        hasher.update((input.len() as u64).to_be_bytes());
        hasher.update(input);
    }
    hasher.update((config_json.len() as u64).to_be_bytes());
    hasher.update(config_json.as_bytes());
    format!("sha256:{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zpkg::{PortableIrEnvelope, PortableIrExport};
    use std::sync::atomic::{AtomicU64, Ordering};
    use zirk_diagnostics::{FileId, Span};
    use zirk_ir::{
        Block, BlockId, Function, InstKind, Instruction, Operand, Slot, SlotId, StringId,
        Terminator, ValueId,
    };

    static NEXT_PACKAGE: AtomicU64 = AtomicU64::new(0);

    fn executable_generator_package(root: &Path) {
        let function_name = portable_ir_function_name("acme/codegen", "generate_component");
        let span = Span {
            file: FileId(0),
            start: 0,
            end: 0,
        };
        let module = Module {
            functions: vec![Function {
                name: function_name.clone(),
                params: vec![SlotId(0), SlotId(1)],
                return_type: IrType::String,
                slots: vec![
                    Slot { name: "inputs".into(), ty: IrType::List(0), span },
                    Slot { name: "config".into(), ty: IrType::String, span },
                ],
                entry: BlockId(0),
                span,
                gc_roots: vec![SlotId(0), SlotId(1)],
                blocks: vec![Block {
                    id: BlockId(0),
                    instructions: vec![Instruction {
                        result: Some(ValueId(0)),
                        kind: InstKind::ConstString(StringId(0)),
                        ty: IrType::String,
                        span,
                    }],
                    terminator: Some(Terminator::Return(Some(Operand(ValueId(0))))),
                }],
            }],
            strings: vec![r#"{"schema_version":1,"files":[{"path":"generated/view.zrk","content":"component View {}"}]}"#.into()],
            list_types: vec![IrType::Array(0)],
            array_types: vec![IrType::Int(IntWidth::U8)],
            ..Module::default()
        };
        let envelope = PortableIrEnvelope {
            schema_version: zirk_package_core::PORTABLE_IR_SCHEMA_VERSION,
            package: "acme/codegen".into(),
            version: "1.2.3".into(),
            module,
            generic_source_files: vec![],
            generic_templates: vec![],
            exports: vec![PortableIrExport {
                api_symbol: "generate_component".into(),
                ir_symbol: function_name,
                abi_fingerprint: "sha256:test".into(),
            }],
            dependencies: vec![],
            source_fingerprint: None,
            built_against: None,
        };
        let ir_directory = root.join(".zirk");
        std::fs::create_dir_all(&ir_directory).unwrap();
        std::fs::write(
            ir_directory.join("portable.ir.json"),
            serde_json::to_vec(&envelope).unwrap(),
        )
        .unwrap();
    }

    fn temporary_directory() -> PathBuf {
        let id = NEXT_PACKAGE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "zirk-generator-package-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn executes_only_the_locked_package_export_and_returns_validated_files() {
        let package_root = temporary_directory();
        executable_generator_package(&package_root);
        let generator = ValidatedGeneratorDeclaration {
            declaration: crate::project::GeneratorDeclaration {
                id: "component".into(),
                package: "acme/codegen".into(),
                version: "1.2.3".into(),
                inputs: vec![],
                output_root: PathBuf::from("generated"),
                budget: GeneratorResourceBudget {
                    max_steps: 100,
                    max_input_bytes: 0,
                    max_output_bytes: 1024,
                    max_files: 2,
                },
                config: Default::default(),
            },
            locked_package: crate::project::LockedPackage {
                name: "acme/codegen".into(),
                version: "1.2.3".into(),
                source: "registry".into(),
                locator: "registry://acme/codegen@1.2.3".into(),
                revision: None,
                registry_identity: None,
                signing_key_id: None,
                hash: "sha256:package".into(),
                package_root: package_root.display().to_string(),
            },
            inputs: vec![],
            output_root: PathBuf::from("generated"),
        };

        let run = execute_locked_generator(&generator, &package_root).unwrap();
        assert_eq!(run.files.len(), 1);
        assert_eq!(run.files[0].path, PathBuf::from("generated/view.zrk"));
        assert_eq!(run.files[0].content, "component View {}");
        assert!(run.fingerprint.starts_with("sha256:"));
        let identical = execute_locked_generator(&generator, &package_root).unwrap();
        assert_eq!(run.fingerprint, identical.fingerprint);
        assert_eq!(run.files, identical.files);
        let _ = std::fs::remove_dir_all(package_root);
    }

    #[test]
    fn output_bundle_rejects_paths_and_duplicate_files_before_publication() {
        let budget = GeneratorResourceBudget {
            max_steps: 100,
            max_input_bytes: 100,
            max_output_bytes: 100,
            max_files: 3,
        };
        for path in [
            "/outside.zrk",
            "../outside.zrk",
            "nested/../../outside.zrk",
            "C:\\outside.zrk",
        ] {
            let json =
                format!(r#"{{"schema_version":1,"files":[{{"path":"{path}","content":"x"}}]}}"#);
            assert!(
                parse_output_bundle("component", &json, budget).is_err(),
                "{path}"
            );
        }
        let duplicate = r#"{"schema_version":1,"files":[{"path":"a.zrk","content":"1"},{"path":"a.zrk","content":"2"}]}"#;
        assert!(parse_output_bundle("component", duplicate, budget).is_err());
    }

    #[test]
    fn output_bundle_enforces_schema_file_count_and_byte_budget() {
        let budget = GeneratorResourceBudget {
            max_steps: 100,
            max_input_bytes: 100,
            max_output_bytes: 2,
            max_files: 1,
        };
        let ok = r#"{"schema_version":1,"files":[{"path":"nested/a.zrk","content":"ok"}]}"#;
        assert_eq!(parse_output_bundle("demo", ok, budget).unwrap().len(), 1);
        let oversized = r#"{"schema_version":1,"files":[{"path":"a.zrk","content":"too long"}]}"#;
        assert!(parse_output_bundle("demo", oversized, budget).is_err());
        let too_many = r#"{"schema_version":1,"files":[{"path":"a.zrk","content":"1"},{"path":"b.zrk","content":"2"}]}"#;
        assert!(parse_output_bundle("demo", too_many, budget).is_err());
        let unknown = r#"{"schema_version":2,"files":[],"extra":true}"#;
        assert!(parse_output_bundle("demo", unknown, budget).is_err());
    }

    #[test]
    fn generator_ids_map_to_stable_public_function_names() {
        assert_eq!(
            generator_function_name("component-view"),
            Ok("generate_component_view".into())
        );
        assert!(generator_function_name("../escape").is_err());
    }

    #[test]
    fn publishes_staged_output_as_a_complete_replacement() {
        let root = temporary_directory();
        let output_root = root.join("generated");
        std::fs::create_dir_all(&output_root).unwrap();
        std::fs::write(output_root.join("stale.zrk"), "old").unwrap();
        let generator = ValidatedGeneratorDeclaration {
            declaration: crate::project::GeneratorDeclaration {
                id: "component".into(),
                package: "acme/codegen".into(),
                version: "1.2.3".into(),
                inputs: vec![],
                output_root: PathBuf::from("generated"),
                budget: GeneratorResourceBudget {
                    max_steps: 100,
                    max_input_bytes: 0,
                    max_output_bytes: 100,
                    max_files: 2,
                },
                config: Default::default(),
            },
            locked_package: crate::project::LockedPackage {
                name: "acme/codegen".into(),
                version: "1.2.3".into(),
                source: "registry".into(),
                locator: "registry://acme/codegen@1.2.3".into(),
                revision: None,
                registry_identity: None,
                signing_key_id: None,
                hash: "sha256:package".into(),
                package_root: root.display().to_string(),
            },
            inputs: vec![],
            output_root: output_root.clone(),
        };
        let run = GeneratorRun {
            id: "component".into(),
            package: "acme/codegen".into(),
            version: "1.2.3".into(),
            fingerprint: "sha256:fingerprint".into(),
            files: vec![GeneratedFile {
                path: PathBuf::from("view.zrk"),
                content: "new view".into(),
                sha256: content_sha256(b"new view"),
            }],
            steps_limit: 100,
            memory_limit_bytes: GENERATOR_MAX_HEAP_BYTES,
        };
        let error = publish_generated_roots(&[(generator.clone(), run.clone())])
            .unwrap_err()
            .to_string();
        assert!(error.contains("did not publish"), "{error}");
        assert_eq!(
            std::fs::read_to_string(output_root.join("stale.zrk")).unwrap(),
            "old"
        );

        std::fs::write(output_root.join(".zirk-generator.json"), "{}").unwrap();
        publish_generated_roots(&[(generator.clone(), run.clone())]).unwrap();
        assert!(!output_root.join("stale.zrk").exists());
        assert_eq!(
            std::fs::read_to_string(output_root.join("view.zrk")).unwrap(),
            "new view"
        );
        verify_generated_root(&generator, &run).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn generated_zirk_sources_require_current_verified_published_outputs() {
        let root = temporary_directory();
        std::fs::write(root.join("template.html"), "<p>{{ title }}</p>").unwrap();
        let manifest = crate::project::parse_manifest(
            r#"project { name: "demo"; version: "1.0.0"; type: application; }
dependencies { acme.gen: "=1.2.3"; }
generators {
    view: {
        package: "acme.gen";
        version: "1.2.3";
        inputs: ["template.html"];
        output: "generated/view";
        budget: { max_steps: 100; max_input_bytes: 100; max_output_bytes: 1000; max_files: 4; };
        config: { title: "Home"; }
    }
}
"#,
        )
        .unwrap();
        let package = crate::project::LockedPackage {
            name: "acme.gen".into(),
            version: "1.2.3".into(),
            source: "registry".into(),
            locator: "registry://acme.gen@1.2.3".into(),
            revision: None,
            registry_identity: None,
            signing_key_id: None,
            hash: format!("sha256:{}", "a".repeat(64)),
            package_root: root.join("package").display().to_string(),
        };
        let lock = crate::project::Lockfile {
            packages: [(package.name.clone(), package)].into(),
        };
        let validated = crate::project::validate_generators(&manifest, &lock, &root).unwrap();
        let generator = &validated["view"];
        let inputs = read_declared_inputs(generator).unwrap();
        let fingerprint = generator_fingerprint(
            generator,
            &inputs,
            &canonical_config_json(&generator.declaration.config).unwrap(),
        );
        let output_root = root.join("generated/view");
        std::fs::create_dir_all(&output_root).unwrap();
        let source = "share fn generated_view(): String { return \"Home\"; }";
        std::fs::write(output_root.join("view.zrk"), source).unwrap();
        std::fs::write(
            output_root.join(".zirk-generator.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": 1,
                "id": "view",
                "fingerprint": fingerprint,
                "files": [{ "path": "view.zrk", "sha256": content_sha256(source.as_bytes()) }]
            }))
            .unwrap(),
        )
        .unwrap();

        assert_eq!(
            generated_zirk_sources(&root, &manifest, &lock).unwrap(),
            vec![output_root.canonicalize().unwrap().join("view.zrk")]
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let external = root.join("outside.zrk");
            std::fs::write(&external, "share fn outside(): Void {}\n").unwrap();
            symlink(&external, output_root.join("escape.zrk")).unwrap();
            std::fs::write(
                output_root.join(".zirk-generator.json"),
                serde_json::to_vec(&serde_json::json!({
                    "schema_version": 1,
                    "id": "view",
                    "fingerprint": fingerprint,
                    "files": [
                        { "path": "view.zrk", "sha256": content_sha256(source.as_bytes()) },
                        { "path": "escape.zrk", "sha256": content_sha256(b"share fn outside(): Void {}\n") }
                    ]
                }))
                .unwrap(),
            )
            .unwrap();
            assert!(
                generated_zirk_sources(&root, &manifest, &lock)
                    .unwrap_err()
                    .to_string()
                    .contains("escapes its declared output root")
            );
        }
        std::fs::write(root.join("template.html"), "<p>{{ changed }}</p>").unwrap();
        assert!(
            generated_zirk_sources(&root, &manifest, &lock)
                .unwrap_err()
                .to_string()
                .contains("stale")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn published_generated_sources_enter_the_normal_project_frontend_graph() {
        let root = temporary_directory();
        let package_root = root.join("gen");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(package_root.join("src")).unwrap();
        std::fs::write(
            root.join(".zkinit"),
            r#"project { name: "demo"; version: "1.0.0"; type: application; entry: "src/main.zrk"; }
dependencies { acme.gen: { from: "path:gen"; version: "=1.0.0"; } }
generators {
    view: { package: "acme.gen"; version: "1.0.0"; inputs: ["template.html"]; output: "generated/view"; budget: { max_steps: 100; max_input_bytes: 100; max_output_bytes: 1000; max_files: 4; }; }
}
"#,
        )
        .unwrap();
        std::fs::write(root.join("template.html"), "{{ title }}").unwrap();
        std::fs::write(
            root.join("src/main.zrk"),
            "import { generated_view } from \"../generated/view/view\";\nfn main(): Void { generated_view(); }",
        )
        .unwrap();
        std::fs::write(
            package_root.join(".zkinit"),
            "project { name: \"acme.gen\"; version: \"1.0.0\"; type: package; }",
        )
        .unwrap();
        std::fs::write(
            package_root.join("src/package.zrk"),
            "package acme.gen; share fn placeholder(): Void {}",
        )
        .unwrap();
        let package_manifest =
            crate::project::read_manifest(&package_root.join(".zkinit")).unwrap();
        let package_hash =
            crate::project::package_integrity_hash(&package_root, &package_manifest).unwrap();
        let package = crate::project::LockedPackage {
            name: "acme.gen".into(),
            version: "1.0.0".into(),
            source: "local".into(),
            locator: "path:gen".into(),
            revision: None,
            registry_identity: None,
            signing_key_id: None,
            hash: format!("sha256:{package_hash}"),
            package_root: "src/package.zrk".into(),
        };
        let lock = crate::project::Lockfile {
            packages: [(package.name.clone(), package.clone())].into(),
        };
        std::fs::write(
            root.join("zirk.lock"),
            crate::project::format_lockfile(&lock),
        )
        .unwrap();
        let manifest = crate::project::read_manifest(&root.join(".zkinit")).unwrap();
        let validated = crate::project::validate_generators(&manifest, &lock, &root).unwrap();
        let generator = &validated["view"];
        let inputs = read_declared_inputs(generator).unwrap();
        let config = canonical_config_json(&generator.declaration.config).unwrap();
        let fingerprint = generator_fingerprint(generator, &inputs, &config);
        let output_root = root.join("generated/view");
        std::fs::create_dir_all(&output_root).unwrap();
        let generated = "share fn generated_view(): Void {}";
        std::fs::write(output_root.join("view.zrk"), generated).unwrap();
        std::fs::write(
            output_root.join(".zirk-generator.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": 1,
                "id": "view",
                "fingerprint": fingerprint,
                "files": [{ "path": "view.zrk", "sha256": content_sha256(generated.as_bytes()) }]
            }))
            .unwrap(),
        )
        .unwrap();

        let mut sink = zirk_diagnostics::DiagnosticSink::new();
        let frontend = crate::frontend::run_frontend(&root, &mut sink)
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
        assert!(
            frontend
                .program
                .functions
                .iter()
                .any(|function| { function.name.name == "generated_view" })
        );
        assert!(frontend.checked.functions.contains_key("generated_view"));
        let _ = std::fs::remove_dir_all(root);
    }
}
