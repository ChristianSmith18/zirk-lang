//! What the decorators of `std.data::transform` say about the fields of a
//! class: the name each one has in a document, whether it is read and written,
//! and what changes the value that is read.

use super::*;
use zirk_ast::{DataOption, DataOptionKind};

/// How the generated codec of a class treats one of its fields.
#[derive(Debug, Clone)]
pub(super) struct FieldData {
    /// Its name in the document.
    pub(super) name: String,
    pub(super) read: bool,
    pub(super) written: bool,
    /// What changes the value that is read, in the order they are applied.
    changes: Vec<DataOptionKind>,
}

/// A method whose result goes in the document.
pub(super) struct WrittenMethod {
    pub(super) name: String,
    pub(super) method: String,
    pub(super) ty: TypeRef,
}

/// The names of `std.data` that the functions of `transform` need.
pub(super) struct Transform {
    /// The contract of what can be written.
    pub(super) written: String,
    pub(super) error: String,
    pub(super) issue: String,
    pub(super) json_error: String,
}

fn about(options: &[DataOption], span: Span) -> impl Iterator<Item = &DataOption> {
    options.iter().filter(move |option| option.target == span)
}

/// What a document has of a class, which a description of it has to follow.
#[derive(Debug, Clone, Default)]
pub struct DocumentFields {
    /// Whether a document with any other field is refused.
    pub is_strict: bool,
    /// The fields of the class: also the ones that no document has.
    pub fields: Vec<DocumentField>,
    /// The methods whose result is written, each with its name in the document.
    pub methods: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct DocumentField {
    /// Its name in the class.
    pub field: String,
    /// Its name in the document.
    pub name: String,
    pub read: bool,
    pub written: bool,
}

/// What the decorators of `std.data::transform` leave of a class in a document.
pub fn document_fields(program: &Program, class: &ClassDecl) -> DocumentFields {
    let options = &program.data_options;
    DocumentFields {
        is_strict: is_strict(options, class),
        fields: (json_codec_declared_fields(class).0.iter())
            .map(|field| {
                let data = field_data(options, field);
                DocumentField {
                    field: field.name.name.clone(),
                    name: data.name,
                    read: data.read,
                    written: data.written,
                }
            })
            .collect(),
        methods: written_methods(options, class)
            .into_iter()
            .map(|method| (method.name, method.method))
            .collect(),
    }
}

pub(super) fn is_strict(options: &[DataOption], class: &ClassDecl) -> bool {
    about(options, class.span).any(|option| option.kind == DataOptionKind::Strict)
}

/// Whether a decorator says anything about the fields of the class.
pub(super) fn has_options(options: &[DataOption], class: &ClassDecl) -> bool {
    !options.is_empty()
        && (is_strict(options, class)
            || json_codec_declared_fields(class)
                .0
                .iter()
                .map(|field| field.span)
                .chain(class.methods.iter().map(|method| method.span))
                .any(|span| about(options, span).next().is_some()))
}

pub(super) fn field_data(options: &[DataOption], field: &FieldDecl) -> FieldData {
    let mut data = FieldData {
        name: field.name.name.clone(),
        read: true,
        written: true,
        changes: Vec::new(),
    };
    for option in about(options, field.span) {
        match &option.kind {
            DataOptionKind::Name(name) => data.name.clone_from(name),
            DataOptionKind::InputOnly => data.written = false,
            DataOptionKind::OutputOnly => data.read = false,
            DataOptionKind::Ignore => (data.read, data.written) = (false, false),
            DataOptionKind::Strict => {}
            change @ (DataOptionKind::Text(_) | DataOptionKind::Class(_)) => {
                data.changes.push(change.clone());
            }
        }
    }
    data
}

impl FieldData {
    pub(super) fn changes(&self) -> bool {
        !self.changes.is_empty()
    }

