//! The command line of the differential testing tool.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use zirk_fuzz::campaign::{self, Options};
use zirk_fuzz::child;
use zirk_fuzz::compare::{describe, judge};
use zirk_fuzz::defects::Defect;
use zirk_fuzz::engines::{self, Config, Error};
use zirk_fuzz::faults::Fault;
use zirk_fuzz::generate::{self, generate};
use zirk_fuzz::process::{self, Invocation, Limits};

const HELP: &str = "\
Differential testing of generated Zirk programs.

usage: zirk-fuzz <command> [options]

commands:
  generate            print the program of --seed
  accept              ask the checker about --count programs
  campaign            compare --count programs in all engines
  run <file.zrk>      compare one program
  reduce <out.zrk>    shrink the finding of --seed (or of --fault on it)
  faults              plant faults in --count programs

options:
  --seed N, --start N     first seed (default 0)
  --count N               programs (default 10)
  --size N                top-level statements (default 20)
  --allow NAME            generate a construct with a known defect
  --fault KIND[:SITE]     plant a fault in what the interpreter runs
  --out DIR               write findings here
  --jobs N                programs at once (default 1)
  --attempts N            reduction variants per finding (default 200; 0: none)
  --sites N               fault sites per kind and program (default 3)
  --compile-seconds N, --compile-mb N, --run-seconds N, --run-mb N,
  --output-kb N           limits of each child process
  --prefix \"CMD ARGS\"     wrap every child process

Run from the repository after `cargo build -p zirk-fuzz -p zirk-runtime`.
";

struct Arguments {
    config: Config,
    options: Options,
    fault: Option<Fault>,
    sites: usize,
    paths: Vec<PathBuf>,
}

