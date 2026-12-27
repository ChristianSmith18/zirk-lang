//! The guide for agents in `skills/zirk/` is checked against the compiler.
//!
//! Every `zirk` block in it says what it is with a comment on the line above:
//!
//! - `<!-- zirk:run -->`: a program that runs; the next marked block,
//!   `<!-- zirk:output -->`, holds its exact standard output.
//! - `<!-- zirk:reject CODE... -->`: a program whose errors have exactly the
//!   listed codes.
//! - `<!-- zirk:file PATH -->`: a file the next program imports.
//! - `<!-- zirk:fragment -->`: not a program; nothing is checked.
//!
//! The tasks in `skills/zirk/evals/` are checked here too: each reference
//! solution passes its check and an empty program does not.

use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(600);
const WORD_LIMIT: usize = 4000;

#[derive(Debug, PartialEq)]
enum Kind {
    Run { expected: String },
    Reject { codes: BTreeSet<String> },
    Fragment,
}

#[derive(Debug)]
struct Block {
    /// Line of the opening fence, from one.
    line: usize,
    kind: Kind,
    source: String,
    /// Other files of the program, by relative path.
    files: Vec<(String, String)>,
}

/// Reads the marked blocks of one Markdown file. An error names the line.
fn read_blocks(markdown: &str) -> Result<Vec<Block>, String> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut blocks: Vec<Block> = Vec::new();
    let mut files = Vec::new();
    // A run block that still lacks its output.
    let mut running: Option<Block> = None;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let marker = line
            .strip_prefix("<!-- zirk:")
            .and_then(|rest| rest.strip_suffix(" -->"));
        if let Some(language) = line.strip_prefix("```") {
            if language == "zirk" {
                return Err(format!("line {}: a zirk block without a marker", index + 1));
            }
            let (_, after) = fence(&lines, index)?;
            index = after;
            continue;
        }
        let Some(marker) = marker else {
            if line.starts_with("<!-- zirk") {
                return Err(format!("line {}: malformed marker", index + 1));
            }
            index += 1;
            continue;
        };
        let at = index + 2;
        let (word, argument) = marker.split_once(' ').unwrap_or((marker, ""));
        let language = if word == "output" { "text" } else { "zirk" };
        let opening = lines.get(index + 1).copied().unwrap_or("");
        let fragment = word == "fragment";
        if !opening.starts_with("```") || (!fragment && opening != format!("```{language}")) {
            return Err(format!("line {at}: expected a ```{language} block"));
        }
        let (body, after) = fence(&lines, index + 1)?;
        index = after;
        if running.is_some() && word != "output" {
            return Err(format!("line {at}: the program above has no output block"));
        }
        let block = |kind, files| Block {
            line: at,
            kind,
            source: body.clone(),
            files,
        };
        match (word, argument) {
            ("run", "") => {
                let kind = Kind::Run {
                    expected: String::new(),
                };
                running = Some(block(kind, std::mem::take(&mut files)));
            }
            ("output", "") => {
                let Some(mut program) = running.take() else {
                    return Err(format!("line {at}: output without a program"));
                };
                program.kind = Kind::Run {
                    expected: body.clone(),
                };
                blocks.push(program);
            }
            ("reject", codes) if !codes.is_empty() => {
                let kind = Kind::Reject {
                    codes: codes.split_whitespace().map(str::to_owned).collect(),
                };
                blocks.push(block(kind, std::mem::take(&mut files)));
            }
            ("file", path) if !path.is_empty() => files.push((path.to_owned(), body.clone())),
            ("fragment", "") => blocks.push(block(Kind::Fragment, Vec::new())),
            _ => return Err(format!("line {}: unknown marker `{marker}`", at - 1)),
        }
    }
    if let Some(program) = running {
        return Err(format!(
            "line {}: the program has no output block",
            program.line
        ));
    }
    if !files.is_empty() {
        return Err("a `zirk:file` block is followed by no program".to_owned());
    }
    Ok(blocks)
}

