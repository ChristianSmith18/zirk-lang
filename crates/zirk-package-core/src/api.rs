//! Typed package API schema and source-free shim materialization.

use crate::decorators::PortableDecorators;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageError(pub String);
impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PackageError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableSourceRange {
    pub file: String,
    pub start: u32,
    pub end: u32,
    /// One-based source coordinates are retained so source-free consumers can
    /// display an origin without having the package source text.
    #[serde(default)]
    pub start_line: u32,
    #[serde(default)]
    pub start_column: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableApi {
    pub schema_version: u16,
    pub package: String,
    pub version: String,
    pub fingerprint: String,
    #[serde(default)]
    pub module_imports: Vec<PortableModuleImport>,
    pub module_reexports: Vec<PortableModuleReexport>,
    pub declarations: Vec<TypedApiDeclaration>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableModuleImport {
    pub source_file: String,
    pub source_kind: String,
    pub source_path: String,
    pub names: Vec<PortableImportName>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableImportName {
    pub name: String,
    pub alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableModuleReexport {
    pub name: String,
    pub source_path: String,
    pub source_file: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableSourceMap {
    pub schema_version: u16,
    pub files: Vec<PortableSourceFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableSourceFile {
    pub path: String,
    pub length: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiDeclaration {
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub module_path: Vec<String>,
    /// `private` for a type that its module does not share. It is here because
    /// the shape of a shared one can depend on it.
    pub visibility: String,
    pub signature: String,
    pub type_parameters: Vec<TypedApiGenericParameter>,
    pub parameters: Vec<TypedApiParameter>,
    pub returns: Option<String>,
    pub throws: Vec<String>,
    pub capabilities: Vec<String>,
    pub mutability: Option<String>,
    pub is_static: bool,
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub implements: Vec<String>,
    /// Every member in the order of the source, also the ones that only the
    /// package can use: both decide how an object is laid out.
    pub members: Vec<TypedApiMember>,
    /// The classes declared inside this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nested: Vec<TypedApiDeclaration>,
    pub variants: Vec<TypedApiVariant>,
    pub documentation: Option<String>,
    pub source: PortableSourceRange,
    pub generated_by: Vec<String>,
}

impl TypedApiDeclaration {
    /// This declaration and the ones inside it.
    pub fn with_nested(&self) -> Vec<&Self> {
        let nested = self.nested.iter().flat_map(Self::with_nested);
        std::iter::once(self).chain(nested).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiGenericParameter {
    pub name: String,
    pub variance: String,
    pub constraints: Vec<String>,
    pub default: Option<String>,
}

impl TypedApiGenericParameter {
    pub fn variance_prefix(&self) -> &'static str {
        match self.variance.as_str() {
            "in" => "in ",
            "out" => "out ",
            _ => "",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiParameter {
    pub name: String,
    pub ty: String,
    pub optional: bool,
    pub variadic: bool,
    pub has_default: bool,
    #[serde(default)]
    pub default_value: Option<String>,
    #[serde(default)]
    pub promoted_visibility: Option<String>,
    #[serde(default)]
    pub promoted_mutability: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiMember {
    pub kind: String,
    pub name: String,
    pub visibility: String,
    pub signature: String,
    pub parameters: Vec<TypedApiParameter>,
    pub returns: Option<String>,
    pub throws: Vec<String>,
    pub capabilities: Vec<String>,
    pub type_parameters: Vec<TypedApiGenericParameter>,
    pub mutability: Option<String>,
    pub is_static: bool,
    #[serde(default)]
    pub has_default: bool,
    #[serde(default)]
    pub default_value: Option<String>,
    #[serde(default)]
    pub is_abstract: bool,
    #[serde(default)]
    pub is_override: bool,
    #[serde(default)]
    pub is_final: bool,
    #[serde(default)]
    pub constructor_index: Option<u32>,
    pub source: PortableSourceRange,
    pub generated_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiVariant {
    pub name: String,
    pub fields: Vec<TypedApiParameter>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiShimOriginRange {
    pub source_file: String,
    pub start: u32,
    pub end: u32,
    pub declaration: String,
    pub origin_ids: Vec<String>,
}

pub fn generate_api_shims(
    api: &PortableApi,
    source_map: &PortableSourceMap,
    decorators: Option<&PortableDecorators>,
) -> Result<BTreeMap<String, String>, PackageError> {
    generate_api_shims_with_origins(api, source_map, decorators).map(|(modules, _)| modules)
}

/// `decorators` adds the exported decorators to the module that declares them.
pub fn generate_api_shims_with_origins(
    api: &PortableApi,
    source_map: &PortableSourceMap,
    decorators: Option<&PortableDecorators>,
) -> Result<(BTreeMap<String, String>, Vec<ApiShimOriginRange>), PackageError> {
    if api.schema_version != 1 || source_map.schema_version != 1 {
        return Err(PackageError(
            "unsupported portable API or source-map schema".into(),
        ));
    }
    crate::api_text::validate(api)?;
    let mut imports: HashMap<&str, Vec<&PortableModuleImport>> = HashMap::new();
    for import in &api.module_imports {
        imports.entry(&import.source_file).or_default().push(import);
    }
    let mut reexports: HashMap<&str, Vec<&PortableModuleReexport>> = HashMap::new();
    let mut reexported = HashSet::new();
    for reexport in &api.module_reexports {
        reexports
            .entry(&reexport.source_file)
            .or_default()
            .push(reexport);
        if let Some(target) = reexport_target_file(reexport) {
            reexported.insert((target, reexport.name.clone()));
        }
    }
    let mut modules = BTreeMap::new();
    for file in &source_map.files {
        if !file.path.ends_with(".zrk")
            || file.path.starts_with('/')
            || file
                .path
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
            || modules.contains_key(&file.path)
        {
            return Err(PackageError(
                "portable source map has an unsafe or duplicate module path".into(),
            ));
        }
        let mut text = format!("package {};\n", api.package);
        for import in imports.remove(file.path.as_str()).unwrap_or_default() {
            let names = import
                .names
                .iter()
                .map(|name| match &name.alias {
                    Some(alias) => format!("{} -> {alias}", name.name),
                    None => name.name.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let source = match import.source_kind.as_str() {
                "local" => serde_json::to_string(&import.source_path).map_err(|error| {
                    PackageError(format!("could not encode local import path: {error}"))
                })?,
                "package" => import.source_path.clone(),
                _ => {
                    return Err(PackageError(format!(
                        "unsupported API import kind `{}`",
                        import.source_kind
                    )));
                }
            };
            text.push_str(&format!("import {{ {names} }} from {source};\n"));
        }
        for reexport in reexports.remove(file.path.as_str()).unwrap_or_default() {
            let quoted = serde_json::to_string(&reexport.source_path)
                .map_err(|error| PackageError(format!("could not encode module path: {error}")))?;
            text.push_str(&format!("share mod {} from {quoted};\n", reexport.name));
        }
        modules.insert(file.path.clone(), text);
    }
    let mut origin_ranges = Vec::new();
    for declaration in &api.declarations {
        let relative = declaration
            .source
            .file
            .strip_prefix(&format!("{}/", api.package))
            .or_else(|| declaration.source.file.strip_prefix("local/"))
            .ok_or_else(|| {
                PackageError(format!(
                    "API declaration `{}` is outside its package",
                    declaration.name
                ))
            })?;
        let module = modules.get_mut(relative).ok_or_else(|| {
            PackageError(format!(
                "API declaration `{}` refers to missing source-map file `{relative}`",
                declaration.name
            ))
        })?;
        let mut path = declaration.module_path.as_slice();
        if let Some((first, rest)) = path.split_first()
            && reexported.contains(&(relative.to_owned(), first.clone()))
        {
            path = rest;
        }
        let body = decorators
            .filter(|_| declaration.kind == "function" && declaration.module_path.is_empty())
            .and_then(|decorators| decorators.body_of(relative, &declaration.name));
        let rendered = render_api_declaration(declaration, body)?;
        let start = module.len() as u32;
        for name in path {
            module.push_str(&format!("share mod {name} {{\n"));
        }
        module.push_str(&rendered);
        module.push_str(&"}\n".repeat(path.len()));
        let end = module.len() as u32;
        let mut origin_ids = declaration.generated_by.clone();
        for inside in declaration.with_nested() {
            origin_ids.extend(inside.generated_by.iter().cloned());
            let members = inside.members.iter();
            origin_ids.extend(members.flat_map(|member| member.generated_by.iter().cloned()));
        }
        origin_ids.sort();
        origin_ids.dedup();
        if !origin_ids.is_empty() {
            origin_ranges.push(ApiShimOriginRange {
                source_file: relative.to_owned(),
                start,
                end,
                declaration: format!("{} `{}`", declaration.kind, declaration.name),
                origin_ids,
            });
        }
    }
    for item in decorators.iter().flat_map(|decorators| &decorators.modules) {
        let module = modules.get_mut(&item.source_file).ok_or_else(|| {
            PackageError(format!(
                "decorators refer to missing source-map file `{}`",
                item.source_file
            ))
        })?;
        module.push_str(&item.declarations);
    }
    Ok((modules, origin_ranges))
}

fn reexport_target_file(item: &PortableModuleReexport) -> Option<String> {
    let mut target = item.source_path.trim_start_matches("./").to_owned();
    if target.ends_with(".zrk") {
        target.truncate(target.len() - 4);
    }
    let parent = std::path::Path::new(&item.source_file).parent()?;
    let path = parent.join(format!("{target}.zrk"));
    let mut parts = Vec::new();
    for part in path.components() {
        match part {
            std::path::Component::Normal(value) => parts.push(value.to_string_lossy().into_owned()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                parts.pop()?;
            }
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

fn render_api_declaration(
    declaration: &TypedApiDeclaration,
    function_body: Option<&str>,
) -> Result<String, PackageError> {
    let mut out = String::new();
    if let Some(documentation) = &declaration.documentation {
        for line in documentation.lines() {
            out.push_str("/// ");
            out.push_str(line);
            out.push('\n');
        }
    }
    let is_hidden = declaration.visibility != "public";
    let share = if is_hidden { "" } else { "share " };
    match declaration.kind.as_str() {
        "function" => {
            let return_type = api_type_syntax(declaration.returns.as_deref().unwrap_or("Void"));
            out.push_str(&format!(
                "share fn {}{}({}): {}{} {}\n",
                declaration.name,
                api_generic_suffix(&declaration.type_parameters),
                render_api_parameters(&declaration.parameters, false)?,
                return_type,
                api_throws_suffix(&declaration.throws),
                function_body.unwrap_or_else(|| api_stub_body(&return_type)),
            ));
        }
        "class" | "abstract class" => {
            let modifiers = (declaration.signature.split("class").next()).unwrap_or_default();
            let is_final = declaration.signature.contains("class final ");
            let mut header = format!(
                "{}{}class {}",
                if is_final { "final " } else { "" },
                match modifiers.trim() {
                    "abstract" => "abstract ",
                    "inner" => "inner ",
                    _ => "",
                },
                declaration.name
            );
            header.push_str(&api_generic_suffix(&declaration.type_parameters));
            if let Some(base) = &declaration.extends {
                header.push_str(" extends ");
                header.push_str(base);
            }
            if !declaration.implements.is_empty() {
                header.push_str(" implements ");
                header.push_str(&declaration.implements.join(", "));
            }
            out.push_str(&format!("{share}{header} {{\n"));
            for nested in &declaration.nested {
                out.push_str(&render_api_declaration(nested, None)?);
            }
            let promoted: HashSet<&str> = declaration
                .members
                .iter()
                .filter(|member| member.kind == "constructor")
                .flat_map(|constructor| &constructor.parameters)
                .filter(|parameter| parameter.promoted_visibility.is_some())
                .map(|parameter| parameter.name.as_str())
                .collect();
            for member in &declaration.members {
                // What only the package uses, and the program just has to know.
                let is_hidden = is_hidden || member.visibility != "public";
                let parameters = || render_api_parameters(&member.parameters, is_hidden);
                match member.kind.as_str() {
                    "field" => {
                        if promoted.contains(member.name.as_str()) {
                            continue;
                        }
                        let ty = api_type_syntax(member.returns.as_deref().unwrap_or("Dynamic"));
                        let default = if member.has_default {
                            let written = member.default_value.as_deref();
                            // The package itself gives it its value.
                            let has_constructor =
                                (declaration.members.iter()).any(|it| it.kind == "constructor");
                            let is_given = is_hidden || has_constructor && !member.is_static;
                            let value = written.or(is_given.then_some(API_STUB_VALUE));
                            let value = value.ok_or_else(|| {
                                PackageError(format!(
                                    "public API default for field `{}.{}` is not a portable literal",
                                    declaration.name, member.name
                                ))
                            })?;
                            format!(" = {value}")
                        } else {
                            String::new()
                        };
                        out.push_str(&format!(
                            "    {}{}{}{}: {}{};\n",
                            api_visibility(&member.visibility),
                            if member.is_static { "static " } else { "" },
                            api_mutability(member.mutability.as_deref()),
                            member.name,
                            ty,
                            default,
                        ));
                    }
                    "constructor" => {
                        // Promotion stores every parameter, so the body of a
                        // descriptor-like constructor stays empty: decorators
                        // may build one at compile time without package code.
                        let only_promotes = !member.parameters.is_empty()
                            && member
                                .parameters
                                .iter()
                                .all(|parameter| parameter.promoted_visibility.is_some());
                        out.push_str(&format!(
                            "    {}construct({}){} {}\n",
                            api_visibility(&member.visibility),
                            parameters()?,
                            api_throws_suffix(&member.throws),
                            if only_promotes {
                                "{}"
                            } else {
                                api_stub_body("Void")
                            },
                        ));
                    }
                    "method" => {
                        let return_type =
                            api_type_syntax(member.returns.as_deref().unwrap_or("Void"));
                        if member.is_abstract {
                            out.push_str(&format!(
                                "    {}{}abstract {}{}{}({}): {}{};\n",
                                api_visibility(&member.visibility),
                                if member.is_static { "static " } else { "" },
                                if member.is_final { "final " } else { "" },
                                member.name,
                                api_generic_suffix(&member.type_parameters),
                                parameters()?,
                                return_type,
                                api_throws_suffix(&member.throws),
                            ));
                            continue;
                        }
                        if member.is_override {
                            out.push_str("    #override\n");
                        }
                        out.push_str(&format!(
                            "    {}{}{}{}{}({}): {}{} {}\n",
                            api_visibility(&member.visibility),
                            if member.is_static { "static " } else { "" },
                            if member.is_final { "final " } else { "" },
                            member.name,
                            api_generic_suffix(&member.type_parameters),
                            parameters()?,
                            return_type,
                            api_throws_suffix(&member.throws),
                            api_stub_body(&return_type),
                        ));
                    }
                    _ => {}
                }
            }
            out.push_str("}\n");
        }
        "contract" | "trait" => {
            let mut header = format!("{} {}", declaration.kind, declaration.name);
            header.push_str(&api_generic_suffix(&declaration.type_parameters));
            if !declaration.implements.is_empty() {
                header.push_str(" implements ");
                header.push_str(&declaration.implements.join(", "));
            }
            out.push_str(&format!("{share}{header} {{\n"));
            for member in &declaration.members {
                match member.kind.as_str() {
                    "property" => out.push_str(&format!(
                        "    {}{}{}: {};\n",
                        api_visibility(&member.visibility),
                        api_mutability(member.mutability.as_deref()),
                        member.name,
                        api_type_syntax(member.returns.as_deref().unwrap_or("Dynamic")),
                    )),
                    "method" => {
                        let return_type =
                            api_type_syntax(member.returns.as_deref().unwrap_or("Void"));
                        out.push_str(&format!(
                            "    {}{}{}({}): {}{}{}\n",
                            api_visibility(&member.visibility),
                            member.name,
                            api_generic_suffix(&member.type_parameters),
                            render_api_parameters(&member.parameters, is_hidden)?,
                            return_type,
                            api_throws_suffix(&member.throws),
                            if member.has_default {
                                format!(" {}", api_stub_body(&return_type))
                            } else {
                                ";".into()
                            },
                        ));
                    }
                    _ => {}
                }
            }
            out.push_str("}\n");
        }
        "enum" => {
            out.push_str(&format!(
                "{share}enum {}{} {{\n",
                declaration.name,
                api_generic_suffix(&declaration.type_parameters)
            ));
            for variant in &declaration.variants {
                out.push_str(&format!("    {}", variant.name));
                if !variant.fields.is_empty() {
                    out.push_str(&format!(
                        "({})",
                        render_api_parameters(&variant.fields, is_hidden)?
                    ));
                }
                out.push_str(",\n");
            }
            out.push_str("}\n");
        }
        "type" => {
            let target = declaration.returns.as_deref().ok_or_else(|| {
                PackageError(format!(
                    "API alias `{}` has no target type",
                    declaration.name
                ))
            })?;
            out.push_str(&format!(
                "{share}type {}{} = {};\n",
                declaration.name,
                api_generic_suffix(&declaration.type_parameters),
                target
            ));
        }
        kind => {
            return Err(PackageError(format!(
                "unsupported public API declaration kind `{kind}`"
            )));
        }
    }
    Ok(out)
}

fn render_api_parameters(
    parameters: &[TypedApiParameter],
    is_hidden: bool,
) -> Result<String, PackageError> {
    // Nobody outside relies on a default that cannot be written here, except a
    // subclass, which has to give every argument.
    let keeps_defaults =
        !is_hidden || (parameters.iter()).all(|it| !it.has_default || it.default_value.is_some());
    parameters
        .iter()
        .map(|parameter| {
            let default = if parameter.has_default && keeps_defaults {
                format!(
                    " = {}",
                    parameter.default_value.as_deref().ok_or_else(|| {
                        PackageError(format!(
                            "public API default for parameter `{}` is not a portable literal",
                            parameter.name
                        ))
                    })?
                )
            } else {
                String::new()
            };
            Ok(format!(
                "{}{}{}{}{}: {}{}",
                parameter
                    .promoted_visibility
                    .as_deref()
                    .map(api_visibility)
                    .unwrap_or(""),
                match parameter.promoted_mutability.as_deref() {
                    Some("mutable") => "mut ",
                    Some("strict") => "inmut::strict ",
                    _ => "",
                },
                if parameter.variadic { "..." } else { "" },
                parameter.name,
                if parameter.optional { "?" } else { "" },
                api_type_syntax(&parameter.ty),
                default,
            ))
        })
        .collect::<Result<Vec<_>, PackageError>>()
        .map(|parameters| parameters.join(", "))
}

/// A type as a source writes it: the compiler describes `Fn(A) => B` as
/// `(A) => B`, and `Tuple<A, B>` as `Tuple(A, B)`.
pub(crate) fn api_type_syntax(ty: &str) -> String {
    let ends = closing_parentheses(ty);
    let mut written = String::with_capacity(ty.len() + 2);
    let mut angles = Vec::new();
    for (at, character) in ty.char_indices() {
        if let Some(&end) = ends.get(&at) {
            if written.ends_with("Tuple") {
                angles.push(end);
                written.push('<');
                continue;
            }
            let is_named =
                (written.trim_end()).ends_with(|it: char| it == '_' || it.is_alphanumeric());
            if !is_named && ty[end + 1..].trim_start().starts_with("=>") {
                written.push_str("Fn");
            }
        }
        written.push(if angles.contains(&at) { '>' } else { character });
    }
    written
}

/// Where each parenthesis that opens in `ty` closes. What a literal has inside
/// does not count.
fn closing_parentheses(ty: &str) -> std::collections::HashMap<usize, usize> {
    let mut closed = std::collections::HashMap::new();
    let mut open = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    for (at, character) in ty.char_indices() {
        match character {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '(' if !quoted => open.push(at),
            ')' if !quoted => closed.extend(open.pop().map(|start| (start, at))),
            _ => {}
        }
    }
    closed
}

/// The value of a field that only the package can give.
const API_STUB_VALUE: &str = "fatalError(\"unlinked package API stub\")";

fn api_stub_body(return_type: &str) -> &'static str {
    if return_type == "Void" {
        "{ fatalError(\"unlinked package API stub\"); }"
    } else {
        "{ return fatalError(\"unlinked package API stub\"); }"
    }
}

fn api_visibility(visibility: &str) -> &'static str {
    match visibility {
        "private" => "private ",
        "protected" => "protected ",
        _ => "",
    }
}

fn api_mutability(mutability: Option<&str>) -> &'static str {
    match mutability {
        Some("immutable") => "inmut ",
        Some("strict") => "inmut::strict ",
        Some("mutable") => "mut ",
        _ => "",
    }
}

fn api_generic_suffix(parameters: &[TypedApiGenericParameter]) -> String {
    if parameters.is_empty() {
        return String::new();
    }
    format!(
        "<{}>",
        parameters
            .iter()
            .map(|parameter| {
                let variance = parameter.variance_prefix();
                let constraints = if parameter.constraints.is_empty() {
                    String::new()
                } else {
                    format!(" from {}", parameter.constraints.join(" & "))
                };
                let default = parameter
                    .default
                    .as_ref()
                    .map(|value| format!(" = {value}"))
                    .unwrap_or_default();
                format!("{variance}{}{constraints}{default}", parameter.name)
            })
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn api_throws_suffix(values: &[String]) -> String {
    if values.is_empty() {
        String::new()
    } else {
        format!(" throws {}", values.join(" | "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_are_written_as_a_source_has_them() {
        for (described, written) in [
            ("Int32", "Int32"),
            ("(Int32) => Int32", "Fn(Int32) => Int32"),
            ("Fn(Int32) => Int32", "Fn(Int32) => Int32"),
            ("List<() => Void>", "List<Fn() => Void>"),
            ("Fn ( Int32 ) => Int32", "Fn ( Int32 ) => Int32"),
            (
                "((Int32) => Int32, String) => Tuple(Int32, (String) => Void)",
                "Fn(Fn(Int32) => Int32, String) => Tuple<Int32, Fn(String) => Void>",
            ),
            (r#""Tuple(" | ")""#, r#""Tuple(" | ")""#),
            ("(Int32 | String)?", "(Int32 | String)?"),
        ] {
            assert_eq!(api_type_syntax(described), written);
        }
    }

    fn api(module_path: &[&str]) -> (PortableApi, PortableSourceMap) {
        let range = serde_json::json!({ "file": "acme.a/src/package.zrk", "start": 0, "end": 1 });
        let api = serde_json::json!({
            "schema_version": 1, "package": "acme.a", "version": "1.0.0",
            "fingerprint": "", "module_reexports": [],
            "declarations": [{
                "kind": "function", "name": "work", "module_path": module_path,
                "visibility": "public", "signature": "", "type_parameters": [],
                "parameters": [], "returns": "Void", "throws": [], "capabilities": [],
                "mutability": null, "is_static": false, "members": [], "variants": [],
                "documentation": null, "source": range, "generated_by": []
            }]
        });
        let source_map = serde_json::json!({
            "schema_version": 1,
            "files": [{ "path": "src/package.zrk", "length": 1, "sha256": "" }]
        });
        (
            serde_json::from_value(api).unwrap(),
            serde_json::from_value(source_map).unwrap(),
        )
    }

    #[test]
    fn a_declaration_is_written_inside_its_modules() {
        let (api, source_map) = api(&["a", "b"]);
        let shims = generate_api_shims(&api, &source_map, None).unwrap();
        assert_eq!(
            shims["src/package.zrk"],
            "package acme.a;\nshare mod a {\nshare mod b {\nshare fn work(): Void { fatalError(\"unlinked package API stub\"); }\n}\n}\n"
        );
    }

    #[test]
    fn modules_nested_too_deep_and_text_that_is_not_a_name_are_refused() {
        let (deep, source_map) = api(&["a"; 33]);
        let error = generate_api_shims(&deep, &source_map, None).unwrap_err();
        assert!(error.0.contains("more than 32 modules"), "{error}");
        let (named, source_map) = api(&["a { } work(); mod b"]);
        assert!(generate_api_shims(&named, &source_map, None).is_err());
    }
}
