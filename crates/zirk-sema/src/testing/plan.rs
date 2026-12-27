//! How the parameters of a test are bound: by its `cases`, or by fixtures.
//! The checker diagnoses with these rules and the registry follows them.

use zirk_ast::*;
use zirk_diagnostics::{FileId, Span};

use super::is_testing_decorator;

/// One fixture a test needs, in the order they are created.
#[derive(Debug, Clone)]
pub(crate) struct FixtureCall {
    pub function: String,
    /// Which earlier fixtures it takes, by position.
    pub args: Vec<usize>,
    pub returns_result: bool,
    /// The value is a resource, released when the case ends.
    pub closes: bool,
}

/// The fixtures of one case and which of them its parameters take.
#[derive(Debug, Default, Clone)]
pub(crate) struct Bound {
    pub fixtures: Vec<FixtureCall>,
    pub args: Vec<usize>,
}

struct Fixture<'a> {
    declaration: &'a FnDecl,
    produces: &'a TypeRef,
    returns_result: bool,
}

/// Two written types name the same one when this text is equal.
fn key(ty: &TypeRef) -> String {
    let mut text = ty.name.clone();
    if !ty.arguments.is_empty() {
        let arguments = ty.arguments.iter().map(key).collect::<Vec<_>>();
        text = format!("{text}<{}>", arguments.join(", "));
    }
    if ty.nullable {
        text.push('?');
    }
    for other in &ty.union_with {
        text = format!("{text} | {}", key(other));
    }
    for other in &ty.intersection_with {
        text = format!("{text} & {}", key(other));
    }
    text
}

fn fixtures(program: &Program, file: FileId) -> Vec<Fixture<'_>> {
    program
        .functions
        .iter()
        .filter(|function| {
            function.span.file == file
                && function.decorators.iter().any(|application| {
                    application.name.name == "fixture" && is_testing_decorator(program, application)
                })
        })
        .filter_map(|declaration| {
            let returns = declaration.return_type.as_ref()?;
            let (produces, returns_result) = match returns.arguments.first() {
                Some(value) if returns.name == "Result" => (value, true),
                _ => (returns, false),
            };
            Some(Fixture {
                declaration,
                produces,
                returns_result,
            })
        })
        .collect()
}

/// Whether the class named `name` implements `Resource`, itself or through
/// what it extends.
fn is_resource(program: &Program, name: &str) -> bool {
    let mut next = Some(name);
    let mut seen = 0;
    while let Some(name) = next {
        let Some(class) = program.classes.iter().find(|class| class.name.name == name) else {
            return false;
        };
        if class.implements.iter().any(|ty| ty.name == "Resource") {
            return true;
        }
        seen += 1;
        if seen > program.classes.len() {
            return false;
        }
        next = class.extends.as_ref().map(|base| base.name.as_str());
    }
    false
}

/// Resolves every parameter to a fixture of the file of `file`: the one that
/// produces its written type, or, among several, the one with its name.
pub(crate) fn bind_fixtures(
    program: &Program,
    file: FileId,
    params: &[Param],
) -> Result<Bound, (Span, String)> {
    let available = fixtures(program, file);
    let mut bound = Bound::default();
    let mut creating = Vec::new();
    for param in params {
        let index = create(program, &available, param, &mut bound, &mut creating)?;
        bound.args.push(index);
    }
    Ok(bound)
}

/// The position of the fixture `param` takes, creating it and what it needs
/// first. A case creates each fixture once.
fn create<'a>(
    program: &Program,
    available: &[Fixture<'a>],
    param: &Param,
    bound: &mut Bound,
    creating: &mut Vec<&'a str>,
) -> Result<usize, (Span, String)> {
    if param.default.is_some() || param.variadic || param.optional {
        return Err((
            param.span,
            "a parameter bound by the runner is written `name: Type`".into(),
        ));
    }
    let wanted = key(&param.ty);
    let matching = available
        .iter()
        .filter(|fixture| key(fixture.produces) == wanted)
        .collect::<Vec<_>>();
    let fixture = match matching.as_slice() {
        [] => {
            return Err((
                param.span,
                format!("no `@fixture` in this file produces `{wanted}`"),
            ));
        }
        [only] => *only,
        several => several
            .iter()
            .copied()
            .find(|fixture| fixture.declaration.name.name == param.name.name)
            .ok_or_else(|| {
                (
                    param.span,
                    format!(
                        "several fixtures produce `{wanted}`: name the parameter after the one meant"
                    ),
                )
            })?,
    };
    let name = fixture.declaration.name.name.as_str();
    if let Some(position) = bound
        .fixtures
        .iter()
        .position(|created| created.function == name)
    {
        return Ok(position);
    }
    if creating.contains(&name) {
        return Err((
            param.span,
            format!("fixture `{name}` needs itself: {}", creating.join(" -> ")),
        ));
    }
    creating.push(name);
    let mut args = Vec::new();
    for dependency in &fixture.declaration.params {
        args.push(create(program, available, dependency, bound, creating)?);
    }
    creating.pop();
    bound.fixtures.push(FixtureCall {
        function: name.to_string(),
        args,
        returns_result: fixture.returns_result,
        closes: is_resource(program, &fixture.produces.name),
    });
    Ok(bound.fixtures.len() - 1)
}

/// The arguments one entry of `cases` passes to a test of `params` parameters.
pub(crate) fn case_arguments(case: &Expr, params: usize) -> Result<Vec<Expr>, (Span, String)> {
    match case {
        _ if params == 1 => Ok(vec![case.clone()]),
        Expr::Tuple(tuple) if tuple.elements.len() == params => Ok(tuple.elements.clone()),
        _ => Err((
            case.span(),
            format!("each case is a tuple of {params} values, one for each parameter"),
        )),
    }
}
