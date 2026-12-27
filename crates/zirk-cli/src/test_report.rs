//! What `zirk test` found, written for a person, as JSON, or as JUnit XML.
//!
//! Every text in a report may come from the program under test, so each format
//! escapes what a terminal or a parser would act on.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use zirk_runtime_core::display::escape_display;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Passed,
    Failed,
    /// Failed after the runtime refused it an operation.
    Denied,
    Crashed,
    TimedOut,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Passed => "passed",
            Status::Failed => "failed",
            Status::Denied => "permission_denied",
            Status::Crashed => "crashed",
            Status::TimedOut => "timed_out",
        }
    }
}

#[derive(Debug, Default)]
pub struct Failure {
    pub message: String,
    pub location: String,
    pub actual: String,
    pub expected: String,
}

/// What a benchmark measured.
#[derive(Debug, Clone, PartialEq)]
pub struct Samples {
    /// Calls timed together in each sample.
    pub iterations: u64,
    /// Nanoseconds per call of each sample, as taken.
    pub nanos: Vec<f64>,
}

impl Samples {
    pub fn parse(iterations: &str, nanos: &str) -> Option<Self> {
        let nanos = nanos
            .split(',')
            .map(|sample| {
                sample
                    .parse()
                    .ok()
                    .filter(|sample: &f64| sample.is_finite())
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            iterations: iterations.parse().ok()?,
            nanos,
        })
    }
}

#[derive(Debug)]
pub struct CaseReport {
    pub name: String,
    pub tags: Vec<String>,
    pub status: Status,
    pub duration: Duration,
    pub failure: Option<Failure>,
    /// `capability resource` for each operation the runtime refused.
    pub denials: Vec<String>,
    /// Refusals beyond the ones listed.
    pub denials_omitted: u64,
    pub stdout: String,
    pub stderr: String,
    /// What the runner did for the case, such as writing a snapshot.
    pub notes: Vec<String>,
    pub samples: Option<Samples>,
}

#[derive(Debug)]
pub struct FileReport {
    pub path: PathBuf,
    pub discovered: usize,
    pub cases: Vec<CaseReport>,
    /// Why the file as a whole failed, when no single case accounts for it.
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub discovered: usize,
    pub selected: usize,
    pub passed: usize,
    pub failed: usize,
    pub denied: usize,
    pub crashed: usize,
    pub timed_out: usize,
    pub file_errors: usize,
}

pub fn summarize(files: &[FileReport]) -> Summary {
    let mut summary = Summary::default();
    for file in files {
        summary.discovered += file.discovered;
        summary.file_errors += usize::from(file.error.is_some());
        for case in &file.cases {
            summary.selected += 1;
            *match case.status {
                Status::Passed => &mut summary.passed,
                Status::Failed => &mut summary.failed,
                Status::Denied => &mut summary.denied,
                Status::Crashed => &mut summary.crashed,
                Status::TimedOut => &mut summary.timed_out,
            } += 1;
        }
    }
    summary
}