/// The body of the fence that opens at `lines[open]`, and the index after it.
fn fence(lines: &[&str], open: usize) -> Result<(String, usize), String> {
    let mut body = String::new();
    for (index, line) in lines.iter().enumerate().skip(open + 1) {
        if *line == "```" {
            return Ok((body, index + 1));
        }
        body.push_str(line);
        body.push('\n');
    }
    Err(format!("line {}: unclosed block", open + 1))
}

/// A directory outside the repository, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("zirk-guide-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("scratch directory");
        Self(path)
    }

    fn write(&self, name: &str, contents: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("directories");
        fs::write(path, contents).expect("scratch file");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Outcome {
    success: bool,
    stdout: String,
    stderr: String,
}

/// Runs the compiler with no terminal and its own configuration directory.
fn zirk(directory: &Path, arguments: &[&str], stdin: &str) -> Result<Outcome, String> {
    // Files, not pipes, so a chatty program cannot block while being waited on.
    let stdout = directory.join(".stdout");
    let stderr = directory.join(".stderr");
    let mut child = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(arguments)
        .current_dir(directory)
        .env("XDG_CONFIG_HOME", directory.join(".config"))
        .stdin(Stdio::piped())
        .stdout(fs::File::create(&stdout).map_err(|error| error.to_string())?)
        .stderr(fs::File::create(&stderr).map_err(|error| error.to_string())?)
        .spawn()
        .map_err(|error| error.to_string())?;
    // Inputs are a few lines, so writing them cannot block; a program that
    // never reads them closes the pipe, which is not a failure.
    let _ = child
        .stdin
        .take()
        .expect("piped")
        .write_all(stdin.as_bytes());
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
        if started.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("`zirk {}` timed out", arguments.join(" ")));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let read =
        |path| String::from_utf8_lossy(&fs::read(path).unwrap_or_default()).replace("\r\n", "\n");
    Ok(Outcome {
        success: status.success(),
        stdout: read(&stdout),
        stderr: read(&stderr),
    })
}

/// The codes of the errors in a `--json` diagnostic report.
fn error_codes(outcome: &Outcome) -> Vec<String> {
    let report = [&outcome.stdout, &outcome.stderr]
        .into_iter()
        .find_map(|text| serde_json::from_str::<Vec<Value>>(text.trim()).ok())
        .unwrap_or_default();
    report
        .iter()
        .filter(|diagnostic| diagnostic["severity"] == "error")
        .filter_map(|diagnostic| diagnostic["code"].as_str().map(str::to_owned))
        .collect()
}

fn verify(block: &Block) -> Result<(), String> {
    if block.kind == Kind::Fragment {
        return Ok(());
    }
    let scratch = Scratch::new();
    for (path, contents) in &block.files {
        scratch.write(path, contents);
    }
    scratch.write("main.zrk", &block.source);
    match &block.kind {
        Kind::Run { expected } => {
            let outcome = zirk(&scratch.0, &["run", "main.zrk"], "")?;
            if !outcome.success {
                return Err(format!(
                    "the program failed\n{}{}",
                    outcome.stdout, outcome.stderr
                ));
            }
            if outcome.stdout != *expected {
                return Err(format!(
                    "expected:\n{expected}\nactual:\n{}",
                    outcome.stdout
                ));
            }
        }
        Kind::Reject { codes } => {
            let mut outcome = zirk(&scratch.0, &["check", "main.zrk", "--json"], "")?;
            // A few codes belong to compilation, which `check` does not reach.
            if outcome.success {
                outcome = zirk(&scratch.0, &["build", "main.zrk", "--json"], "")?;
            }
            let found: BTreeSet<String> = error_codes(&outcome).into_iter().collect();
            if outcome.success || found != *codes {
                return Err(format!(
                    "expected {codes:?}, found {found:?}\n{}{}",
                    outcome.stdout, outcome.stderr
                ));
            }
        }
        Kind::Fragment => {}
    }
    Ok(())
}

