//! The work done inside limited child processes. The tool runs itself for the
//! frontend, the interpreter, and each compilation, so that a compiler panic
//! or a runaway only ends that child.
//!
//! A child reports what happened in a last line of standard error that starts
//! with [`MARKER`].

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use zirk_cli::driver::{CodegenOptimizationLevel, compile_with_optimization};
use zirk_cli::{codes, frontend};
use zirk_diagnostics::{DiagnosticSink, Severity};
use zirk_interpreter::{
    ExecutionResult, HostOutputError, Interpreter, InterpreterHost, InterpreterLimits,
    OutputDestination, OutputEvent, preflight_with_standard_sources,
};

use crate::faults::{Fault, plant};

pub const MARKER: &str = "@@zirk-fuzz ";

/// What a child reports about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// The checker accepted the program (`check`).
    Accepted,
    /// The executable was written (`compile`).
    Built,
    /// The interpreter ran the program to an end (`interpret`).
    Ran,
    /// Ran, and the planted fault had this many sites.
    Sites(usize),
    Rejected(String),
    InvalidIr(String),
    Unsupported(String),
    /// The interpreter failed in a way that is neither a program failure nor
    /// a declared limit.
    Internal(String),
    /// The toolchain around the compiler failed, such as a missing runtime.
    Infrastructure(String),
}

impl Status {
    fn line(&self) -> String {
        let (kind, detail) = match self {
            Status::Accepted => ("accepted", String::new()),
            Status::Built => ("built", String::new()),
            Status::Ran => ("ran", String::new()),
            Status::Sites(count) => ("sites", count.to_string()),
            Status::Rejected(detail) => ("rejected", detail.clone()),
            Status::InvalidIr(detail) => ("invalid-ir", detail.clone()),
            Status::Unsupported(detail) => ("unsupported", detail.clone()),
            Status::Internal(detail) => ("internal", detail.clone()),
            Status::Infrastructure(detail) => ("infrastructure", detail.clone()),
        };
        format!("{MARKER}{kind} {}", detail.replace(['\n', '\r'], " "))
    }

    /// The last status a child wrote to `stderr`.
    pub fn parse(stderr: &str) -> Option<Self> {
        let line = stderr
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix(MARKER))?;
        let (kind, detail) = line.split_once(' ').unwrap_or((line, ""));
        let detail = detail.to_owned();
        Some(match kind {
            "accepted" => Status::Accepted,
            "built" => Status::Built,
            "ran" => Status::Ran,
            "sites" => Status::Sites(detail.parse().ok()?),
            "rejected" => Status::Rejected(detail),
            "invalid-ir" => Status::InvalidIr(detail),
            "unsupported" => Status::Unsupported(detail),
            "internal" => Status::Internal(detail),
            "infrastructure" => Status::Infrastructure(detail),
            _ => return None,
        })
    }

    fn report(&self) {
        let _ = std::io::stdout().flush();
        eprintln!("{}", self.line());
    }
}

fn first_error(sink: &DiagnosticSink) -> Option<&zirk_diagnostics::Diagnostic> {
    sink.diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.severity == Severity::Error)
}

/// Runs the checker alone.
pub fn check(source: &Path) -> i32 {
    let mut sink = DiagnosticSink::new();
    let result = frontend::run_frontend(source, &mut sink);
    let status = match first_error(&sink) {
        Some(error) => Status::Rejected(error.render_json()),
        None if result.is_none() => Status::Rejected("the frontend gave no result".into()),
        None => Status::Accepted,
    };
    status.report();
    i32::from(status != Status::Accepted)
}

/// Compiles `source` into `output_dir`.
pub fn compile(source: &Path, output_dir: &Path, release: bool) -> i32 {
    let optimization = if release {
        CodegenOptimizationLevel::Default
    } else {
        CodegenOptimizationLevel::None
    };
    let compilation = compile_with_optimization(source, output_dir, optimization);
    let status = match (first_error(&compilation.sink), &compilation.executable) {
        (Some(error), _) => {
            let detail = error.render_json();
            if error.code == codes::INTERNAL_ERROR {
                Status::InvalidIr(detail)
            } else if [
                codes::LINK_FAILED,
                codes::RUNTIME_NOT_FOUND,
                codes::OUTPUT_UNAVAILABLE,
            ]
            .contains(&error.code)
            {
                Status::Infrastructure(detail)
            } else if error.code == codes::NOT_IMPLEMENTED {
                Status::Unsupported(detail)
            } else {
                Status::Rejected(detail)
            }
        }
        (None, Some(executable)) => {
            println!("{}", executable.display());
            Status::Built
        }
        (None, None) => Status::Internal("no executable and no diagnostic".into()),
    };
    status.report();
    i32::from(status != Status::Built)
}