/// `text` with its lines kept and everything a terminal would act on escaped.
fn printable(text: &str, indent: &str) -> String {
    text.trim_end_matches('\n')
        .split('\n')
        .map(|line| format!("{indent}{}", escape_display(line.trim_end_matches('\r'))))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn human(files: &[FileReport], seed: Option<u64>) -> String {
    let mut out = String::new();
    for file in files {
        let path = file.path.display().to_string();
        let _ = writeln!(out, "{}", escape_display(&path));
        for case in &file.cases {
            let _ = writeln!(
                out,
                "  {} {} ({} ms)",
                case.status.name(),
                escape_display(&case.name),
                case.duration.as_millis()
            );
            for note in &case.notes {
                let _ = writeln!(out, "      {}", escape_display(note));
            }
            if case.status == Status::Passed {
                continue;
            }
            if let Some(failure) = &case.failure {
                let _ = writeln!(out, "{}", printable(&failure.message, "      "));
                // An assertion's message already ends with its location.
                let location = if failure.message.contains(&failure.location) {
                    ""
                } else {
                    &failure.location
                };
                for (label, value) in [
                    ("at", location),
                    ("expected", failure.expected.as_str()),
                    ("actual", failure.actual.as_str()),
                ] {
                    if !value.is_empty() {
                        let _ = writeln!(out, "      {label}: {}", escape_display(value));
                    }
                }
            }
            for denial in &case.denials {
                let _ = writeln!(out, "      denied: {}", escape_display(denial));
            }
            if case.denials_omitted > 0 {
                let _ = writeln!(
                    out,
                    "      denied: {} more not listed",
                    case.denials_omitted
                );
            }
            for (label, text) in [("stdout", &case.stdout), ("stderr", &case.stderr)] {
                if !text.is_empty() {
                    let _ = writeln!(out, "      {label}:\n{}", printable(text, "        "));
                }
            }
        }
        if let Some(error) = &file.error {
            let _ = writeln!(out, "{}", printable(error, "  error: "));
        }
    }
    let summary = summarize(files);
    if summary.selected == 0 && summary.file_errors == 0 {
        let _ = writeln!(out, "no tests selected ({} found)", summary.discovered);
    }
    let _ = write!(
        out,
        "{} selected of {}: {} passed, {} failed, {} denied, {} crashed, {} timed out, {} file errors",
        summary.selected,
        summary.discovered,
        summary.passed,
        summary.failed,
        summary.denied,
        summary.crashed,
        summary.timed_out,
        summary.file_errors,
    );
    if let Some(seed) = seed {
        let _ = write!(out, " (seed {seed})");
    }
    out.push('\n');
    out
}

pub fn json(files: &[FileReport], seed: Option<u64>) -> String {
    let summary = summarize(files);
    let files = files
        .iter()
        .map(|file| {
            let cases = file
                .cases
                .iter()
                .map(|case| {
                    json!({
                        "name": case.name,
                        "tags": case.tags,
                        "status": case.status.name(),
                        "duration_ms": case.duration.as_millis() as u64,
                        "failure": case.failure.as_ref().map(|failure| json!({
                            "message": failure.message,
                            "location": failure.location,
                            "actual": failure.actual,
                            "expected": failure.expected,
                        })),
                        "denials": case.denials,
                        "denials_omitted": case.denials_omitted,
                        "notes": case.notes,
                        "stdout": case.stdout,
                        "stderr": case.stderr,
                    })
                })
                .collect::<Vec<Value>>();
            json!({
                "path": file.path.to_string_lossy(),
                "error": file.error,
                "cases": cases,
            })
        })
        .collect::<Vec<Value>>();
    let report = json!({
        "seed": seed,
        "summary": {
            "discovered": summary.discovered,
            "selected": summary.selected,
            "passed": summary.passed,
            "failed": summary.failed,
            "permission_denied": summary.denied,
            "crashed": summary.crashed,
            "timed_out": summary.timed_out,
            "file_errors": summary.file_errors,
        },
        "files": files,
    });
    let mut out = terminal_safe_json(&report.to_string());
    out.push('\n');
    out
}

/// Serialized JSON with everything a terminal would act on written as `\u`
/// escapes, which keep the same values.
pub(crate) fn terminal_safe_json(json: &str) -> String {
    // JSON escapes the ASCII controls; the rest can only be inside a string.
    let mut out = String::with_capacity(json.len());
    for character in json.chars() {
        let mut buffer = [0; 4];
        let text: &str = character.encode_utf8(&mut buffer);
        if (character == '\u{7f}' || !character.is_ascii()) && escape_display(text) != text {
            for unit in character.encode_utf16(&mut [0; 2]) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        } else {
            out.push(character);
        }
    }
    out
}

/// XML text or attribute content. Characters XML cannot carry at all, and
/// those a terminal would act on, become visible escapes.
fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#9;"),
            '\\' => out.push('\\'),
            _ => {
                let mut buffer = [0; 4];
                out.push_str(&escape_display(character.encode_utf8(&mut buffer)));
            }
        }
    }
    out
}

