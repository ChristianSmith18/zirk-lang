//! The `zirk-check` executable: a frontend-only validator.
//!
//! This binary is intentionally smaller than `zirk` itself: it does not depend
//! on the backend and can be built without LLVM. It reuses the same frontend
//! driver so `zirk-check` and `zirk check` cannot drift.

use zirk_cli::frontend;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(zirk_cli::on_compiler_stack(|| dispatch(&args)));
}

fn dispatch(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("zirk-check {VERSION}");
            0
        }
        Some("--help" | "-h") => {
            help();
            0
        }
        _ => check(args),
    }
}

/// Checks the file named first, or the project the current directory is in.
fn check(args: &[String]) -> i32 {
    let json = args.iter().any(|a| a == "--json");
    let types = args.iter().any(|a| a == "--types");
    let color = frontend::resolve_color(color_choice(args).as_deref());
    let file = match args.iter().find(|argument| !argument.starts_with("--")) {
        Some(path) => frontend::resolve_source_path(path),
        // A package has no entry: its root, and what that reaches, is checked.
        None => match frontend::project_manifest("zirk-check", std::path::Path::new(".")) {
            Ok((manifest, _)) => manifest,
            Err(diagnostic) => {
                eprint!("{}", diagnostic.render_colored(color));
                return 1;
            }
        },
    };
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let result = if types {
        frontend::run_frontend_lenient(&file, &mut sink)
    } else {
        frontend::run_frontend(&file, &mut sink)
    };

    if !sink.is_empty() {
        eprint!("{}", frontend::render(&sink, json, color));
    }

    if types && let Some(result) = &result {
        println!(
            "{}",
            frontend::render_type_map(&result.checked, &result.sources)
        );
    }

    if sink.has_errors() { 1 } else { 0 }
}

fn color_choice(args: &[String]) -> Option<String> {
    args.iter()
        .find_map(|a| a.strip_prefix("--color=").map(|c| c.to_string()))
}

fn help() {
    println!("zirk-check {VERSION}");
    println!();
    println!("Usage: zirk-check [file]");
    println!();
    println!("Validate a `.zrk` file, or the project of the current directory, using");
    println!("only the frontend (no LLVM).");
    println!();
    println!("The `.zrk` extension is optional: `main` and `main.zrk` are equivalent.");
    println!();
    println!("Options:");
    println!("      --json         emit diagnostics in structured form");
    println!("      --types        emit the resolved type map as JSON");
    println!("      --color=<when> always, never or auto (default: auto)");
    println!("  -V, --version      show the version");
    println!("  -h, --help         show this help");
}
