//! `zirk bench`: compile the benchmark files optimized, run each benchmark as
//! the test runner runs a case, and report what was measured with enough about
//! the machine and the build to tell whether two reports can be compared.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zirk_codegen_llvm::CodegenOptimizationLevel;
use zirk_runtime_core::test_protocol as protocol;
use zirk_sema::testing::{TestFileKind, test_file_kind};

use crate::test_child::{FileRun, run_file};
use crate::test_command::{
    EXIT_FAILED, EXIT_INFRASTRUCTURE, EXIT_INVALID, EXIT_PASSED, Scratch, compile, discover, root,
};
use crate::test_report::{Status, terminal_safe_json};
use zirk_runtime_core::display::escape_display;

struct Options {
    file: Option<PathBuf>,
    tags: Vec<String>,
    json: bool,
    samples: Option<u32>,
    baseline: Option<PathBuf>,
    allow_different_environment: bool,
    /// In percent of the baseline median.
    max_regression: Option<f64>,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        file: None,
        tags: Vec::new(),
        json: false,
        samples: None,
        baseline: None,
        allow_different_environment: false,
        max_regression: None,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("`{arg}` needs a value"));
        match arg.as_str() {
            "--file" => options.file = Some(value()?.into()),
            "--tag" => options.tags.push(value()?.clone()),
            "--report" => {
                options.json = match value()?.as_str() {
                    "human" => false,
                    "json" => true,
                    other => return Err(format!("unknown report format `{other}`")),
                };
            }
            "--samples" => {
                let text = value()?;
                options.samples = Some(
                    text.parse()
                        .ok()
                        .filter(|samples| (1..=1000).contains(samples))
                        .ok_or_else(|| format!("`{text}` is not between 1 and 1000 samples"))?,
                );
            }
            "--baseline" => options.baseline = Some(value()?.into()),
            "--allow-different-environment" => options.allow_different_environment = true,
            "--max-regression" => {
                let text = value()?;
                options.max_regression = Some(
                    text.parse()
                        .ok()
                        .filter(|percent: &f64| percent.is_finite() && *percent >= 0.0)
                        .ok_or_else(|| format!("`{text}` is not a percentage"))?,
                );
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    if options.max_regression.is_some() && options.baseline.is_none() {
        return Err("`--max-regression` compares with `--baseline`".into());
    }
    Ok(options)
}

/// Where and with what a report was measured. No name of the machine or of its
/// user is in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Environment {
    zirk: String,
    /// The compiler that built the benchmarks, by the hash of its executable.
    build: String,
    profile: String,
    os: String,
    arch: String,
    cpu: String,
    cpus: usize,
}

#[cfg(target_os = "macos")]
fn cpu_model() -> Option<String> {
    let name = c"machdep.cpu.brand_string";
    let mut buffer = [0u8; 256];
    let mut length = buffer.len();
    // SAFETY: the buffer is as long as `length` says and the call writes no
    // further.
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    let text = std::ffi::CStr::from_bytes_until_nul(&buffer).ok()?;
    (status == 0).then(|| text.to_string_lossy().into_owned())
}

#[cfg(not(target_os = "macos"))]
fn cpu_model() -> Option<String> {
    let info = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    let line = info.lines().find(|line| line.starts_with("model name"))?;
    Some(line.split_once(':')?.1.trim().to_string())
}