pub fn junit(files: &[FileReport]) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites>\n");
    for file in files {
        let summary = summarize(std::slice::from_ref(file));
        let path = xml(&file.path.to_string_lossy());
        let _ = writeln!(
            out,
            "  <testsuite name=\"{path}\" tests=\"{}\" failures=\"{}\" errors=\"{}\">",
            summary.selected + summary.file_errors,
            summary.failed + summary.denied,
            summary.crashed + summary.timed_out + summary.file_errors,
        );
        for case in &file.cases {
            let _ = write!(
                out,
                "    <testcase classname=\"{path}\" name=\"{}\" time=\"{:.3}\">",
                xml(&case.name),
                case.duration.as_secs_f64(),
            );
            if case.status != Status::Passed {
                let element = match case.status {
                    Status::Failed | Status::Denied => "failure",
                    _ => "error",
                };
                let mut detail = String::new();
                if let Some(failure) = &case.failure {
                    detail = format!(
                        "{}\nat: {}\nexpected: {}\nactual: {}",
                        failure.message, failure.location, failure.expected, failure.actual
                    );
                }
                for denial in &case.denials {
                    let _ = write!(detail, "\ndenied: {denial}");
                }
                if case.denials_omitted > 0 {
                    let _ = write!(detail, "\ndenied: {} more not listed", case.denials_omitted);
                }
                let message = case
                    .failure
                    .as_ref()
                    .map_or(case.status.name(), |failure| &failure.message);
                let _ = write!(
                    out,
                    "<{element} type=\"{}\" message=\"{}\">{}</{element}>",
                    case.status.name(),
                    xml(message),
                    xml(&detail),
                );
            }
            if !case.stdout.is_empty() {
                let _ = write!(out, "<system-out>{}</system-out>", xml(&case.stdout));
            }
            if !case.stderr.is_empty() {
                let _ = write!(out, "<system-err>{}</system-err>", xml(&case.stderr));
            }
            out.push_str("</testcase>\n");
        }
        if let Some(error) = &file.error {
            let _ = writeln!(
                out,
                "    <testcase classname=\"{path}\" name=\"file\"><error type=\"file\" message=\"{}\"/></testcase>",
                xml(error),
            );
        }
        out.push_str("  </testsuite>\n");
    }
    out.push_str("</testsuites>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hostile() -> Vec<FileReport> {
        let text = "</system-out>\u{1b}[2J\u{0}\u{9b}\"&";
        vec![FileReport {
            path: PathBuf::from("a.spec.zrk"),
            discovered: 1,
            cases: vec![CaseReport {
                name: text.into(),
                tags: vec![],
                status: Status::Failed,
                duration: Duration::from_millis(1),
                failure: Some(Failure {
                    message: text.into(),
                    ..Failure::default()
                }),
                denials: vec![],
                denials_omitted: 0,
                stdout: text.into(),
                stderr: String::new(),
                notes: vec![text.into()],
                samples: None,
            }],
            error: None,
        }]
    }

    #[test]
    fn no_format_passes_program_text_through_raw() {
        let files = hostile();
        for report in [human(&files, None), json(&files, None), junit(&files)] {
            assert!(
                !report.chars().any(|c| c != '\n' && c.is_control()),
                "{report:?}"
            );
        }
        assert!(!junit(&files).contains("</system-out>\\u"));
        let parsed: Value = serde_json::from_str(&json(&files, None)).unwrap();
        assert_eq!(
            parsed["files"][0]["cases"][0]["name"],
            "</system-out>\u{1b}[2J\u{0}\u{9b}\"&"
        );
    }
}
