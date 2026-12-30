//! Opt-in native and artifact benchmarks for decorator wrapper overhead.
//!
//! Run with:
//! `cargo test -p zirk-cli --test decorator_performance_bench --release -- --ignored --nocapture`
//!
//! Static `MakeCallable` sites and opt-in runtime GC-managed allocation counts
//! are reported separately. Timing samples run with instrumentation disabled;
//! allocation samples run in a separate process. Timings are observations only.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CALLS: usize = 100_000;
const SAMPLES: usize = 7;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "zirk_decorator_perf_{}_{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir(&path).expect("create isolated benchmark directory");
        Self(path)
    }
}

struct RuntimeArchiveCopy(Option<PathBuf>);

impl RuntimeArchiveCopy {
    fn expose_to_cli() -> Self {
        let executable = std::env::current_exe().expect("benchmark executable path");
        let dependency_dir = executable.parent().expect("dependency directory");
        let target_dir = dependency_dir.parent().expect("target directory");
        let filename = if cfg!(windows) {
            "zirk_runtime.lib"
        } else {
            "libzirk_runtime.a"
        };
        let source = target_dir.join(filename);
        assert!(
            source.is_file(),
            "build `zirk-runtime` before this benchmark"
        );
        let destination = dependency_dir.join(filename);
        let created = !destination.exists();
        fs::copy(source, &destination).expect("expose current runtime archive to compiler driver");
        Self(created.then_some(destination))
    }
}