    /// The statements that declare `target` with what the changes make of
    /// `value`. A null value stays as it is.
    pub(super) fn change(&self, ty: &TypeRef, value: &str, target: &str) -> Option<String> {
        let declared = json_codec_type_source(ty)?;
        let apply = |value: &str| {
            self.changes
                .iter()
                .fold(value.to_owned(), |value, change| match change {
                    DataOptionKind::Text(method) => format!("{value}.{method}()"),
                    DataOptionKind::Class(class) => format!("{class}().transform({value})"),
                    _ => value,
                })
        };
        Some(if ty.nullable {
            format!(
                "mut {target}: {declared} = null;\nif {value} != null {{\ninmut {target}_present = {value};\n{target} = {};\n}}\n",
                apply(&format!("{target}_present"))
            )
        } else {
            format!("inmut {target}: {declared} = {};\n", apply(value))
        })
    }
}

/// The default of a field as source. A nullable field without one starts null.
pub(super) fn default_source(sources: &SourceMap, field: &FieldDecl) -> Option<String> {
    let default = field.default.as_ref()?;
    if matches!(default, Expr::Null(_)) {
        return Some("null".to_owned());
    }
    let span = default.span();
    Some(sources.file(span.file).slice(span).to_owned())
}

/// The fields of a data class. A nullable one may be absent from a document,
/// as it may from `Name(field: value)`.
pub(super) fn codec_fields(class: &ClassDecl, is_data: bool) -> (Vec<FieldDecl>, bool) {
    let (mut fields, promotes) = json_codec_declared_fields(class);
    if is_data {
        for field in fields.iter_mut().filter(|field| !field.is_static) {
            if field.ty.nullable && field.default.is_none() {
                field.default = Some(Expr::Null(NullLit { span: field.span }));
            }
        }
    }
    (fields, promotes)
}

impl Checker<'_> {
    fn data_option_error(&mut self, at: Span, message: String, cause: &str, help: Option<&str>) {
        self.error(
            codes::NOT_LOWERED,
            at,
            message,
            cause,
            help.map(str::to_owned),
        );
    }

    /// Reports what the options of a class cannot mean. Returns whether there
    /// was nothing to report.
    pub(super) fn check_data_options(
        &mut self,
        all: &[DataOption],
        class: &ClassDecl,
        fields: &[FieldDecl],
    ) -> bool {
        let mut right = true;
        let mut read = HashMap::new();
        let mut written = HashMap::new();
        for field in fields.iter().filter(|field| !field.is_static) {
            let data = field_data(all, field);
            let options = || about(all, field.span);
            let at = options().next().map_or(field.span, |it| it.application);
            if !data.read && field.default.is_none() {
                right = false;
                self.data_option_error(
                    at,
                    format!("field `{}` is not read and has no value", field.name.name),
                    "`@OutputOnly` and `@Ignore` leave the field out of what is read",
                    Some("give the field a default value"),
                );
            }
            let is_text = field.ty.name == "String" && field.ty.union_with.is_empty();
            if let Some(option) =
                options().find(|it| matches!(it.kind, DataOptionKind::Text(_)) && !is_text)
            {
                right = false;
                self.data_option_error(
                    option.application,
                    format!("field `{}` is not text", field.name.name),
                    "`@Trim`, `@Lowercase` and `@Uppercase` change a `String`",
                    Some("use `@Transform` with a class of your own for other types"),
                );
            }
            for (names, takes_part) in [(&mut read, data.read), (&mut written, data.written)] {
                if takes_part && names.insert(data.name.clone(), ()).is_some() && right {
                    right = false;
                    self.data_option_error(
                        at,
                        format!(
                            "two fields of `{}` have the name `{}` in the JSON",
                            class.name.name, data.name
                        ),
                        "each field needs its own name",
                        None,
                    );
                }
            }
        }
        for method in &class.methods {
            let Some(option) = about(all, method.span).next() else {
                continue;
            };
            let cause = if !about(all, method.span)
                .any(|option| option.kind == DataOptionKind::OutputOnly)
            {
                "`@Name` on a method needs `@OutputOnly`"
            } else if method.is_static
                || !method.params.is_empty()
                || !method.type_params.is_empty()
                || method.throws.is_some()
                || method.body.is_none()
            {
                "the method cannot have parameters, be static or throw"
            } else {
                continue;
            };
            right = false;
            self.data_option_error(
                option.application,
                format!("the result of `{}` cannot be written", method.name.name),
                cause,
                None,
            );
        }
        for method in written_methods(all, class) {
            if written.insert(method.name.clone(), ()).is_some() && right {
                right = false;
                self.data_option_error(
                    class.span,
                    format!(
                        "two fields of `{}` have the name `{}` in the JSON",
                        class.name.name, method.name
                    ),
                    "each field needs its own name",
                    None,
                );
            }
        }
        right
    }