/// Verifies every block of one file, and names file and line on failure.
fn verify_markdown(name: &str, markdown: &str) -> Result<(), String> {
    let blocks = read_blocks(markdown).map_err(|error| format!("{name}: {error}"))?;
    for block in &blocks {
        verify(block).map_err(|error| format!("{name}:{}: {error}", block.line))?;
    }
    Ok(())
}

fn guide() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/zirk")
}

/// The main page and every reference, as `(name, contents)`.
fn pages() -> Vec<(String, String)> {
    let mut names = vec!["SKILL.md".to_owned()];
    let references = fs::read_dir(guide().join("references")).expect("references");
    for entry in references {
        let name = entry.expect("entry").file_name();
        names.push(format!("references/{}", name.to_string_lossy()));
    }
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let contents = fs::read_to_string(guide().join(&name)).expect("guide page");
            (format!("skills/zirk/{name}"), contents)
        })
        .collect()
}

/// Runs `check` over the items on a few threads and reports every failure.
fn all<T: Sync>(items: &[T], check: impl Fn(&T) -> Result<(), String> + Sync) {
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(2, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(4) {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(failure) = check(item) {
                        failures.lock().expect("failures").push(failure);
                    }
                }
            });
        }
    });
    let mut failures = failures.into_inner().expect("failures");
    failures.sort();
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn every_program_in_the_guide_behaves_as_shown() {
    let mut blocks = Vec::new();
    for (name, contents) in pages() {
        let found = read_blocks(&contents).unwrap_or_else(|error| panic!("{name}: {error}"));
        blocks.extend(found.into_iter().map(|block| (name.clone(), block)));
    }
    all(&blocks, |(name, block)| {
        verify(block).map_err(|error| format!("{name}:{}: {error}", block.line))
    });
}

#[test]
fn the_main_page_is_a_short_skill() {
    let main = fs::read_to_string(guide().join("SKILL.md")).expect("SKILL.md");
    let front = main
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .expect("frontmatter")
        .0;
    for field in ["name: zirk", "description: ", "license: Apache-2.0"] {
        assert!(front.lines().any(|line| line.starts_with(field)), "{field}");
    }
    let words = main.split_whitespace().count();
    assert!(words < WORD_LIMIT, "SKILL.md has {words} words");
}

/// Each code in the main page's table of habits is shown by a rejected program.
#[test]
fn the_table_of_habits_shows_only_demonstrated_codes() {
    let mut shown = Vec::new();
    for (name, contents) in pages() {
        for block in read_blocks(&contents).unwrap_or_else(|error| panic!("{name}: {error}")) {
            if let Kind::Reject { codes } = block.kind {
                shown.extend(codes);
            }
        }
    }
    let main = fs::read_to_string(guide().join("SKILL.md")).expect("SKILL.md");
    let mut rows = 0;
    for line in main.lines().filter(|line| line.starts_with('|')) {
        for cell in line.split('|').map(str::trim) {
            if cell.len() == 5 && cell.starts_with('E') && cell[1..].parse::<u32>().is_ok() {
                rows += 1;
                assert!(shown.iter().any(|code| code == cell), "{line}");
            }
        }
    }
    assert!(rows > 10, "the table of habits was not found");
}

struct Eval {
    name: String,
    stdin: String,
    stdout: String,
    source_contains: Vec<String>,
    solution: Vec<(String, String)>,
}

fn sources(root: &Path, directory: &Path, found: &mut Vec<(String, String)>) {
    for entry in fs::read_dir(directory).expect("solution") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            sources(root, &path, found);
        } else {
            let name = path.strip_prefix(root).expect("inside").to_string_lossy();
            let contents = fs::read_to_string(&path).expect("source");
            found.push((name.into_owned(), contents));
        }
    }
}