impl Drop for RuntimeArchiveCopy {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            fs::remove_file(path).expect("remove runtime archive copied for benchmark");
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Case {
    name: &'static str,
    declarations: &'static str,
    setup: &'static str,
    invocation: &'static str,
    expected: i64,
}

fn cases() -> [Case; 11] {
    let triangular = (CALLS * (CALLS - 1) / 2) as i64;
    [
        Case {
            name: "plain",
            declarations: "fn work(value: Int32): Int32 { return value; }",
            setup: "",
            invocation: "work(index)",
            expected: triangular,
        },
        Case {
            name: "around_transparent",
            declarations: r#"
                fn dec Noop() {
                    function(target) {
                        match target.transform {
                            Wrap(wrapper) => {
                                match target.wrap {
                                    Around(next) => { return next(value); }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                }
                @Noop fn work(value: Int32): Int32 { return value; }
            "#,
            setup: "",
            invocation: "work(index)",
            expected: triangular,
        },
        Case {
            name: "around_single_capture",
            declarations: r#"
                fn dec Add(amount: Int32) {
                    function(target) {
                        match target.transform {
                            Wrap(wrapper) => {
                                match target.wrap {
                                    Around(next) => { return next(value) + amount; }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                }
                @Add(1) fn work(value: Int32): Int32 { return value; }
            "#,
            setup: "",
            invocation: "work(index)",
            expected: triangular + CALLS as i64,
        },
        Case {
            name: "around_repeatable_two_layers",
            declarations: r#"
                repeatable fn dec Add(amount: Int32) {
                    function(target) {
                        match target.transform {
                            Wrap(wrapper, applications) => {
                                match target.wrap {
                                    Around(next) => { return next(value) + amount; }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                }
                @Add(1) @Add(2) fn work(value: Int32): Int32 { return value; }
            "#,
            setup: "",
            invocation: "work(index)",
            expected: triangular + 3 * CALLS as i64,
        },
        Case {
            name: "around_generic",
            declarations: r#"
                fn dec GenericNoop() {
                    function(target) {
                        match target.transform {
                            Wrap(wrapper) => {
                                match target.wrap {
                                    Around(next) => { return next(value); }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                }
                @GenericNoop fn identity<T>(value: T): T { return value; }
            "#,
            setup: "",
            invocation: "identity<Int32>(index)",
            expected: triangular,
        },
        Case {
            name: "plain_variadic_method",
            declarations: "class Service { first(...values: Int32): Int32 { return values[0]; } }",
            setup: "inmut service: Service = Service();",
            invocation: "service.first(index)",
            expected: triangular,
        },
        Case {
            name: "around_variadic_method",
            declarations: r#"
                fn dec Spread() {
                    method(target) {
                        match target.transform {
                            Wrap(wrapper) => {
                                match target.wrap {
                                    Around(next) => { return next(...values); }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                }
                class Service {
                    @Spread first(...values: Int32): Int32 { return values[0]; }
                }
            "#,
            setup: "inmut service: Service = Service();",
            invocation: "service.first(index)",
            expected: triangular,
        },
        Case {
            name: "plain_statements",
            declarations: "fn work(value: Int32): Int32 { mut result: Int32 = value; if value < 0 { result = 0; } return result; }",
            setup: "",
            invocation: "work(index)",
            expected: triangular,
        },
        Case {
            name: "around_forward_stored_result",
            declarations: "fn dec Wrapped() { function(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Around(next) => { inmut result: Int32 = next(...); return result; } _ => {} } } _ => {} } } } @Wrapped fn work(value: Int32): Int32 { mut result: Int32 = value; if value < 0 { result = 0; } return result; }",
            setup: "",
            invocation: "work(index)",
            expected: triangular,
        },
        Case {
            name: "around_forward_branch",
            declarations: "fn dec Wrapped() { function(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Around(next) => { if value < 0 { return 0; } return next(...); } _ => {} } } _ => {} } } } @Wrapped fn work(value: Int32): Int32 { mut result: Int32 = value; if value < 0 { result = 0; } return result; }",
            setup: "",
            invocation: "work(index)",
            expected: triangular,
        },
        Case {
            name: "before_beside_around",
            declarations: "fn dec Wrapped() { function(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Around(next) => { inmut result: Int32 = next(...); return result; } _ => {} } } _ => {} } } } fn dec First() { function(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Before() => { inmut seen: Int32 = value; } _ => {} } } _ => {} } } } @First @Wrapped fn work(value: Int32): Int32 { mut result: Int32 = value; if value < 0 { result = 0; } return result; }",
            setup: "",
            invocation: "work(index)",
            expected: triangular,
        },
    ]
}

fn source(case: &Case) -> String {
    format!(
        r#"import {{ stdout }} from std.io;
{}
fn main(): Void {{
    {}
    mut total: Int64 = 0;
    for index in 0..{} {{ total = total + ({} as Int64); }}
    stdout.println(total.to_string());
}}
main();
"#,
        case.declarations, case.setup, CALLS, case.invocation
    )
}

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort_unstable();
    values[values.len() / 2]
}

fn run(executable: &Path, expected: i64, case_name: &str) -> Duration {
    let start = Instant::now();
    let output = Command::new(executable)
        .output()
        .expect("execute compiled benchmark case");
    let elapsed = start.elapsed();
    assert!(
        output.status.success(),
        "benchmark executable `{case_name}` failed with {}:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("benchmark output is UTF-8"),
        format!("{expected}\n")
    );
    elapsed
}

fn run_with_allocation_stats(executable: &Path, expected: i64, case_name: &str) -> u64 {
    let output = Command::new(executable)
        .env("ZIRK_ALLOC_STATS", "1")
        .output()
        .expect("execute allocation-instrumented benchmark case");
    assert!(
        output.status.success(),
        "allocation benchmark `{case_name}` failed with {}:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("benchmark output is UTF-8"),
        format!("{expected}\n")
    );
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .find_map(|line| {
            line.strip_prefix("ZIRK_RUNTIME_STATS gc_managed_objects_allocated=")?
                .parse::<u64>()
                .ok()
        })
        .unwrap_or_else(|| panic!("{case_name} emitted no validated GC allocation counter"))
}

#[test]
#[ignore = "opt-in release benchmark for wrapper overhead and package artifact timings"]
fn benchmark_decorator_runtime_and_zpkg_costs() {
    let _runtime_archive = RuntimeArchiveCopy::expose_to_cli();
    let temp = TempDir::new();
    let mut report = Vec::new();
    for case in cases() {
        let source_path = temp.0.join(format!("{}.zrk", case.name));
        fs::write(&source_path, source(&case)).expect("write benchmark source");
        let mut diagnostics = zirk_diagnostics::DiagnosticSink::default();
        let frontend = zirk_cli::frontend::run_frontend(&source_path, &mut diagnostics)
            .unwrap_or_else(|| panic!("{} frontend diagnostics: {diagnostics:?}", case.name));
        let module = zirk_ir::lower(&frontend.program, &frontend.checked);
        let (callable_allocation_sites, capturing_callable_sites) = module
            .functions
            .iter()
            .flat_map(|function| &function.blocks)
            .flat_map(|block| &block.instructions)
            .filter(|instruction| {
                matches!(instruction.kind, zirk_ir::InstKind::MakeCallable { .. })
            })
            .fold((0usize, 0usize), |(total, capturing), instruction| {
                let has_captures = match instruction.ty {
                    zirk_ir::IrType::Callable(id) => module
                        .closures
                        .get(id as usize)
                        .is_some_and(|layout| !layout.captures.is_empty()),
                    _ => false,
                };
                (total + 1, capturing + usize::from(has_captures))
            });
        let output_dir = temp.0.join(format!("bin-{}", case.name));
        let compile_start = Instant::now();
        let compilation = zirk_cli::driver::compile_with_optimization(
            &source_path,
            &output_dir,
            zirk_cli::driver::CodegenOptimizationLevel::Aggressive,
        );
        let executable = compilation.executable.unwrap_or_else(|| {
            panic!(
                "{} compilation diagnostics: {:?}",
                case.name, compilation.sink
            )
        });
        let compile_link = compile_start.elapsed();
        let code_size = fs::metadata(&executable)
            .expect("read executable size")
            .len();
        let warmup = run(&executable, case.expected, case.name);
        let mut samples = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            samples.push(run(&executable, case.expected, case.name));
        }
        let mut allocation_samples = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            allocation_samples.push(run_with_allocation_stats(
                &executable,
                case.expected,
                case.name,
            ));
        }
        let min = samples.iter().min().copied().expect("timing samples");
        let max = samples.iter().max().copied().expect("timing samples");
        let median_duration = median(samples.clone());
        allocation_samples.sort_unstable();
        let allocation_min = allocation_samples[0];
        let allocation_median = allocation_samples[allocation_samples.len() / 2];
        let allocation_max = allocation_samples[allocation_samples.len() - 1];
        report.push(format!(
            "BENCH case={} calls={} make_callable_ir_sites={} capturing_make_callable_ir_sites={} gc_managed_object_allocations_min={} gc_managed_object_allocations_median={} gc_managed_object_allocations_max={} executable_bytes={} compile_link_ns={} samples={} warmup_ns={} min_ns={} median_ns={} max_ns={} median_executable_ns_per_iteration={}",
            case.name,
            CALLS,
            callable_allocation_sites,
            capturing_callable_sites,
            allocation_min,
            allocation_median,
            allocation_max,
            code_size,
            compile_link.as_nanos(),
            SAMPLES,
            warmup.as_nanos(),
            min.as_nanos(),
            median_duration.as_nanos(),
            max.as_nanos(),
            median_duration.as_nanos() / CALLS as u128,
        ));
    }

    let package = temp.0.join("artifact-package");
    fs::create_dir_all(package.join("src")).expect("create artifact package source");
    fs::write(
        package.join(".zkinit"),
        "project { name: \"bench.decorators\"; version: \"0.1.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\n",
    )
    .expect("write benchmark package manifest");
    fs::write(
        package.join("src/package.zrk"),
        "package bench.decorators;\nshare mod api from \"./api\";",
    )
    .expect("write package module root");
    fs::write(
        package.join("src/api.zrk"),
        r#"fn dec Noop() {
    function(target) {
        match target.transform {
            Wrap(wrapper) => {
                match target.wrap {
                    Around(next) => { return next(value); }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
@Noop share fn identity<T>(value: T): T { return value; }
"#,
    )
    .expect("write decorated package module");
    let artifact = temp.0.join("decorators.zpkg");
    let compiler = env!("CARGO_BIN_EXE_zirk");
    let create_samples = timed_command_samples(SAMPLES, || {
        let output = Command::new(compiler)
            .args(["package", "create"])
            .arg(&package)
            .arg("--output")
            .arg(&artifact)
            .output()
            .expect("create benchmark package artifact");
        assert!(
            output.status.success(),
            "package creation failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    });
    let verify_samples = timed_command_samples(SAMPLES, || {
        let output = Command::new(compiler)
            .args(["package", "verify"])
            .arg(&artifact)
            .output()
            .expect("verify benchmark package artifact");
        assert!(
            output.status.success(),
            "package verification failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    });
    let artifact_client = temp.0.join("artifact-client");
    fs::create_dir_all(artifact_client.join("src")).expect("create artifact benchmark client");
    fs::write(
        artifact_client.join(".zkinit"),
        "project { name: \"bench.client\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n\
         dependencies { bench.decorators: { from: \"path:../decorators.zpkg\"; version: \"^0.1\"; } }\n",
    )
    .expect("write artifact benchmark client manifest");
    fs::write(
        artifact_client.join("src/main.zrk"),
        "import { identity } from bench.decorators::api;\n\
         fn main(): Void { inmut value: Int32 = identity<Int32>(7); }\n\
         main();",
    )
    .expect("write artifact benchmark client source");
    let install = Command::new(compiler)
        .arg("install")
        .current_dir(&artifact_client)
        .output()
        .expect("install artifact benchmark dependency");
    assert!(
        install.status.success(),
        "artifact benchmark install failed:\n{}",
        String::from_utf8_lossy(&install.stderr)
    );
    let import_link_samples = timed_command_samples(SAMPLES, || {
        let output = Command::new(compiler)
            .args(["build", "."])
            .current_dir(&artifact_client)
            .output()
            .expect("build artifact benchmark client");
        assert!(
            output.status.success(),
            "artifact import/link build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    });
    let create_min = create_samples.iter().min().unwrap().as_nanos();
    let create_median = median(create_samples.clone()).as_nanos();
    let create_max = create_samples.iter().max().unwrap().as_nanos();
    let verify_min = verify_samples.iter().min().unwrap().as_nanos();
    let verify_median = median(verify_samples.clone()).as_nanos();
    let verify_max = verify_samples.iter().max().unwrap().as_nanos();
    let import_link_min = import_link_samples.iter().min().unwrap().as_nanos();
    let import_link_median = median(import_link_samples.clone()).as_nanos();
    let import_link_max = import_link_samples.iter().max().unwrap().as_nanos();
    let rustc = Command::new("rustc")
        .arg("-Vv")
        .output()
        .expect("rustc -Vv");
    assert!(rustc.status.success(), "rustc -Vv failed");
    println!(
        "CONTEXT benchmark=decorator_runtime_and_zpkg_costs host={}-{} rustc=[{}] profile=release llvm_optimization=aggressive calls={CALLS} samples={SAMPLES} allocator=system",
        std::env::consts::OS,
        std::env::consts::ARCH,
        String::from_utf8_lossy(&rustc.stdout)
            .lines()
            .collect::<Vec<_>>()
            .join(";")
    );
    for line in report {
        println!("{line}");
    }
    println!(
        "BENCH artifact_create samples={SAMPLES} artifact_bytes={} min_ns={} median_ns={} max_ns={}",
        fs::metadata(&artifact).expect("artifact size").len(),
        create_min,
        create_median,
        create_max,
    );
    println!(
        "BENCH artifact_verify samples={SAMPLES} min_ns={} median_ns={} max_ns={}",
        verify_min, verify_median, verify_max,
    );
    println!(
        "BENCH artifact_import_link samples={SAMPLES} min_ns={} median_ns={} max_ns={}",
        import_link_min, import_link_median, import_link_max,
    );
}

fn timed_command_samples(samples: usize, mut action: impl FnMut()) -> Vec<Duration> {
    let mut timings = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        action();
        timings.push(start.elapsed());
    }
    timings
}

/// How compile time and executable size grow with the number of decorated
/// functions, with and without the wrapper.
#[test]
#[ignore = "opt-in release benchmark for the cost of many wrapper applications"]
fn benchmark_many_wrapper_applications() {
    let _runtime_archive = RuntimeArchiveCopy::expose_to_cli();
    let temp = TempDir::new();
    for applications in [1usize, 3, 100, 300, 1_000] {
        for decorated in [false, true] {
            let application = if decorated { "@Stored " } else { "" };
            let mut source = String::from(
                "import { stdout } from std.io;\nfn dec Stored() { function(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Around(next) => { inmut result: Int32 = next(...); return result + 1; } _ => {} } } _ => {} } } }\n",
            );
            let mut calls = String::new();
            for index in 0..applications {
                source.push_str(&format!(
                    "{application}fn work{index}(value: Int32): Int32 {{ return value + {index}; }}\n"
                ));
                calls.push_str(&format!("total = total + (work{index}(1) as Int64); "));
            }
            source.push_str(&format!(
                "fn main(): Void {{ mut total: Int64 = 0; {calls} stdout.println(total); }}\nmain();\n"
            ));
            let name = format!("many-{applications}-{decorated}");
            let path = temp.0.join(format!("{name}.zrk"));
            fs::write(&path, source).expect("write benchmark source");
            let start = Instant::now();
            let compilation = zirk_cli::driver::compile_with_optimization(
                &path,
                &temp.0.join(format!("bin-{name}")),
                zirk_cli::driver::CodegenOptimizationLevel::Aggressive,
            );
            let elapsed = start.elapsed();
            // One compilation has a limit for what its decorators generate.
            let Some(executable) = compilation.executable else {
                let message = &compilation.sink.diagnostics()[0].message;
                println!(
                    "BENCH applications={applications} decorated={decorated} rejected={message}"
                );
                continue;
            };
            println!(
                "BENCH applications={applications} decorated={decorated} compile_link_ms={} executable_bytes={}",
                elapsed.as_millis(),
                fs::metadata(&executable).expect("executable size").len()
            );
            let total =
                applications * (applications + 1) / 2 + if decorated { applications } else { 0 };
            run(&executable, total as i64, &name);
        }
    }
}
