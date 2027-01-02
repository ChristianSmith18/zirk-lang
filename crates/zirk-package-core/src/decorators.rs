//! The decorators a package exports, carried as source text.
//!
//! A consumer runs a decorator at compile time, so it needs its code. The text
//! holds only the exported decorators and the private declarations they use. It
//! becomes part of the package's API modules, where the consumer's compiler
//! resolves names, checks purity, and applies limits as for any other source.

use crate::VerifiedArtifact;
use crate::api::{PackageError, PortableSourceMap};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use zirk_diagnostics::{DiagnosticSink, SourceFile};

pub const DECORATORS_ENTRY: &str = "decorators.json";
pub const DECORATORS_KIND: &str = "decorators";
pub const DECORATORS_SCHEMA_VERSION: u16 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableDecorators {
    pub schema_version: u16,
    pub package: String,
    pub modules: Vec<PortableDecoratorModule>,
    /// The bodies of public functions that decorators call. At run time the
    /// compiled function of the package is used.
    pub functions: Vec<PortableDecoratorFunction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableDecoratorModule {
    pub source_file: String,
    pub declarations: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableDecoratorFunction {
    pub source_file: String,
    pub name: String,
    pub body: String,
}

impl PortableDecorators {
    pub(crate) fn body_of(&self, source_file: &str, function: &str) -> Option<&str> {
        self.functions
            .iter()
            .find(|item| item.source_file == source_file && item.name == function)
            .map(|item| item.body.as_str())
    }
}

/// Reads the decorators of a verified artifact, if it exports any.
pub fn read_decorators(
    artifact: &VerifiedArtifact,
    source_map: &PortableSourceMap,
) -> Result<Option<PortableDecorators>, PackageError> {
    artifact
        .entries
        .get(DECORATORS_ENTRY)
        .map(|bytes| {
            decode_decorators(
                bytes,
                &artifact.index.package,
                &artifact.index.version,
                source_map,
            )
        })
        .transpose()
}

/// Decodes the section of `package`, checking the version before the rest.
pub fn decode_decorators(
    bytes: &[u8],
    package: &str,
    version: &str,
    source_map: &PortableSourceMap,
) -> Result<PortableDecorators, PackageError> {
    let invalid = |reason: &str| {
        PackageError(format!(
            "the decorators of package `{package}` {version} are invalid: {reason}"
        ))
    };
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| invalid(&error.to_string()))?;
    let schema = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| invalid("they have no format version"))?;
    if schema != u64::from(DECORATORS_SCHEMA_VERSION) {
        return Err(PackageError(format!(
            "package `{package}` {version} carries decorators in format {schema}, and this compiler reads format {DECORATORS_SCHEMA_VERSION}; rebuild the package or update the compiler"
        )));
    }
    let decorators: PortableDecorators =
        serde_json::from_value(value).map_err(|error| invalid(&error.to_string()))?;
    if decorators.package != package {
        return Err(invalid("they belong to another package"));
    }
    let files = source_map
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<BTreeSet<_>>();
    if decorators.modules.is_empty() {
        return Err(invalid("they name no module"));
    }
    let modules = decorators.modules.iter().map(|item| &item.source_file);
    let functions = decorators
        .functions
        .iter()
        .map(|item| (&item.source_file, &item.name));
    if !modules.clone().is_sorted_by(|left, right| left < right)
        || !functions.clone().is_sorted_by(|left, right| left < right)
    {
        return Err(invalid("they are not uniquely sorted"));
    }
    if !modules
        .chain(functions.map(|(file, _)| file))
        .all(|file| files.contains(file.as_str()))
    {
        return Err(invalid("they name a file outside the package"));
    }
    validate(&decorators)?;
    Ok(decorators)
}

/// Checks that the text of an artifact only declares exported
/// decorators and private code.
fn validate(decorators: &PortableDecorators) -> Result<(), PackageError> {
    let parse = |text: &str| {
        // The imports are in the rest of the package, and a `code` block needs
        // this one.
        let text = format!("import {{ Code }} from std.decorators;\n{text}");
        let source = SourceFile::new("<package decorators>", text);
        let mut sink = DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(&source, &mut sink);
        let mut program = zirk_parser::parse(&source, &tokens, &mut sink);
        program.imports.remove(0);
        (!sink.has_errors()).then_some(program)
    };
    let refused = |file: &str| {
        PackageError(format!(
            "the decorators of package `{}` have code in `{file}` that is not a decorator or a private declaration one uses",
            decorators.package
        ))
    };
    for module in &decorators.modules {
        parse(&module.declarations)
            .filter(|program| {
                program.package.is_none()
                    && program.imports.is_empty()
                    && program.modules.is_empty()
                    && program.module_reexports.is_empty()
                    && program.uses.is_empty()
                    && program.externs.is_empty()
                    && program.body.is_empty()
                    && !program.functions.iter().any(|item| item.shared)
                    && !program.classes.iter().any(|item| item.shared)
                    && !program.contracts.iter().any(|item| item.shared)
                    && !program.enums.iter().any(|item| item.shared)
                    && !program.type_aliases.iter().any(|item| item.shared)
            })
            .ok_or_else(|| refused(&module.source_file))?;
    }
    for function in &decorators.functions {
        parse(&format!("fn body() {}", function.body))
            .filter(|program| {
                let mut only_function = program.clone();
                only_function.functions.clear();
                let empty = parse("").expect("an empty file is valid");
                only_function.span = empty.span;
                program.functions.len() == 1 && only_function == empty
            })
            .ok_or_else(|| refused(&function.source_file))?;
    }
    Ok(())
}
