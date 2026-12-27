//! Runs many seeds and summarizes what was found.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::compare::{FindingKind, describe, judge, unsupported};
use crate::defects::Defect;
use crate::engines::{Config, Engine, Error, Outcome, check, run_all};
use crate::faults::Fault;
use crate::generate::{self, GENERATOR_VERSION, generate};
use crate::program::Program;
use crate::reduce::reduce;

#[derive(Debug, Clone)]
pub struct Options {
    pub start: u64,
    pub count: u64,
    pub size: usize,
    pub avoid: Vec<Defect>,
    /// Variants a finding may be reduced with; 0 turns reduction off.
    pub max_reductions: usize,
    /// Where findings are written.
    pub out: Option<PathBuf>,
    /// Programs run at the same time.
    pub jobs: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            start: 0,
            count: 10,
            size: 20,
            avoid: crate::defects::KNOWN_DEFECTS.to_vec(),
            max_reductions: 200,
            out: None,
            jobs: 1,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Found {
    pub seed: u64,
    pub kind: FindingKind,
    pub signature: String,
    pub detail: String,
    pub program: Program,
    pub outcomes: Vec<(Engine, Outcome)>,
    pub reduced: Option<Program>,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub programs: u64,
    /// All engines ran the program.
    pub compared: u64,
    pub unsupported: u64,
    pub rejected: u64,
    pub different: u64,
    pub unsupported_reasons: BTreeMap<String, u64>,
    /// In seed order.
    pub findings: Vec<Found>,
}

impl Summary {
    pub fn render(&self) -> String {
        let mut out = format!(
            "programs: {}\ncompared by all engines: {}\nunsupported by an engine: {}\n\
             rejected by the checker: {}\nwith a finding: {}\n",
            self.programs, self.compared, self.unsupported, self.rejected, self.different
        );
        for (reason, count) in &self.unsupported_reasons {
            let _ = writeln!(out, "  unsupported x{count}: {reason}");
        }
        let mut groups: BTreeMap<(FindingKind, &str), Vec<u64>> = BTreeMap::new();
        for found in &self.findings {
            groups
                .entry((found.kind, &found.signature))
                .or_default()
                .push(found.seed);
        }
        for ((kind, signature), seeds) in groups {
            let _ = writeln!(out, "  {} seeds {seeds:?} {signature}", kind.name());
        }
        out
    }
}

fn config_for(options: &Options, seed: u64) -> generate::Config {
    generate::Config {
        seed,
        size: options.size,
        avoid: options.avoid.clone(),
    }
}

/// What the comparison says about one program text.
fn examine(
    config: &Config,
    text: &str,
    fault: Option<Fault>,
) -> Result<Vec<(Engine, Outcome)>, Error> {
    run_all(config, text, fault)
}

/// Shrinks a failing program, keeping the kind and signature of its finding.
pub fn reduce_finding(
    config: &Config,
    program: &Program,
    fault: Option<Fault>,
    max_attempts: usize,
) -> Result<Option<(Program, usize)>, Error> {
    let Some(finding) = judge(&examine(config, &program.render(), fault)?) else {
        return Ok(None);
    };
    let mut failed = None;
    let reduced = reduce(program, max_attempts, |candidate| {
        if failed.is_some() {
            return false;
        }
        let text = candidate.render();
        // A checker-only finding needs no engine.
        let outcomes = if finding.kind == FindingKind::Rejected {
            check(config, &text).map(|outcome| {
                outcome
                    .map(|outcome| (Engine::Interpreter, outcome))
                    .into_iter()
                    .collect()
            })
        } else {
            examine(config, &text, fault)
        };
        match outcomes {
            Ok(outcomes) => judge(&outcomes).is_some_and(|other| {
                other.kind == finding.kind && other.signature == finding.signature
            }),
            Err(error) => {
                failed = Some(error);
                false
            }
        }
    });
    match failed {
        Some(error) => Err(error),
        None => Ok(Some((reduced.program, reduced.attempts))),
    }
}

fn one(config: &Config, options: &Options, seed: u64, summary: &mut Summary) -> Result<(), Error> {
    let program = generate(&config_for(options, seed));
    let outcomes = examine(config, &program.render(), None)?;
    summary.programs += 1;
    if let Some(reason) = unsupported(&outcomes) {
        summary.unsupported += 1;
        *summary.unsupported_reasons.entry(reason).or_default() += 1;
    } else if outcomes
        .iter()
        .all(|(_, outcome)| matches!(outcome, Outcome::Ran { .. }))
    {
        summary.compared += 1;
    }
    let Some(finding) = judge(&outcomes) else {
        return Ok(());
    };
    summary.different += 1;
    if finding.kind == FindingKind::Rejected {
        summary.rejected += 1;
    }
    let reduced = if options.max_reductions > 0 {
        reduce_finding(config, &program, None, options.max_reductions)?.map(|(program, _)| program)
    } else {
        None
    };
    summary.findings.push(Found {
        seed,
        kind: finding.kind,
        signature: finding.signature,
        detail: finding.detail,
        program,
        outcomes,
        reduced,
    });
    Ok(())
}

fn save(options: &Options, found: &Found) -> std::io::Result<()> {
    let Some(out) = &options.out else {
        return Ok(());
    };
    std::fs::create_dir_all(out)?;
    let stem = format!("seed-{}", found.seed);
    std::fs::write(out.join(format!("{stem}.zrk")), found.program.render())?;
    if let Some(reduced) = &found.reduced {
        std::fs::write(out.join(format!("{stem}.reduced.zrk")), reduced.render())?;
    }
    std::fs::write(
        out.join(format!("{stem}.txt")),
        format!(
            "generator {GENERATOR_VERSION}, seed {}, size {}\n{}: {}\n{}",
            found.seed,
            options.size,
            found.kind.name(),
            found.detail,
            describe(&found.outcomes)
        ),
    )
}

/// Runs the seeds of `options`. `progress` is told about each finding.
pub fn run(
    config: &Config,
    options: &Options,
    progress: impl Fn(&Found) + Sync,
) -> Result<Summary, Error> {
    let next = AtomicU64::new(0);
    let total = Mutex::new(Summary::default());
    let failure = Mutex::new(None);
    let work = || {
        while failure.lock().expect("no panic while locked").is_none() {
            let index = next.fetch_add(1, Ordering::SeqCst);
            if index >= options.count {
                break;
            }
            let mut part = Summary::default();
            let result = one(config, options, options.start + index, &mut part).and_then(|()| {
                for found in &part.findings {
                    save(options, found)?;
                    progress(found);
                }
                Ok(())
            });
            if let Err(error) = result {
                *failure.lock().expect("no panic while locked") = Some(error);
                break;
            }
            let mut total = total.lock().expect("no panic while locked");
            total.programs += part.programs;
            total.compared += part.compared;
            total.unsupported += part.unsupported;
            total.rejected += part.rejected;
            total.different += part.different;
            for (reason, count) in part.unsupported_reasons {
                *total.unsupported_reasons.entry(reason).or_default() += count;
            }
            total.findings.append(&mut part.findings);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..options.jobs.max(1) {
            scope.spawn(work);
        }
        work();
    });
    if let Some(error) = failure.into_inner().expect("no panic while locked") {
        return Err(error);
    }
    let mut summary = total.into_inner().expect("no panic while locked");
    summary.findings.sort_by_key(|found| found.seed);
    Ok(summary)
}

/// Where each kind of fault was noticed over some seeds.
#[derive(Debug, Default, Clone)]
pub struct FaultResult {
    /// Faulted runs the comparison reports as a finding, as (seed, site).
    pub detected: Vec<(u64, usize)>,
    /// Faulted runs with the same outcome.
    pub undetected: Vec<(u64, usize)>,
    /// Faulted runs that hit a limit of the interpreter, which the
    /// comparison counts as unsupported rather than as a finding.
    pub stopped: Vec<(u64, usize)>,
}

/// Plants each kind of fault at `sites_per_seed` sites of every seed's program
/// and compares with the unchanged interpreter.
pub fn fault_campaign(
    config: &Config,
    options: &Options,
    sites_per_seed: usize,
) -> Result<BTreeMap<&'static str, FaultResult>, Error> {
    use crate::engines::{Scratch, interpret};
    use crate::faults::FaultKind;
    let mut results = BTreeMap::new();
    for seed in options.start..options.start + options.count {
        let text = generate(&config_for(options, seed)).render();
        let scratch = Scratch::new()?;
        let source = scratch.path().join("program.zrk");
        std::fs::write(&source, &text)?;
        let (clean, _) = interpret(config, scratch.path(), &source, None)?;
        if !matches!(clean, Outcome::Ran { .. }) {
            continue;
        }
        for kind in FaultKind::ALL {
            // The first run also says how many sites there are.
            let mut site = 0;
            let mut tried = 0;
            while tried < sites_per_seed {
                let fault = Fault {
                    kind,
                    site: Some(site),
                };
                let (faulted, sites) = interpret(config, scratch.path(), &source, Some(fault))?;
                if site >= sites {
                    break;
                }
                let result: &mut FaultResult = results.entry(kind.name()).or_default();
                let both = [
                    (Engine::Default, clean.clone()),
                    (Engine::Interpreter, faulted),
                ];
                if judge(&both).is_some() {
                    result.detected.push((seed, site));
                } else if unsupported(&both).is_some() {
                    result.stopped.push((seed, site));
                } else {
                    result.undetected.push((seed, site));
                }
                tried += 1;
                // Spread over the program rather than taking its start.
                site += (sites / sites_per_seed).max(1);
                if site >= sites {
                    break;
                }
            }
        }
    }
    Ok(results)
}
