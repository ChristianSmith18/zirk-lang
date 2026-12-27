//! Makes a failing program smaller by editing its structure.

use std::collections::BTreeSet;

use crate::program::{Expr, IntTy, Part, Program, Stmt, Ty};

/// Whether `text` contains `name` as a whole word.
fn mentions(text: &str, name: &str) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|word| word == name)
}

fn render_stmts(stmts: &[Stmt]) -> String {
    Program {
        items: Vec::new(),
        main: stmts.to_vec(),
    }
    .render()
}

/// Statement list number `target` of the program, in a fixed order.
fn nth_list(program: &mut Program, mut target: usize) -> Option<&mut Vec<Stmt>> {
    fn walk<'a>(list: &'a mut Vec<Stmt>, target: &mut usize) -> Option<&'a mut Vec<Stmt>> {
        if *target == 0 {
            return Some(list);
        }
        *target -= 1;
        for stmt in list {
            for part in &mut stmt.parts {
                if let Part::Block(body) = part
                    && let Some(found) = walk(body, target)
                {
                    return Some(found);
                }
            }
        }
        None
    }
    if let Some(found) = walk(&mut program.main, &mut target) {
        return Some(found);
    }
    for item in &mut program.items {
        for part in &mut item.body.parts {
            if let Part::Block(body) = part
                && let Some(found) = walk(body, &mut target)
            {
                return Some(found);
            }
        }
    }
    None
}

/// Runs `edit` on list number `index` of a copy of the program.
fn with_list(program: &Program, index: usize, edit: impl FnOnce(&mut Vec<Stmt>)) -> Program {
    let mut copy = program.clone();
    if let Some(list) = nth_list(&mut copy, index) {
        edit(list);
    }
    copy
}

fn expressions(program: &mut Program) -> Vec<&mut Expr> {
    fn stmt<'a>(statement: &'a mut Stmt, out: &mut Vec<&'a mut Expr>) {
        for part in &mut statement.parts {
            match part {
                Part::Expr(expr) => out.push(expr),
                Part::Block(body) => body.iter_mut().for_each(|inner| stmt(inner, out)),
                Part::Text(_) => {}
            }
        }
    }
    let mut roots = Vec::new();
    program.main.iter_mut().for_each(|s| stmt(s, &mut roots));
    for item in &mut program.items {
        stmt(&mut item.body, &mut roots);
    }
    roots
}

/// The expression at preorder position `target` below `expr`.
fn nth<'a>(expr: &'a mut Expr, target: &mut usize) -> Option<&'a mut Expr> {
    if *target == 0 {
        return Some(expr);
    }
    *target -= 1;
    for child in &mut expr.children {
        if let Some(found) = nth(child, target) {
            return Some(found);
        }
    }
    None
}

fn nth_expression(program: &mut Program, mut target: usize) -> Option<&mut Expr> {
    for root in expressions(program) {
        if let Some(found) = nth(root, &mut target) {
            return Some(found);
        }
    }
    None
}

fn simplest(ty: Ty) -> Option<Expr> {
    let text = match ty {
        Ty::Int(IntTy::I32) => "1".to_owned(),
        Ty::Int(other) => format!("{}(1)", other.name()),
        Ty::Bool => "true".to_owned(),
        Ty::Str => "\"a\"".to_owned(),
        Ty::Other => return None,
    };
    Some(Expr::atom(ty, text))
}

/// Smaller variants of the program, the boldest first.
fn candidates(program: &Program) -> Vec<Program> {
    let mut out = Vec::new();
    // Halves, quarters, and so on of the top-level statements.
    let mut chunk = program.main.len() / 2;
    while chunk > 1 {
        for start in (0..program.main.len()).step_by(chunk) {
            let mut copy = program.clone();
            let end = (start + chunk).min(copy.main.len());
            copy.main.drain(start..end);
            out.push(copy);
        }
        chunk /= 2;
    }
    // Declarations nothing else mentions.
    for index in (0..program.items.len()).rev() {
        let mut copy = program.clone();
        let item = copy.items.remove(index);
        if !mentions(&copy.render(), &item.name) {
            out.push(copy);
        }
    }
    let mut list = 0;
    let mut scratch = program.clone();
    while let Some(statements) = nth_list(&mut scratch, list).map(|stmts| stmts.clone()) {
        for (index, stmt) in statements.iter().enumerate().rev() {
            out.push(with_list(program, list, |stmts| {
                stmts.remove(index);
            }));
            // A block statement replaced by what is inside it.
            for part in &stmt.parts {
                if let Part::Block(body) = part {
                    out.push(with_list(program, list, |stmts| {
                        stmts.splice(index..=index, body.iter().cloned());
                    }));
                }
            }
        }
        list += 1;
    }
    let mut position = 0;
    let mut scratch = program.clone();
    while let Some(expr) = nth_expression(&mut scratch, position).map(|expr| expr.clone()) {
        let replacements = simplest(expr.ty)
            .into_iter()
            .chain(expr.children.iter().filter(|c| c.ty == expr.ty).cloned());
        for replacement in replacements {
            if replacement != expr {
                let mut copy = program.clone();
                if let Some(target) = nth_expression(&mut copy, position) {
                    *target = replacement;
                }
                out.push(copy);
            }
        }
        position += 1;
    }
    out
}

/// Drops variants that use a name whose declaration they removed.
fn keeps_declarations(before: &Program, after: &Program) -> bool {
    fn names(stmts: &[Stmt], out: &mut BTreeSet<String>) {
        for stmt in stmts {
            out.extend(stmt.defines.clone());
            for part in &stmt.parts {
                if let Part::Block(body) = part {
                    names(body, out);
                }
            }
        }
    }
    let mut old = BTreeSet::new();
    names(&before.main, &mut old);
    let mut new = BTreeSet::new();
    names(&after.main, &mut new);
    let text = render_stmts(&after.main);
    old.difference(&new).all(|name| !mentions(&text, name))
}

#[derive(Debug)]
pub struct Reduced {
    pub program: Program,
    /// How many variants were tried.
    pub attempts: usize,
}

/// Shrinks `program` while `still_fails` holds, trying at most `max_attempts`
/// variants. `still_fails` must be true of `program` itself.
pub fn reduce(
    program: &Program,
    max_attempts: usize,
    mut still_fails: impl FnMut(&Program) -> bool,
) -> Reduced {
    let mut current = program.clone();
    let mut attempts = 0;
    let mut tried = BTreeSet::new();
    'search: loop {
        let size = current.render().len();
        for candidate in candidates(&current) {
            if attempts >= max_attempts {
                break 'search;
            }
            let text = candidate.render();
            if text.len() >= size
                || !keeps_declarations(&current, &candidate)
                || !tried.insert(text)
            {
                continue;
            }
            attempts += 1;
            if still_fails(&candidate) {
                current = candidate;
                continue 'search;
            }
        }
        break;
    }
    Reduced {
        program: current,
        attempts,
    }
}
