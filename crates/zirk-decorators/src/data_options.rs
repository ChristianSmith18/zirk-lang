//! `builder.data_option`: how a field takes part in the JSON of its class.

use super::*;
use zirk_ast::{DataOption, DataOptionKind};

#[derive(Debug, Clone)]
pub(super) struct StagedDataOption {
    option: DataOption,
    /// The package of the class that an option names.
    package: String,
    decorator_name: String,
}

/// `builder.data_option(option, value, package)`.
#[allow(clippy::result_large_err)] // Staging returns diagnostics by value.
pub(super) fn decode(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<StagedDataOption, Diagnostic> {
    let fail = |cause: &str| {
        source_error(
            sources,
            Code::new("E0497"),
            format!("decorator `@{decorator_name}` cannot be used on `{target_name}`"),
            application_span,
            cause,
            None,
        )
    };
    let [
        CompileTimeInput::String(option),
        CompileTimeInput::String(value),
        CompileTimeInput::String(package),
    ] = intrinsic.arguments.as_slice()
    else {
        return Err(fail("`builder.data_option` takes three texts"));
    };
    let on_field = matches!(
        target_kind,
        DecoratorTargetKind::Attribute | DecoratorTargetKind::Parameter
    );
    let on_method = target_kind == DecoratorTargetKind::Method;
    let (accepted, kind) = match option.as_str() {
        "name" if value.is_empty() => return Err(fail("the name cannot be empty")),
        // The name is written inside the source of the reader.
        "name"
            if value
                .chars()
                .any(|letter| letter.is_control() || "\"\\{}".contains(letter)) =>
        {
            return Err(fail(
                "the name cannot have quotes, `\\`, braces or control characters",
            ));
        }
        "name" => (on_field || on_method, DataOptionKind::Name(value.clone())),
        "input_only" => (on_field, DataOptionKind::InputOnly),
        "output_only" => (on_field || on_method, DataOptionKind::OutputOnly),
        "ignore" => (on_field, DataOptionKind::Ignore),
        "strict" => (
            target_kind == DecoratorTargetKind::Class,
            DataOptionKind::Strict,
        ),
        "text" => (on_field, DataOptionKind::Text(value.clone())),
        "class" => (on_field, DataOptionKind::Class(value.clone())),
        _ => return Err(fail("the option is not known")),
    };
    if !accepted {
        return Err(fail("the decorator has no meaning there"));
    }
    Ok(StagedDataOption {
        option: DataOption {
            target: target_span,
            application: application_span,
            kind,
        },
        package: package.clone(),
        decorator_name: decorator_name.to_owned(),
    })
}

pub(super) fn apply(
    sources: &SourceMap,
    program: &mut Program,
    staged: Vec<StagedDataOption>,
    sink: &mut DiagnosticSink,
) -> bool {
    for mut staged in staged {
        if let DataOptionKind::Class(name) = &mut staged.option.kind {
            let Some(known) = written_rule::class_name(sources, program, &staged.package, name)
            else {
                sink.emit(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{}` cannot find the class `{name}`",
                        staged.decorator_name
                    ),
                    staged.option.application,
                    "the class has to be declared at the top level of a file",
                    None,
                ));
                return false;
            };
            *name = known;
        }
        // The program goes through this more than once.
        if !program.data_options.contains(&staged.option) {
            program.data_options.push(staged.option);
        }
    }
    true
}
