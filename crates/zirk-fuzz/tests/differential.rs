//! Comparison, reduction, and planted faults, over a small fixed set of
//! programs. Longer campaigns are run by hand.

#![cfg(unix)]

use std::path::{Path, PathBuf};

use zirk_fuzz::campaign::{Options, fault_campaign, reduce_finding, run};
use zirk_fuzz::compare::{FindingKind, judge};
use zirk_fuzz::engines::{Config, Engine, Scratch, check, interpret, run_all};
use zirk_fuzz::faults::{Fault, FaultKind};
use zirk_fuzz::generate::{self, generate};
use zirk_fuzz::program::{Program, Stmt};
use zirk_fuzz::reduce::reduce;

fn config() -> Config {
    let mut config = Config::new(PathBuf::from(env!("CARGO_BIN_EXE_zirk-fuzz")));
    config.run.memory = 256 << 20;
    config
}

fn case(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/cases")
        .join(name);
    std::fs::read_to_string(path).expect("read the prepared case")
}

fn fault(kind: FaultKind) -> Fault {
    Fault { kind, site: None }
}

#[test]
fn the_checker_accepts_a_fixed_set_of_seeds() {
    for seed in 0..12 {
        let program = generate(&generate::Config::new(seed, 20)).render();
        let refused = check(&config(), &program).expect("run the checker");
        assert_eq!(refused, None, "seed {seed}:\n{program}");
    }
}

#[test]
fn a_fixed_set_of_seeds_agrees_in_every_engine() {
    let options = Options {
        count: 4,
        max_reductions: 0,
        ..Options::default()
    };
    let summary = run(&config(), &options, |_| {})
        .expect("run the campaign; the runtime must be built: cargo build -p zirk-runtime");
    assert_eq!(summary.programs, 4);
    assert_eq!(summary.compared, 4, "{}", summary.render());
    assert!(summary.findings.is_empty(), "{}", summary.render());
}

#[test]
fn a_planted_addition_fault_is_a_difference() {
    let program = case("add.zrk");
    let clean = run_all(&config(), &program, None).expect("run");
    assert_eq!(judge(&clean), None);
    let faulted = run_all(&config(), &program, Some(fault(FaultKind::AddToSub))).expect("run");
    let finding = judge(&faulted).expect("a finding");
    assert_eq!(finding.kind, FindingKind::OutputDifference, "{finding:?}");
}

#[test]
fn checker_rejections_and_exit_differences_are_findings() {
    let refused = check(&config(), "inmut n: Int32 = \"no\";\n")
        .expect("run the checker")
        .expect("a rejection");
    let finding = judge(&[(Engine::Interpreter, refused)]).expect("a finding");
    assert_eq!(finding.kind, FindingKind::Rejected);
    assert!(finding.detail.contains("E0403"), "{finding:?}");

    // The planted fault turns a remainder into an addition, so the guard of a
    // failing index no longer holds and only the interpreter fails.
    let program = "\
import { println } from std.io::stdout;
import { List } from std.collections;

inmut xs: List<Int32> = [1, 2, 3];
mut at: Int32 = 8;
println(xs[at % 3]);
";
    let faulted = run_all(&config(), program, Some(fault(FaultKind::RemToAdd))).expect("run");
    let finding = judge(&faulted).expect("a finding");
    assert_eq!(finding.kind, FindingKind::ExitDifference, "{finding:?}");
}

/// Compares the interpreter with and without a fault, which needs no build.
fn difference(config: &Config, program: &Program, fault: Fault) -> Option<FindingKind> {
    let scratch = Scratch::new().expect("a temporary directory");
    let source = scratch.path().join("program.zrk");
    std::fs::write(&source, program.render()).expect("write the program");
    let run = |fault| {
        interpret(config, scratch.path(), &source, fault)
            .expect("interpret")
            .0
    };
    judge(&[
        (Engine::Default, run(None)),
        (Engine::Interpreter, run(Some(fault))),
    ])
    .map(|finding| finding.kind)
}

#[test]
fn a_large_failure_is_reduced_and_keeps_its_kind() {
    let mut program = generate(&generate::Config::new(3, 24));
    // One statement that the fault is certain to change, among many others.
    program.main.push(Stmt::text("println(6 * 7);"));
    let fault = fault(FaultKind::MulToAdd);
    let config = config();
    let kind = difference(&config, &program, fault).expect("the fault shows");
    let reduced = reduce(&program, 60, |candidate| {
        difference(&config, candidate, fault) == Some(kind)
    });
    assert_eq!(difference(&config, &reduced.program, fault), Some(kind));
    assert!(reduced.attempts <= 60);
    assert!(
        reduced.program.lines() * 2 < program.lines(),
        "{} lines to {}:\n{}",
        program.lines(),
        reduced.program.lines(),
        reduced.program.render()
    );
}

#[test]
fn a_finding_is_reduced_through_all_engines() {
    let program = Program {
        items: Vec::new(),
        main: vec![
            Stmt::text("inmut unused: Int32 = 5;"),
            Stmt::text("println(6 * 7);"),
        ],
    };
    let fault = Some(fault(FaultKind::MulToAdd));
    let (reduced, _) = reduce_finding(&config(), &program, fault, 3)
        .expect("reduce")
        .expect("a finding");
    assert_eq!(reduced.main, vec![Stmt::text("println(6 * 7);")]);
}

#[test]
fn arithmetic_comparison_and_branch_faults_are_detected() {
    let options = Options {
        count: 4,
        ..Options::default()
    };
    let results = fault_campaign(&config(), &options, 3).expect("plant faults");
    for kind in [
        FaultKind::AddToSub,
        FaultKind::RemToAdd,
        FaultKind::LessToLessEqual,
        FaultKind::SwapBranch,
    ] {
        let result = results.get(kind.name()).unwrap_or_else(|| {
            panic!("no site for {}", kind.name());
        });
        assert!(!result.detected.is_empty(), "{}: {result:?}", kind.name());
    }
}