/// Writes output as it is produced, so that it survives a killed run.
struct StreamHost;

impl InterpreterHost for StreamHost {
    fn emit(&mut self, event: OutputEvent) -> Result<(), HostOutputError> {
        let written = match event.destination {
            OutputDestination::Stdout => std::io::stdout().write_all(event.text.as_bytes()),
            OutputDestination::Stderr => std::io::stderr().write_all(event.text.as_bytes()),
        };
        written.map_err(|_| HostOutputError::Rejected)
    }

    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Lowers `source`, plants `fault` if given, and interprets the result. Exits
/// as a compiled program would.
pub fn interpret(source: &Path, fault: Option<Fault>) -> i32 {
    let mut sink = DiagnosticSink::new();
    let frontend = frontend::run_frontend(source, &mut sink);
    let (Some(frontend), None) = (frontend, first_error(&sink)) else {
        let detail = first_error(&sink).map_or_else(String::new, |error| error.render_json());
        Status::Rejected(detail).report();
        return 1;
    };
    let mut module = zirk_ir::lower(&frontend.program, &frontend.checked);
    if let Err(errors) = zirk_ir::verify(&module) {
        let detail: Vec<String> = errors.iter().map(ToString::to_string).collect();
        Status::InvalidIr(detail.join("; ")).report();
        return 1;
    }
    let sites = fault.map(|fault| plant(&mut module, fault));
    if let Some(sites) = sites {
        // Reported early: the faulted program may not reach its end.
        Status::Sites(sites).report();
    }
    let limits = InterpreterLimits {
        instructions: InterpreterLimits::MAX_INSTRUCTIONS,
        call_depth: InterpreterLimits::MAX_CALL_DEPTH,
        heap_bytes: InterpreterLimits::MAX_HEAP_BYTES,
        output_bytes: InterpreterLimits::MAX_OUTPUT_BYTES,
        output_events: InterpreterLimits::MAX_OUTPUT_EVENTS,
        stack_frames: InterpreterLimits::MAX_STACK_FRAMES,
    };
    let mut interpreter = match Interpreter::new(&module, limits) {
        Ok(interpreter) => interpreter,
        Err(failure) => {
            Status::Internal(failure.message).report();
            return 1;
        }
    };
    let standard: HashSet<_> = frontend
        .sources
        .files()
        .filter(|(_, source)| {
            source
                .identity()
                .is_some_and(|identity| identity.package.starts_with("std."))
        })
        .map(|(id, _)| id)
        .collect();
    // The statements at the top of the file are the program. They are lowered
    // into their own function, which `run_main_with_host` does not look for,
    // so it is called by name after the same preflight review.
    if let Err(failures) = preflight_with_standard_sources(&module, &standard) {
        let detail = failures
            .first()
            .map(|failure| format!("{}: {}", failure.code, failure.message));
        Status::Unsupported(detail.unwrap_or_default()).report();
        return 1;
    }
    interpreter.set_bundled_standard_sources(standard);
    let (status, code) = match interpreter.run_function_with_host(
        zirk_ast::GENERATED_ENTRYPOINT,
        Vec::new(),
        &mut StreamHost,
    ) {
        ExecutionResult::Completed { .. } => (Status::Ran, 0),
        ExecutionResult::RuntimeFailure(failure) => {
            let _ = std::io::stdout().flush();
            eprintln!("fatal error: {}: {}", failure.category, failure.message);
            (Status::Ran, 70)
        }
        ExecutionResult::LimitFailure(limit) => (
            Status::Unsupported(format!("interpreter limit: {limit:?}")),
            1,
        ),
        ExecutionResult::CapabilityFailure(failure) => (
            Status::Unsupported(format!("{}: {}", failure.code, failure.message)),
            1,
        ),
        ExecutionResult::InternalFailure(failure) => (Status::Internal(failure.message), 1),
        other => (Status::Unsupported(format!("interpreter: {other:?}")), 1),
    };
    status.report();
    code
}