fn parse(args: &[String]) -> Result<Arguments, String> {
    let tool = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut parsed = Arguments {
        config: Config::new(tool),
        options: Options::default(),
        fault: None,
        sites: 3,
        paths: Vec::new(),
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if !arg.starts_with("--") {
            parsed.paths.push(arg.into());
            continue;
        }
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        let number = || -> Result<u64, String> {
            value.parse().map_err(|_| format!("{arg} needs a number"))
        };
        let config = &mut parsed.config;
        let options = &mut parsed.options;
        match arg.as_str() {
            "--seed" | "--start" => options.start = number()?,
            "--count" => options.count = number()?,
            "--size" => options.size = number()? as usize,
            "--jobs" => options.jobs = number()? as usize,
            "--attempts" => options.max_reductions = number()? as usize,
            "--sites" => parsed.sites = number()?.max(1) as usize,
            "--out" => options.out = Some(value.into()),
            "--fault" => parsed.fault = Some(value.parse()?),
            "--allow" => {
                let defect = Defect::ALL
                    .into_iter()
                    .find(|defect| defect.name() == value)
                    .ok_or_else(|| format!("unknown defect `{value}`"))?;
                options.avoid.retain(|other| *other != defect);
            }
            "--compile-seconds" => config.compile.time = Duration::from_secs(number()?),
            "--compile-mb" => config.compile.memory = number()? << 20,
            "--run-seconds" => config.run.time = Duration::from_secs(number()?),
            "--run-mb" => config.run.memory = number()? << 20,
            "--output-kb" => config.run.output = (number()? as usize) << 10,
            "--prefix" => config.prefix = value.split_whitespace().map(str::to_owned).collect(),
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    Ok(parsed)
}

fn program_config(options: &Options) -> generate::Config {
    generate::Config {
        seed: options.start,
        size: options.size,
        avoid: options.avoid.clone(),
    }
}

fn command(name: &str, args: Arguments) -> Result<u8, Error> {
    let Arguments {
        config,
        options,
        fault,
        sites,
        paths,
    } = args;
    Ok(match name {
        "generate" => {
            print!("{}", generate(&program_config(&options)).render());
            0
        }
        "accept" => {
            let mut accepted = 0;
            for seed in options.start..options.start + options.count {
                let program = generate(&generate::Config {
                    seed,
                    ..program_config(&options)
                });
                match engines::check(&config, &program.render())? {
                    None => accepted += 1,
                    Some(outcome) => println!("seed {seed}: {outcome:?}"),
                }
            }
            println!("accepted {accepted} of {}", options.count);
            u8::from(accepted != options.count)
        }
        "campaign" => {
            let summary = campaign::run(&config, &options, |found| {
                println!(
                    "seed {}: {}: {}",
                    found.seed,
                    found.kind.name(),
                    found.detail
                );
            })?;
            print!("{}", summary.render());
            u8::from(!summary.findings.is_empty())
        }
        "run" => {
            let path = paths
                .first()
                .ok_or_else(|| Error::Infrastructure("`run` needs a file".into()))?;
            let text = std::fs::read_to_string(path)?;
            let outcomes = engines::run_all(&config, &text, fault)?;
            print!("{}", describe(&outcomes));
            match judge(&outcomes) {
                Some(finding) => {
                    println!("finding: {}: {}", finding.kind.name(), finding.detail);
                    1
                }
                None => {
                    println!("no finding");
                    0
                }
            }
        }
        "reduce" => {
            let program = generate(&program_config(&options));
            match campaign::reduce_finding(&config, &program, fault, options.max_reductions)? {
                Some((reduced, attempts)) => {
                    let text = reduced.render();
                    match paths.first() {
                        Some(path) => std::fs::write(path, &text)?,
                        None => print!("{text}"),
                    }
                    println!(
                        "{} lines to {} in {attempts} attempts",
                        program.lines(),
                        reduced.lines()
                    );
                    0
                }
                None => {
                    println!("seed {} has no finding", options.start);
                    1
                }
            }
        }
        "faults" => {
            let results = campaign::fault_campaign(&config, &options, sites)?;
            for (kind, result) in &results {
                println!(
                    "{kind}: {} detected, {} stopped by an interpreter limit, \
                     {} undetected {:?}",
                    result.detected.len(),
                    result.stopped.len(),
                    result.undetected.len(),
                    result.undetected
                );
            }
            0
        }
        _ => {
            print!("{HELP}");
            2
        }
    })
}

/// The hidden commands the tool runs itself with.
fn internal(name: &str, args: &[OsString]) -> Option<i32> {
    let path = |index: usize| args.get(index).map(Path::new);
    Some(match name {
        "__check" => child::check(path(0)?),
        "__compile" => child::compile(
            path(0)?,
            path(1)?,
            args.get(2).is_some_and(|arg| arg == "--release"),
        ),
        "__interp" => {
            let fault = match args.get(1) {
                Some(text) => Some(text.to_str()?.parse().ok()?),
                None => None,
            };
            child::interpret(path(0)?, fault)
        }
        "__guard" => {
            let number = |index: usize| -> Option<u64> { args.get(index)?.to_str()?.parse().ok() };
            let limits = Limits {
                time: Duration::from_millis(number(0)?),
                memory: number(1)?,
                output: number(2)? as usize,
            };
            let invocation = Invocation {
                program: path(5)?.to_path_buf(),
                args: args[6..].to_vec(),
            };
            engines::guard(limits, number(3)? as u32, path(4)?, &invocation)
        }
        _ => return None,
    })
}

fn main() -> ExitCode {
    let raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    let name = raw.first().and_then(|arg| arg.to_str()).unwrap_or("help");
    if name.starts_with("__") {
        let code = internal(name, &raw[1..]).unwrap_or(2);
        return ExitCode::from(code as u8);
    }
    process::watch_interrupts();
    let args: Vec<String> = raw
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let arguments = match parse(&args) {
        Ok(arguments) => arguments,
        Err(error) => {
            eprintln!("zirk-fuzz: {error}");
            return ExitCode::from(2);
        }
    };
    match command(name, arguments) {
        Ok(code) => ExitCode::from(code),
        Err(Error::Interrupted) => ExitCode::from(130),
        Err(error) => {
            eprintln!("zirk-fuzz: {error}");
            ExitCode::from(2)
        }
    }
}
