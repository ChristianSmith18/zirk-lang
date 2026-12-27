//! Compares what the engines did with one program.

use crate::engines::{Engine, Outcome, Stage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FindingKind {
    Rejected,
    InvalidIr,
    CompilerCrash,
    Timeout,
    MemoryLimit,
    OutputLimit,
    ExitDifference,
    OutputDifference,
}

impl FindingKind {
    pub fn name(self) -> &'static str {
        match self {
            FindingKind::Rejected => "rejected by the checker",
            FindingKind::InvalidIr => "invalid IR",
            FindingKind::CompilerCrash => "compiler crash",
            FindingKind::Timeout => "timeout",
            FindingKind::MemoryLimit => "memory limit",
            FindingKind::OutputLimit => "output limit",
            FindingKind::ExitDifference => "exit difference",
            FindingKind::OutputDifference => "output difference",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub kind: FindingKind,
    /// Groups findings that look like the same defect.
    pub signature: String,
    pub detail: String,
}

/// Removes numbers, so that messages about different values group together.
fn normalize(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() {
            if !out.ends_with('#') {
                out.push('#');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The part of a compiler message that names the problem.
fn signature(detail: &str) -> String {
    let start = detail
        .find("\"cause\":\"")
        .map(|at| at + "\"cause\":\"".len())
        .or_else(|| detail.find("panicked at"))
        .unwrap_or(0);
    normalize(&detail[start..]).chars().take(100).collect()
}

fn failure_of(engine: Engine, outcome: &Outcome) -> Option<Finding> {
    let (kind, signature, detail) = match outcome {
        Outcome::Rejected(detail) => (FindingKind::Rejected, signature(detail), detail.clone()),
        Outcome::InvalidIr(detail) => (FindingKind::InvalidIr, signature(detail), detail.clone()),
        Outcome::Crash(detail) => (
            FindingKind::CompilerCrash,
            signature(detail),
            detail.clone(),
        ),
        Outcome::TimedOut(stage) => (FindingKind::Timeout, at(*stage), String::new()),
        Outcome::MemoryExceeded(stage) => (FindingKind::MemoryLimit, at(*stage), String::new()),
        Outcome::OutputExceeded(stage) => (FindingKind::OutputLimit, at(*stage), String::new()),
        Outcome::Ran { .. } | Outcome::Unsupported(_) => return None,
    };
    Some(Finding {
        kind,
        signature,
        detail: format!("{}: {detail}", engine.name()),
    })
}

fn at(stage: Stage) -> String {
    format!("{stage:?}").to_lowercase()
}

/// The most important disagreement or failure, if any.
pub fn judge(outcomes: &[(Engine, Outcome)]) -> Option<Finding> {
    let failure = outcomes
        .iter()
        .filter_map(|(engine, outcome)| failure_of(*engine, outcome))
        .min_by_key(|finding| finding.kind);
    if failure.is_some() {
        return failure;
    }
    let ran: Vec<_> = outcomes
        .iter()
        .filter_map(|(engine, outcome)| match outcome {
            Outcome::Ran { stdout, exit } => Some((*engine, stdout, exit)),
            _ => None,
        })
        .collect();
    let (first, stdout, exit) = *ran.first()?;
    for &(engine, other_stdout, other_exit) in &ran[1..] {
        if other_exit != exit {
            let detail = format!(
                "{}: {exit:?}; {}: {other_exit:?}",
                first.name(),
                engine.name()
            );
            return Some(Finding {
                kind: FindingKind::ExitDifference,
                signature: normalize(&detail),
                detail,
            });
        }
        if other_stdout != stdout {
            let line = stdout
                .lines()
                .zip(other_stdout.lines())
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| stdout.lines().count().min(other_stdout.lines().count()));
            return Some(Finding {
                kind: FindingKind::OutputDifference,
                signature: String::new(),
                detail: format!(
                    "{} and {} differ from output line {}: {:?} against {:?}",
                    first.name(),
                    engine.name(),
                    line + 1,
                    stdout.lines().nth(line).unwrap_or("(nothing)"),
                    other_stdout.lines().nth(line).unwrap_or("(nothing)"),
                ),
            });
        }
    }
    None
}

/// Why some engine did not run the program, if one did not support it.
pub fn unsupported(outcomes: &[(Engine, Outcome)]) -> Option<String> {
    outcomes.iter().find_map(|(engine, outcome)| match outcome {
        Outcome::Unsupported(reason) => Some(format!("{}: {reason}", engine.name())),
        _ => None,
    })
}

/// A readable account of every engine's outcome.
pub fn describe(outcomes: &[(Engine, Outcome)]) -> String {
    outcomes
        .iter()
        .map(|(engine, outcome)| match outcome {
            Outcome::Ran { stdout, exit } => format!(
                "== {}: status {}{}\n{stdout}",
                engine.name(),
                exit.status,
                exit.failure
                    .as_ref()
                    .map_or_else(String::new, |failure| format!(" ({failure})"))
            ),
            other => format!("== {}: {other:?}\n", engine.name()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::Exit;

    fn ran(stdout: &str, status: i32) -> Outcome {
        Outcome::Ran {
            stdout: stdout.into(),
            exit: Exit {
                status,
                failure: None,
            },
        }
    }

    fn judged(default: Outcome) -> Option<FindingKind> {
        judge(&[
            (Engine::Interpreter, ran("1\n", 0)),
            (Engine::Default, default),
        ])
        .map(|finding| finding.kind)
    }

    #[test]
    fn each_kind_of_finding_has_its_case() {
        let cases = [
            (ran("1\n", 0), None),
            (ran("2\n", 0), Some(FindingKind::OutputDifference)),
            (ran("1\n", -11), Some(FindingKind::ExitDifference)),
            (
                Outcome::Rejected("E0403".into()),
                Some(FindingKind::Rejected),
            ),
            (
                Outcome::InvalidIr("E0508".into()),
                Some(FindingKind::InvalidIr),
            ),
            (
                Outcome::Crash("panicked at x.rs:1:2: no".into()),
                Some(FindingKind::CompilerCrash),
            ),
            (Outcome::TimedOut(Stage::Run), Some(FindingKind::Timeout)),
            (
                Outcome::MemoryExceeded(Stage::Compile),
                Some(FindingKind::MemoryLimit),
            ),
            (
                Outcome::OutputExceeded(Stage::Run),
                Some(FindingKind::OutputLimit),
            ),
            (Outcome::Unsupported("channel".into()), None),
        ];
        for (outcome, expected) in cases {
            assert_eq!(judged(outcome.clone()), expected, "{outcome:?}");
        }
    }

    #[test]
    fn an_unsupported_engine_is_counted_and_the_others_still_compared() {
        let outcomes = [
            (Engine::Interpreter, Outcome::Unsupported("channel".into())),
            (Engine::Default, ran("1\n", 0)),
            (Engine::Release, ran("2\n", 0)),
        ];
        assert_eq!(
            unsupported(&outcomes).as_deref(),
            Some("interpreter: channel")
        );
        assert_eq!(
            judge(&outcomes).map(|finding| finding.kind),
            Some(FindingKind::OutputDifference)
        );
    }
}
