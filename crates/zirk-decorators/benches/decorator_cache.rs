use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zirk_diagnostics::{DiagnosticSink, SourceFile, SourceMap};
use zirk_lexer::tokenize;
use zirk_parser::parse;

const TWO_TARGETS: &str = "class Entry { construct(public name: String) {} }\n\
    fn suffix(name: String): String { return name + \"!\"; }\n\
    fn dec Register(name: String) { class(target) { match target.transform {\n\
        Augment(builder) => { builder.add_registry_entry(\"entries\", Entry(suffix(name))); }\n\
        _ => {}\n\
    } } }\n\
    @Register(\"alpha\") class Alpha {}\n\
    @Register(\"bravo\") class Bravo {}";

fn parse_source(source: &str) -> (SourceMap, zirk_ast::Program, DiagnosticSink) {
    let mut sources = SourceMap::new();
    let file = sources.add(SourceFile::new("benchmark.zrk", source));
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(sources.file(file), &mut sink);
    let program = parse(sources.file(file), &tokens, &mut sink);
    assert!(
        !sink.has_errors(),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );
    (sources, program, sink)
}

fn cache_bytes(directory: &Path) -> u64 {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.metadata().ok())
        .map(|metadata| metadata.len())
        .sum()
}

fn measure(label: &str, source: &str, directory: &Path) -> Duration {
    let start = Instant::now();
    let (mut sources, program, mut sink) = parse_source(source);
    let expansion = zirk_decorators::expand_with_project_cache(
        &mut sources,
        &program,
        &[],
        directory,
        "/benchmark/decorator-cache",
        &mut sink,
    )
    .unwrap_or_else(|| {
        panic!(
            "{label}: {}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        )
    });
    let elapsed = start.elapsed();
    println!(
        "case={label} elapsed_us={} hits={} misses={} executions={} invalidated={} cache_bytes={}",
        elapsed.as_micros(),
        expansion.cache_stats.hits,
        expansion.cache_stats.misses,
        expansion.cache_stats.executions,
        expansion.cache_stats.invalidated_entries,
        cache_bytes(directory),
    );
    elapsed
}

fn repeatable_source(count: usize) -> String {
    let mut source = String::from(
        "class Entry { construct(public name: String) {} }\n\
         fn add_suffix(name: String): String {\n\
             mut output: String = name;\n\
             mut index: Int32 = 0;\n\
             while index < 20 { output = output + \"!\"; index += 1; }\n\
             return output;\n\
         }\n\
         repeatable fn dec Register(name: String) { class(target) { match target.transform {\n\
             Augment(builder, applications) => { for application in applications {\n\
                 builder.add_registry_entry(\"entries\", Entry(add_suffix(application.arguments.name)));\n\
             } }\n\
             _ => {}\n\
         } } }\n",
    );
    for index in 0..count {
        source.push_str(&format!("@Register(\"middleware-{index}\")\n"));
    }
    source.push_str("class Pipeline {}");
    source
}

fn main() {
    let root: PathBuf =
        std::env::temp_dir().join(format!("zirk-decorator-cache-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create benchmark cache directory");

    let normal = root.join("normal");
    measure("cold", TWO_TARGETS, &normal);
    measure("warm_no_change", TWO_TARGETS, &normal);
    measure(
        "single_target_change",
        &TWO_TARGETS.replace("@Register(\"alpha\")", "@Register(\"alpHa\")"),
        &normal,
    );
    measure(
        "helper_change",
        &TWO_TARGETS.replace("name + \"!\"", "name + \"?\""),
        &normal,
    );

    let repeated = root.join("repeatable");
    let repeated_source = repeatable_source(32);
    measure(
        "repeatable_group_large_pure_helper",
        &repeated_source,
        &repeated,
    );
    measure("repeatable_group_warm", &repeated_source, &repeated);

    println!("fixture_targets=2 repeatable_applications=32 helper_iterations=20");
    let _ = std::fs::remove_dir_all(root);
}
