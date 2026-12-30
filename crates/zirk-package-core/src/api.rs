//! Typed package API schema and source-free shim materialization.

use crate::decorators::PortableDecorators;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    pub members: Vec<TypedApiMember>,
    pub variants: Vec<TypedApiVariant>,
    pub documentation: Option<String>,
    pub source: PortableSourceRange,
    pub generated_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiGenericParameter {
    pub name: String,
    pub variance: String,
    pub constraints: Vec<String>,
    pub default: Option<String>,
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
        for import in api
            .module_imports
            .iter()
            .filter(|item| item.source_file == file.path)
        {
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
        for reexport in api
            .module_reexports
            .iter()
            .filter(|item| item.source_file == file.path)
        {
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
        let mut path = declaration.module_path.clone();
        if let Some(first) = path.first()
            && api.module_reexports.iter().any(|item| {
                item.name == *first && reexport_target_file(item).as_deref() == Some(relative)
            })
        {
            path.remove(0);
        }
        let body = decorators
            .filter(|_| declaration.kind == "function" && declaration.module_path.is_empty())
            .and_then(|decorators| decorators.body_of(relative, &declaration.name));
        let mut rendered = render_api_declaration(declaration, body)?;
        for name in path.iter().rev() {
            rendered = format!("share mod {name} {{\n{rendered}}}\n");
        }
        let start = module.len() as u32;
        module.push_str(&rendered);
        let end = module.len() as u32;
        let mut origin_ids = declaration.generated_by.clone();
        origin_ids.extend(
            declaration
                .members
                .iter()
                .flat_map(|member| member.generated_by.iter().cloned()),
        );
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
    match declaration.kind.as_str() {
        "function" => {
            let return_type = api_type_syntax(declaration.returns.as_deref().unwrap_or("Void"));
            out.push_str(&format!(
                "share fn {}{}({}): {}{} {}\n",
                declaration.name,
                api_generic_suffix(&declaration.type_parameters),
                render_api_parameters(&declaration.parameters)?,
                return_type,
                api_throws_suffix(&declaration.throws),
                function_body.unwrap_or_else(|| api_stub_body(&return_type)),
            ));
        }
        "class" | "abstract class" => {
            let is_final = declaration.signature.starts_with("class final ");
            let mut header = if is_final {
                format!("final class {}", declaration.name)
            } else if declaration.kind == "abstract class" {
                format!("abstract class {}", declaration.name)
            } else {
                format!("class {}", declaration.name)
            };
            header.push_str(&api_generic_suffix(&declaration.type_parameters));
            if let Some(base) = &declaration.extends {
                header.push_str(" extends ");
                header.push_str(base);
            }
            if !declaration.implements.is_empty() {
                header.push_str(" implements ");
                header.push_str(&declaration.implements.join(", "));
            }
            out.push_str(&format!("share {header} {{\n"));
            for member in &declaration.members {
                match member.kind.as_str() {
                    "field" => {
                        let is_promoted_constructor_field =
                            declaration.members.iter().any(|candidate| {
                                candidate.kind == "constructor"
                                    && candidate.parameters.iter().any(|parameter| {
                                        parameter.name == member.name
                                            && parameter.promoted_visibility.is_some()
                                    })
                            });
                        if is_promoted_constructor_field {
                            continue;
                        }
                        let ty = api_type_syntax(member.returns.as_deref().unwrap_or("Dynamic"));
                        let default = if member.has_default {
                            let value = member.default_value.as_deref().ok_or_else(|| {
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
                            render_api_parameters(&member.parameters)?,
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
                                render_api_parameters(&member.parameters)?,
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
                            render_api_parameters(&member.parameters)?,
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
            out.push_str(&format!("share {header} {{\n"));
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
                            "    {}{}{}({}): {}{};\n",
                            api_visibility(&member.visibility),
                            member.name,
                            api_generic_suffix(&member.type_parameters),
                            render_api_parameters(&member.parameters)?,
                            return_type,
                            api_throws_suffix(&member.throws),
                        ));
                    }
                    _ => {}
                }
            }
            out.push_str("}\n");
        }
        "enum" => {
            out.push_str(&format!(
                "share enum {}{} {{\n",
                declaration.name,
                api_generic_suffix(&declaration.type_parameters)
            ));
            for variant in &declaration.variants {
                out.push_str(&format!("    {}", variant.name));
                if !variant.fields.is_empty() {
                    out.push_str(&format!("({})", render_api_parameters(&variant.fields)?));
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
                "share type {}{} = {};\n",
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

fn render_api_parameters(parameters: &[TypedApiParameter]) -> Result<String, PackageError> {
    parameters
        .iter()
        .map(|parameter| {
            let default = if parameter.has_default {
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

fn api_type_syntax(ty: &str) -> String {
    let trimmed = ty.trim();
    if trimmed.starts_with('(') && trimmed.contains("=>") {
        format!("Fn{trimmed}")
    } else {
        ty.to_owned()
    }
}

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
                let variance = match parameter.variance.as_str() {
                    "out" => "out ",
                    "in" => "in ",
                    _ => "",
                };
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
