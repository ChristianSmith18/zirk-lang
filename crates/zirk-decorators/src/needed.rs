//! Leaves out of a program what some of its declarations cannot reach.
//!
//! Running a decorator needs its own body and what that body uses, which is a
//! small part of the program. Checking, lowering and verifying the rest was
//! most of the time a round took.

use std::collections::{HashMap, HashSet};

use zirk_ast::Program;
use zirk_diagnostics::Span;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Declaration {
    Class(usize),
    Contract(usize),
    Enum(usize),
    Alias(usize),
    Function(usize),
}

/// The part of `program` that the functions and classes called `roots` name,
/// directly or through what they name.
///
/// Every word of a declaration counts as a use, so this keeps too much rather
/// than too little. What it returns can still lack something the compiler
/// looks up by itself: the caller checks it, and falls back to the whole
/// program when that reports an error.
pub(crate) fn reachable_from(program: &Program, roots: &[String]) -> Program {
    let kept = reachable(program, roots.to_vec());
    fn keep<T: Clone>(
        declarations: &[T],
        kept: &HashSet<Declaration>,
        declaration: impl Fn(usize) -> Declaration,
    ) -> Vec<T> {
        declarations
            .iter()
            .enumerate()
            .filter(|(index, _)| kept.contains(&declaration(*index)))
            .map(|(_, value)| value.clone())
            .collect()
    }
    Program {
        package: program.package.clone(),
        imports: program.imports.clone(),
        modules: program.modules.clone(),
        module_reexports: program.module_reexports.clone(),
        uses: program.uses.clone(),
        enums: keep(&program.enums, &kept, Declaration::Enum),
        classes: keep(&program.classes, &kept, Declaration::Class),
        contracts: keep(&program.contracts, &kept, Declaration::Contract),
        functions: keep(&program.functions, &kept, Declaration::Function),
        decorator_declarations: program.decorator_declarations.clone(),
        decorator_syntax_spans: program.decorator_syntax_spans.clone(),
        json_requests: program.json_requests.clone(),
        named_calls: program.named_calls.clone(),
        data_options: program.data_options.clone(),
        type_aliases: keep(&program.type_aliases, &kept, Declaration::Alias),
        externs: program.externs.clone(),
        body: program.body.clone(),
        span: program.span,
    }
}

/// Where the functions and classes are that a decorator applied in `program`
/// can use.
pub(crate) fn used_by_decorators(program: &Program) -> Vec<Span> {
    let mut words = Vec::new();
    collect_words(&program.decorator_declarations, &mut words);
    let kept = reachable(program, words);
    kept.iter()
        .filter_map(|declaration| match declaration {
            Declaration::Class(index) => Some(program.classes[*index].span),
            Declaration::Function(index) => Some(program.functions[*index].span),
            _ => None,
        })
        .collect()
}

/// The declarations that `words` name, directly or through what they name.
fn reachable(program: &Program, mut words: Vec<String>) -> HashSet<Declaration> {
    let mut declared = HashMap::<&str, Vec<Declaration>>::new();
    let mut declare = |name, declaration| {
        declared.entry(name).or_default().push(declaration);
    };
    for (index, class) in program.classes.iter().enumerate() {
        declare(class.name.name.as_str(), Declaration::Class(index));
    }
    for (index, contract) in program.contracts.iter().enumerate() {
        declare(contract.name.name.as_str(), Declaration::Contract(index));
    }
    for (index, declaration) in program.enums.iter().enumerate() {
        declare(declaration.name.name.as_str(), Declaration::Enum(index));
    }
    for (index, alias) in program.type_aliases.iter().enumerate() {
        declare(alias.name.name.as_str(), Declaration::Alias(index));
    }
    for (index, function) in program.functions.iter().enumerate() {
        declare(function.name.name.as_str(), Declaration::Function(index));
    }
    let mut original_names = HashMap::<&str, Vec<&str>>::new();
    for name in program.imports.iter().flat_map(|import| &import.names) {
        if let Some(alias) = &name.alias {
            original_names
                .entry(alias.name.as_str())
                .or_default()
                .push(&name.name.name);
        }
    }

    // Module bodies are not checked: only the names they share are read.
    collect_words(&program.externs, &mut words);
    let mut seen = HashSet::new();
    let mut kept = HashSet::new();
    while let Some(word) = words.pop() {
        if seen.contains(&word) {
            continue;
        }
        for original in original_names.get(word.as_str()).into_iter().flatten() {
            words.push((*original).to_owned());
        }
        for &declaration in declared.get(word.as_str()).into_iter().flatten() {
            if kept.insert(declaration) {
                match declaration {
                    Declaration::Class(index) => collect_words(&program.classes[index], &mut words),
                    Declaration::Contract(index) => {
                        collect_words(&program.contracts[index], &mut words);
                    }
                    Declaration::Enum(index) => collect_words(&program.enums[index], &mut words),
                    Declaration::Alias(index) => {
                        collect_words(&program.type_aliases[index], &mut words);
                    }
                    Declaration::Function(index) => {
                        collect_words(&program.functions[index], &mut words);
                    }
                }
            }
        }
        seen.insert(word);
    }

    kept
}

/// Adds every text written in a declaration: its names, and also its literals,
/// which do no harm. A qualified name counts for each of its parts too.
fn collect_words(declaration: &impl serde::Serialize, words: &mut Vec<String>) {
    fn visit(value: &serde_json::Value, words: &mut Vec<String>) {
        match value {
            serde_json::Value::String(text) => {
                if text.contains([':', '.']) {
                    words.extend(
                        text.split([':', '.'])
                            .filter(|part| !part.is_empty())
                            .map(str::to_owned),
                    );
                }
                words.push(text.clone());
            }
            serde_json::Value::Array(values) => {
                values.iter().for_each(|value| visit(value, words));
            }
            serde_json::Value::Object(fields) => {
                fields.values().for_each(|value| visit(value, words));
            }
            _ => {}
        }
    }
    let value = serde_json::to_value(declaration).expect("the syntax tree can be serialized");
    visit(&value, words);
}