    /// The names that the functions of `std.data::transform` need, when the
    /// program uses them.
    pub(super) fn transform_names(&self, program: &Program) -> Option<Transform> {
        let is_used = program.imports.iter().any(|import| {
            let zirk_ast::ImportSource::Package { path, .. } = &import.source else {
                return false;
            };
            import.names.iter().any(|name| {
                let name = zirk_ast::declared_name(&name.name.name);
                match path.as_str() {
                    "std.data" => name == "transform",
                    "std.data::transform" => TRANSFORM_FUNCTIONS.contains(&name),
                    _ => false,
                }
            })
        });
        if !is_used {
            return None;
        }
        let class = |name: &str| {
            (program.classes.iter())
                .find(|class| self.is_declared_by(&class.name.name, class.span, "std.data", name))
                .map(|class| class.name.name.clone())
        };
        Some(Transform {
            written: program
                .contracts
                .iter()
                .find(|contract| {
                    self.is_declared_by(&contract.name.name, contract.span, "std.data", "JsonData")
                })
                .map(|contract| contract.name.name.clone())?,
            error: class("ValidationError")?,
            issue: class("ValidationIssue")?,
            json_error: class("JsonValidationError")?,
        })
    }
}

/// The functions that read or write a class of the program.
const TRANSFORM_FUNCTIONS: [&str; 5] = [
    "from_json",
    "list_from_json",
    "from_object",
    "to_json",
    "to_object",
];

pub(super) fn written_methods(options: &[DataOption], class: &ClassDecl) -> Vec<WrittenMethod> {
    if options.is_empty() {
        return Vec::new();
    }
    class
        .methods
        .iter()
        .filter(|method| {
            about(options, method.span).any(|option| option.kind == DataOptionKind::OutputOnly)
        })
        .filter_map(|method| {
            let name = about(options, method.span).find_map(|option| match &option.kind {
                DataOptionKind::Name(name) => Some(name.clone()),
                _ => None,
            });
            Some(WrittenMethod {
                name: name.unwrap_or_else(|| method.name.name.clone()),
                method: method.name.name.clone(),
                ty: method.return_type.clone()?,
            })
        })
        .collect()
}

impl Transform {
    /// The functions of a class that `from_json` and the others call.
    pub(super) fn functions(&self, class: &str, read_list: &str, list_shape: &str) -> String {
        let Self {
            error,
            issue,
            json_error,
            ..
        } = self;
        // One error for everything that a document can have wrong.
        let failed = format!(
            "catch {json_error}(__json_error) {{ throw {error}(__json_error.issues()); }} \
             catch JsonConversionError(__json_error) {{ throw {error}([{issue}(\"\", \"Json\", __json_error.message())]); }}"
        );
        format!(
            "static __from_json(text: String): {class} throws {error} {{\n\
                 try {{ return {class}.__decode_node(JSON.__codec_read(text), 0); }} {failed}\n\
             }}\n\
             static __from_object(data: Dynamic): {class} throws {error} {{\n\
                 try {{ return {class}.__decode_node(JSON.__codec_index(data), 0); }} {failed}\n\
             }}\n\
             static __list_from_json(text: String): List<{class}> throws {error} {{\n\
                 try {{\n\
                 inmut __json_document: Dynamic = JSON.__codec_read(text);\n\
                 inmut __json_node: UInt64 = 0;\n\
                 if !JSON.__codec_matches(__json_document, __json_node, \"{list_shape}\") {{ JSON.__codec_refuse(__json_document, __json_node, \"{list_shape}\", \"JSON value is not a list of `{shown}`\"); }}\n\
                 mut __json_issues: List<{issue}> = List();\n\
                 {read_list}\
                 if __json_issues.length > 0 {{ throw {json_error}(__json_issues); }}\n\
                 return __json_list;\n\
                 }} {failed}\n\
             }}\n\
             __to_json(): String throws {error} {{\n\
                 try {{\n\
                 mut __json_writer: Dynamic = JSON.__codec_write_new();\n\
                 {class}.__encode_into(__json_writer, this);\n\
                 return JSON.__codec_write_finish(__json_writer);\n\
                 }} catch JsonConversionError(__json_error) {{ throw {error}([{issue}(\"\", \"Json\", __json_error.message())]); }}\n\
             }}\n\
             __to_object(): Dynamic {{ return {class}.encode_json(this); }}\n",
            shown = zirk_ast::declared_name(class),
        )
    }
}

/// The methods that [`Transform::functions`] adds to an object.
pub(super) const TRANSFORM_METHODS: [&str; 2] = ["__to_json", "__to_object"];

/// How many methods [`Transform::functions`] writes.
pub(super) const TRANSFORM_METHOD_COUNT: usize = 5;
