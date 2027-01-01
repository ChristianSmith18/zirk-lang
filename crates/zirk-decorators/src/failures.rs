//! `validate.check(object)`: the failures that an object has now.

use super::*;

/// Gives each class that has rules, or holds an object that has them, the
/// method that `validate.check` calls. `known` has the checks of the fields of
/// a class and those of the whole class.
pub(super) fn add(
    sources: &mut SourceMap,
    program: &mut Program,
    issues: &IssueClasses,
    known: Vec<(Span, Vec<Stmt>, Vec<Stmt>)>,
) -> bool {
    let Some(contract) = checked_contract(sources, program) else {
        return true;
    };
    let mut names = HashSet::new();
    each_class(&program.classes, &mut |class| {
        if known.iter().any(|(span, ..)| *span == class.span) {
            names.insert(class.name.name.clone());
        }
    });
    // Then what holds one of them, until nothing else does.
    loop {
        let before = names.len();
        let mut more = Vec::new();
        each_class(&program.classes, &mut |class| {
            if declared_fields(class).any(|field| !field.is_static && mentions(field.ty, &names)) {
                more.push(class.name.name.clone());
            }
        });
        names.extend(more);
        if names.len() == before {
            break;
        }
    }
    add_to(
        sources,
        &mut program.classes,
        issues,
        &contract,
        &names,
        &known,
    )
}

/// The contract of `std.data` that the function takes, when the program uses
/// the function.
fn checked_contract(sources: &SourceMap, program: &Program) -> Option<String> {
    let is_used = program.imports.iter().any(|import| {
        let ImportSource::Package { path, .. } = &import.source else {
            return false;
        };
        import.names.iter().any(|name| {
            matches!(
                (path.as_str(), declared_name(&name.name.name)),
                ("std.data", "validate") | ("std.data::validate", "check")
            )
        })
    });
    if !is_used {
        return None;
    }
    program
        .contracts
        .iter()
        .find(|contract| {
            declared_name(&contract.name.name) == "Validated"
                && sources
                    .file(contract.span.file)
                    .identity()
                    .is_some_and(|identity| identity.package == "std.data")
        })
        .map(|contract| contract.name.name.clone())
}

fn each_class(classes: &[ClassDecl], found: &mut impl FnMut(&ClassDecl)) {
    for class in classes {
        found(class);
        each_class(&class.nested, found);
    }
}

fn mentions(ty: &TypeRef, names: &HashSet<String>) -> bool {
    ty.union_with.is_empty()
        && (names.contains(&ty.name) || ty.arguments.iter().any(|ty| mentions(ty, names)))
}

fn add_to(
    sources: &mut SourceMap,
    classes: &mut [ClassDecl],
    issues: &IssueClasses,
    contract: &str,
    names: &HashSet<String>,
    known: &[(Span, Vec<Stmt>, Vec<Stmt>)],
) -> bool {
    for class in classes {
        if !add_to(sources, &mut class.nested, issues, contract, names, known) {
            return false;
        }
        if !names.contains(&class.name.name) {
            continue;
        }
        let mut writer = Writer {
            issue: &issues.issue,
            names,
            next: 0,
        };
        let held = declared_fields(class)
            .filter(|field| !field.is_static)
            .map(|field| {
                let value = format!("this.{}", field.name);
                let path = format!("\"{}\"", field.name);
                writer.held(field.ty, &value, &path)
            })
            .collect::<String>();
        let found = zirk_ast::VALIDATION_ISSUES;
        let issue = &issues.issue;
        let text = format!(
            "class __Generated {{\n__issues(): List<{issue}> {{\n\
             mut {found}: List<{issue}> = List();\n{held}\
             if {found}.length == 0 {{ }}\nreturn {found};\n}}\n}}\n"
        );
        let mut file = SourceFile::new("<rules>", text);
        file.set_generated_for(class.span.file);
        let id = sources.add(file);
        let mut sink = DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(sources.file(id), &mut sink);
        let mut parsed = zirk_parser::parse(sources.file(id), &tokens, &mut sink);
        let method = (parsed.classes.pop()).and_then(|mut class| class.methods.pop());
        let Some(mut method) = method.filter(|_| !sink.has_errors()) else {
            return false;
        };
        if let Some((_, checks, on_class)) = known.iter().find(|(span, ..)| *span == class.span)
            && let Some(body) = &mut method.body
        {
            let last = body.statements.len() - 2;
            if let Stmt::If(branch) = &mut body.statements[last] {
                branch.then_branch.statements.clone_from(on_class);
            }
            body.statements.splice(1..1, checks.iter().cloned());
        }
        class.methods.push(method);
        class.implements.push(TypeRef::new(contract, class.span));
    }
    true
}

/// Writes the statements that take the failures of what a field holds.
struct Writer<'a> {
    issue: &'a str,
    names: &'a HashSet<String>,
    next: u32,
}

impl Writer<'_> {
    fn held(&mut self, ty: &TypeRef, value: &str, path: &str) -> String {
        if !mentions(ty, self.names) {
            return String::new();
        }
        let id = self.next;
        self.next += 1;
        let found = zirk_ast::VALIDATION_ISSUES;
        let name = format!("__zirk_internal_held_{id}");
        if ty.nullable {
            let mut inner = ty.clone();
            inner.nullable = false;
            let inside = self.held(&inner, &format!("{name}_value"), path);
            return format!(
                "inmut {name} = {value};\nif {name} != null {{\ninmut {name}_value = {name};\n{inside}}}\n"
            );
        }
        if self.names.contains(&ty.name) {
            let issue = self.issue;
            return format!(
                "inmut {name}_before: UInt64 = {found}.length;\n\
                 for {name}_issue in {value}.__issues() {{ {found}.add({name}_issue); }}\n\
                 {issue}.__within({found}, {name}_before, {path});\n"
            );
        }
        let (element, item) = match (declared_name(&ty.name), ty.arguments.as_slice()) {
            ("List" | "Array" | "Set", [element]) => (element, format!("{name}_item")),
            // As in a document, where an entry has a place and not a key.
            ("Map", [_, element]) => (element, format!("{name}_item[1]")),
            _ => return String::new(),
        };
        let path = format!("{path} + \"[\" + {name}_index.to_string() + \"]\"");
        let inside = self.held(element, &item, &path);
        format!(
            "mut {name}_index: UInt64 = 0;\nfor {name}_item in {value} {{\n{inside}{name}_index += 1;\n}}\n"
        )
    }
}