fn environment() -> std::io::Result<Environment> {
    let compiler = std::fs::read(std::env::current_exe()?)?;
    let build = Sha256::digest(&compiler)
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(Environment {
        zirk: env!("CARGO_PKG_VERSION").into(),
        build,
        profile: "release".into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        cpu: cpu_model().unwrap_or_else(|| "unknown".into()),
        cpus: std::thread::available_parallelism().map_or(1, usize::from),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Benchmark {
    /// Relative to the project, so that two checkouts compare.
    file: String,
    name: String,
    status: String,
    /// Calls timed together in each sample.
    iterations: u64,
    samples: usize,
    median_ns: f64,
    min_ns: f64,
    max_ns: f64,
    /// The spread: a quarter of the samples are below `q1_ns` and a quarter
    /// above `q3_ns`.
    q1_ns: f64,
    q3_ns: f64,
    sample_ns: Vec<f64>,
    failure: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Report {
    environment: Environment,
    benchmarks: Vec<Benchmark>,
    /// Files that could not be compiled or run.
    errors: Vec<String>,
}

/// The value below which `fraction` of the ascending `sorted` lies.
fn quantile(sorted: &[f64], fraction: f64) -> f64 {
    let Some(last) = sorted.len().checked_sub(1) else {
        return 0.0;
    };
    let position = fraction * last as f64;
    let below = sorted[position.floor() as usize];
    let above = sorted[position.ceil() as usize];
    below + (above - below) * position.fract()
}

/// Runs one file's benchmarks, one at a time.
fn measure(
    path: &Path,
    shown: &str,
    output: &Path,
    options: &Options,
    interrupted: &AtomicBool,
    report: &mut Report,
) -> Result<bool, String> {
    let compiled = match compile(path, output, CodegenOptimizationLevel::Default) {
        Ok(compiled) => compiled,
        Err(error) => {
            report.errors.push(format!("{shown}: {error}"));
            return Ok(false);
        }
    };
    let cases = &compiled.registry.cases;
    let order = (0..)
        .zip(cases)
        .filter(|(_, case)| {
            options.tags.is_empty() || case.tags.iter().any(|tag| options.tags.contains(tag))
        })
        .map(|(number, _)| number)
        .collect();
    let token =
        crate::approvals::runtime_token_for_path(path).map_err(|error| error.to_string())?;
    let environment =
        crate::approvals::runtime_environment_for_path(path).map_err(|error| error.to_string())?;
    let command = || -> Command {
        let mut command = crate::driver::runtime_command(
            &compiled.executable,
            token.as_deref(),
            environment.as_ref(),
        );
        if let Some(samples) = options.samples {
            command.env(protocol::SAMPLES_VARIABLE, samples.to_string());
        }
        command
    };
    let outcome = run_file(
        &FileRun {
            command: &command,
            executable: &compiled.executable,
            cases,
            interrupted,
            suites: &compiled.registry.suites,
            snapshots: None,
        },
        order,
    )?;
    if let Some(error) = outcome.error {
        report.errors.push(format!("{shown}: {error}"));
    }
    for case in outcome.cases.into_values() {
        let mut failure = case.failure.map(|failure| failure.message);
        let mut status = case.status;
        let samples = case.samples;
        if status == Status::Passed && samples.is_none() {
            status = Status::Failed;
            failure = Some("the benchmark called no `bench.measure`".into());
        }
        let (iterations, taken) = samples.map_or((0, Vec::new()), |samples| {
            (samples.iterations, samples.nanos)
        });
        let mut sorted = taken.clone();
        sorted.sort_by(f64::total_cmp);
        report.benchmarks.push(Benchmark {
            file: shown.to_string(),
            name: case.name,
            status: status.name().into(),
            iterations,
            samples: sorted.len(),
            median_ns: quantile(&sorted, 0.5),
            min_ns: quantile(&sorted, 0.0),
            max_ns: quantile(&sorted, 1.0),
            q1_ns: quantile(&sorted, 0.25),
            q3_ns: quantile(&sorted, 0.75),
            sample_ns: taken,
            failure,
        });
    }
    Ok(true)
}

struct Comparison {
    lines: Vec<String>,
    regressed: bool,
}

/// How each median moved from the one of the same benchmark in `baseline`.
fn compare(report: &Report, baseline: &Report, limit: Option<f64>) -> Comparison {
    let mut comparison = Comparison {
        lines: Vec::new(),
        regressed: false,
    };
    if report.environment != baseline.environment {
        comparison.lines.push(format!(
            "warning: the baseline was measured by a different build or machine: {:?}",
            baseline.environment
        ));
    }
    for benchmark in &report.benchmarks {
        let before = baseline.benchmarks.iter().find(|before| {
            before.file == benchmark.file && before.name == benchmark.name && before.samples > 0
        });
        let name = format!("{}: {}", benchmark.file, benchmark.name);
        let Some(before) = before.filter(|before| before.median_ns > 0.0) else {
            comparison
                .lines
                .push(format!("{name}: not in the baseline"));
            continue;
        };
        if benchmark.samples == 0 {
            continue;
        }
        let change = (benchmark.median_ns / before.median_ns - 1.0) * 100.0;
        let over = limit.is_some_and(|limit| change > limit);
        comparison.regressed |= over;
        let mark = if over { " (over the limit)" } else { "" };
        comparison.lines.push(format!(
            "{name}: {change:+.1}% from {}{mark}",
            duration(before.median_ns)
        ));
    }
    comparison
}

fn duration(nanos: f64) -> String {
    match nanos {
        n if n < 1e3 => format!("{n:.2} ns"),
        n if n < 1e6 => format!("{:.2} us", n / 1e3),
        n if n < 1e9 => format!("{:.2} ms", n / 1e6),
        n => format!("{:.2} s", n / 1e9),
    }
}

fn human(report: &Report) -> String {
    let environment = &report.environment;
    let mut lines = vec![format!(
        "zirk {} ({}), {}, {} {}, {} x{}",
        environment.zirk,
        environment.build,
        environment.profile,
        environment.os,
        environment.arch,
        escape_display(&environment.cpu),
        environment.cpus
    )];
    for benchmark in &report.benchmarks {
        let name = format!(
            "{}: {}",
            escape_display(&benchmark.file),
            escape_display(&benchmark.name)
        );
        if let Some(failure) = &benchmark.failure {
            lines.push(format!(
                "{name}: {}: {}",
                benchmark.status,
                escape_display(failure)
            ));
        } else {
            lines.push(format!(
                "{name}: median {} (quartiles {} to {}, range {} to {}; {} samples of {} calls)",
                duration(benchmark.median_ns),
                duration(benchmark.q1_ns),
                duration(benchmark.q3_ns),
                duration(benchmark.min_ns),
                duration(benchmark.max_ns),
                benchmark.samples,
                benchmark.iterations
            ));
        }
    }
    if report.benchmarks.is_empty() && report.errors.is_empty() {
        lines.push("no benchmarks selected".into());
    }
    for error in &report.errors {
        lines.extend(error.lines().map(|line| escape_display(line).into_owned()));
    }
    lines.join("\n") + "\n"
}

fn json(report: &Report) -> Result<String, String> {
    let text = serde_json::to_string_pretty(report).map_err(|error| error.to_string())?;
    Ok(terminal_safe_json(&text))
}

/// Runs `zirk bench` with `args` and returns the process exit status.
pub fn run(args: &[String]) -> i32 {
    let options = match parse(args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("zirk bench: {message}");
            return EXIT_INVALID;
        }
    };
    match execute(&options) {
        Ok(status) => status,
        Err(message) => {
            eprintln!("zirk bench: {message}");
            EXIT_INFRASTRUCTURE
        }
    }
}

fn is_benchmark(path: &Path) -> bool {
    test_file_kind(path) == Some(TestFileKind::Benchmark)
}

fn execute(options: &Options) -> Result<i32, String> {
    let environment = environment().map_err(|error| error.to_string())?;
    let baseline = match &options.baseline {
        Some(path) => {
            let read = std::fs::read_to_string(path)
                .map_err(|error| error.to_string())
                .and_then(|text| {
                    serde_json::from_str::<Report>(&text).map_err(|error| error.to_string())
                });
            let baseline = match read {
                Ok(baseline) => baseline,
                Err(error) => {
                    eprintln!("zirk bench: `{}` is not a report: {error}", path.display());
                    return Ok(EXIT_INVALID);
                }
            };
            // Said before measuring, which takes a while.
            if baseline.environment != environment && !options.allow_different_environment {
                eprintln!(
                    "zirk bench: not comparing: the baseline was measured by a different build or machine\n  baseline: {:?}\n  here:     {environment:?}\nGive `--allow-different-environment` to compare them anyway.",
                    baseline.environment
                );
                return Ok(EXIT_INVALID);
            }
            Some(baseline)
        }
        None => None,
    };

    let project = root().map_err(|error| error.to_string())?;
    let paths = match &options.file {
        Some(file) if !is_benchmark(file) || !file.is_file() => {
            eprintln!(
                "zirk bench: `{}` is not a benchmark file: benchmarks live in `*.bench.zrk`",
                file.display()
            );
            return Ok(EXIT_INVALID);
        }
        Some(file) => vec![file.clone()],
        None => {
            let mut found = Vec::new();
            discover(&project, &is_benchmark, &mut found)
                .map_err(|error| format!("could not search `{}`: {error}", project.display()))?;
            found
        }
    };

    let interrupted = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&interrupted))
        .map_err(|error| error.to_string())?;
    let scratch = Scratch::create().map_err(|error| error.to_string())?;
    let mut report = Report {
        environment,
        benchmarks: Vec::new(),
        errors: Vec::new(),
    };
    let mut invalid = false;
    for (index, path) in paths.iter().enumerate() {
        if interrupted.load(Ordering::Relaxed) {
            return Ok(130);
        }
        let output = scratch.0.join(index.to_string());
        std::fs::create_dir(&output).map_err(|error| error.to_string())?;
        let full = std::path::absolute(path).map_err(|error| error.to_string())?;
        let shown = full
            .strip_prefix(&project)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned();
        invalid |= !measure(path, &shown, &output, options, &interrupted, &mut report)?;
    }
    drop(scratch);
    if interrupted.load(Ordering::Relaxed) {
        return Ok(130);
    }

    let comparison = baseline
        .as_ref()
        .map(|baseline| compare(&report, baseline, options.max_regression));
    if options.json {
        println!("{}", json(&report)?);
    } else {
        print!("{}", human(&report));
    }
    // Beside a JSON report, the comparison would not be JSON.
    for line in comparison.iter().flat_map(|comparison| &comparison.lines) {
        if options.json {
            eprintln!("{}", escape_display(line));
        } else {
            println!("{}", escape_display(line));
        }
    }

    let failed = !report.errors.is_empty()
        || report
            .benchmarks
            .iter()
            .any(|benchmark| benchmark.failure.is_some());
    let regressed = comparison.is_some_and(|comparison| comparison.regressed);
    Ok(if invalid {
        EXIT_INVALID
    } else if failed || regressed {
        EXIT_FAILED
    } else {
        EXIT_PASSED
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(median: f64) -> Report {
        Report {
            environment: Environment {
                zirk: "1".into(),
                build: "a".into(),
                profile: "release".into(),
                os: "os".into(),
                arch: "arch".into(),
                cpu: "cpu".into(),
                cpus: 1,
            },
            benchmarks: vec![Benchmark {
                file: "a.bench.zrk".into(),
                name: "a".into(),
                status: "passed".into(),
                iterations: 1,
                samples: 1,
                median_ns: median,
                min_ns: median,
                max_ns: median,
                q1_ns: median,
                q3_ns: median,
                sample_ns: vec![median],
                failure: None,
            }],
            errors: Vec::new(),
        }
    }

    #[test]
    fn timing_counts_only_against_a_given_limit() {
        let slower = report(200.0);
        let baseline = report(100.0);
        assert!(!compare(&slower, &baseline, None).regressed);
        assert!(!compare(&slower, &baseline, Some(150.0)).regressed);
        assert!(compare(&slower, &baseline, Some(50.0)).regressed);
    }

    #[test]
    fn a_comparison_across_environments_says_so() {
        let mut baseline = report(100.0);
        baseline.environment.cpu = "other".into();
        let lines = compare(&report(100.0), &baseline, None).lines;
        assert!(lines[0].contains("different build or machine"), "{lines:?}");
    }

    #[test]
    fn json_text_cannot_steer_a_terminal_and_reads_back() {
        let hostile = "a\u{1b}[2J\u{7f}\u{9b}\u{202e}\u{200b}\u{e0041}é\"\\\nz";
        let mut written = report(1.0);
        written.environment.cpu = hostile.into();
        written.benchmarks[0].file = hostile.into();
        written.benchmarks[0].name = hostile.into();
        written.benchmarks[0].failure = Some(hostile.into());
        written.errors.push(hostile.into());

        let text = json(&written).expect("serialize");
        for character in [
            '\u{1b}',
            '\u{7f}',
            '\u{9b}',
            '\u{202e}',
            '\u{200b}',
            '\u{e0041}',
        ] {
            assert!(!text.contains(character), "{character:?} in {text}");
        }
        let read: Report = serde_json::from_str(&text).expect("a baseline");
        assert_eq!(read.environment, written.environment);
        assert_eq!(read.benchmarks[0].name, hostile);
        assert_eq!(read.errors, written.errors);
        assert!(!compare(&written, &read, Some(0.0)).regressed);
    }

    #[test]
    fn quantiles_interpolate_between_samples() {
        let samples = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(quantile(&samples, 0.5), 2.5);
        assert_eq!(quantile(&samples, 0.25), 1.75);
        assert_eq!(quantile(&samples, 1.0), 4.0);
    }
}