fn evals() -> Vec<Eval> {
    let mut evals = Vec::new();
    for entry in fs::read_dir(guide().join("evals")).expect("evals") {
        let directory = entry.expect("entry").path();
        if !directory.is_dir() {
            continue;
        }
        let name = directory
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        assert!(directory.join("task.md").is_file(), "{name}: no task.md");
        let check = fs::read_to_string(directory.join("check.json")).expect("check.json");
        let check: Value = serde_json::from_str(&check).expect("check.json is JSON");
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let mut solution = Vec::new();
        let root = directory.join("solution");
        sources(&root, &root, &mut solution);
        evals.push(Eval {
            stdin: text(&check["stdin"]),
            stdout: text(&check["stdout"]),
            source_contains: check["sourceContains"]
                .as_array()
                .map(|items| items.iter().map(text).collect())
                .unwrap_or_default(),
            solution,
            name,
        });
    }
    evals.sort_by(|left, right| left.name.cmp(&right.name));
    evals
}

/// The acceptance check of a task, as the evals README describes it.
fn passes(eval: &Eval, program: &[(String, String)]) -> Result<(), String> {
    for wanted in &eval.source_contains {
        if !program.iter().any(|(_, source)| source.contains(wanted)) {
            return Err(format!("the source does not use `{wanted}`"));
        }
    }
    let scratch = Scratch::new();
    for (path, contents) in program {
        scratch.write(path, contents);
    }
    let outcome = zirk(&scratch.0, &["run", "main.zrk"], &eval.stdin)?;
    if !outcome.success {
        return Err(format!("the program failed\n{}", outcome.stderr));
    }
    if outcome.stdout != eval.stdout {
        return Err(format!(
            "expected:\n{}\nactual:\n{}",
            eval.stdout, outcome.stdout
        ));
    }
    Ok(())
}

#[test]
fn every_task_accepts_its_solution_and_rejects_an_empty_program() {
    let evals = evals();
    assert!(evals.len() >= 10, "{} tasks", evals.len());
    all(&evals, |eval| {
        passes(eval, &eval.solution)
            .map_err(|error| format!("skills/zirk/evals/{}: {error}", eval.name))?;
        let empty = [("main.zrk".to_owned(), String::new())];
        match passes(eval, &empty) {
            Ok(()) => Err(format!(
                "skills/zirk/evals/{}: an empty program passes",
                eval.name
            )),
            Err(_) => Ok(()),
        }
    });
}

/// The checks above can fail: a small page with each kind of mistake.
#[test]
fn a_wrong_page_is_reported_with_its_line() {
    let unmarked = "# Title\n\n```zirk\ninmut x = 1;\n```\n";
    assert_eq!(
        read_blocks(unmarked).unwrap_err(),
        "line 3: a zirk block without a marker"
    );
    // A marker inside a block of another language is only text.
    let quoted = "```text\n```zirk\n```\n";
    assert!(read_blocks(quoted).expect("quoted").is_empty());
    let alone = "<!-- zirk:run -->\n```zirk\ninmut x = 1;\n```\n";
    assert_eq!(
        read_blocks(alone).unwrap_err(),
        "line 2: the program has no output block"
    );

    let program = "import { println } from std.io::stdout;\nprintln(1);\n";
    let page = |output: &str| {
        format!(
            "x\n<!-- zirk:run -->\n```zirk\n{program}```\n<!-- zirk:output -->\n```text\n{output}```\n"
        )
    };
    assert_eq!(verify_markdown("page.md", &page("1\n")), Ok(()));
    let error = verify_markdown("page.md", &page("2\n")).unwrap_err();
    assert!(error.starts_with("page.md:3: expected:\n2\n"), "{error}");

    let rejected =
        |code: &str| format!("<!-- zirk:reject {code} -->\n```zirk\ninmut x = 1;\nx = 2;\n```\n");
    assert_eq!(verify_markdown("page.md", &rejected("E0404")), Ok(()));
    let error = verify_markdown("page.md", &rejected("E0401")).unwrap_err();
    assert!(
        error.starts_with("page.md:2: expected {\"E0401\"}, found {\"E0404\"}"),
        "{error}"
    );
}
