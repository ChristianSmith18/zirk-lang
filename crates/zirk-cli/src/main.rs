//! # zirk-cli
//!
//! **Responsibility:** the `zirk` executable. It orchestrates the pipeline
//! stages, invokes the linker and presents diagnostics to the user.
//!
//! **Boundary:** the CLI implements no compilation logic of its own. Each stage
//! lives in its crate; here they are merely coordinated and their result is
//! translated into terminal output and exit codes.
//!
//! # State
//!
//! Phase 1 implements `build` and `run` over a single file. `check` is now
//! available as a frontend-only validation pass. The rest of the subcommands of
//! `ZIRK_COMPILER_SPEC.md` section 9 — `format`, `lint` — arrive in later
//! phases, and each says so when invoked.

use std::io::IsTerminal;
#[cfg(feature = "backend")]
use std::path::PathBuf;
use zirk_cli::{codes, frontend};
use zirk_runtime_core::display::escape_display;

#[cfg(feature = "backend")]
use zirk_cli::driver::{self, Action};

use zirk_cli::VERSION;

/// Directory the artifacts are written to.
const OUTPUT_DIR: &str = "build";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(all(feature = "backend", unix))]
    if args.first().map(String::as_str) == Some(zirk_cli::loaded::SUBCOMMAND) {
        // The program takes over the first thread of this process.
        std::process::exit(zirk_cli::loaded::run(&args[1..]));
    }
    std::process::exit(zirk_cli::on_compiler_stack(|| dispatch(&args)));
}

fn dispatch(args: &[String]) -> i32 {
    if let Some((command, rest)) = args.split_first()
        // `zirk watch` says more about itself.
        && command != "watch"
        && asks_for_help(rest)
        && let Some(help) = help_of(command)
    {
        print!("{help}");
        return 0;
    }
    match args.first().map(String::as_str) {
        Some("check") => check(&args[1..]),
        Some("openapi") => openapi(&args[1..]),
        Some("info") => zirk_cli::query::info(&args[1..]),
        Some("api") => zirk_cli::query::api(&args[1..]),
        Some("format") => format(&args[1..]),
        Some("migrate") => migrate(&args[1..]),
        Some("init") => init(&args[1..]),
        Some("install") if args.len() == 1 => install(false),
        Some("update") if args.len() == 1 => install(true),
        #[cfg(feature = "backend")]
        Some("package") => package(&args[1..]),
        #[cfg(feature = "backend")]
        Some("publish") => publish(&args[1..]),
        #[cfg(feature = "backend")]
        Some("yank") => set_yank_state(&args[1..], true),
        #[cfg(feature = "backend")]
        Some("unyank") => set_yank_state(&args[1..], false),
        #[cfg(not(target_arch = "wasm32"))]
        Some("permissions") => permissions(&args[1..]),
        Some("uninstall") => uninstall(&args[1..]),

        #[cfg(feature = "backend")]
        Some("build") => compile(&args[1..], Action::Build),
        #[cfg(feature = "backend")]
        Some("run") => compile(&args[1..], Action::Run),
        Some("watch")
            if args[1..]
                .iter()
                .any(|argument| ["--help", "-h"].contains(&argument.as_str())) =>
        {
            watch_help();
            0
        }
        Some("watch") => watch(&args[1..]),

        Some("--version" | "-V") => {
            println!("zirk {VERSION}");
            0
        }
        Some("--list-targets") => {
            #[cfg(feature = "backend")]
            {
                list_targets();
                0
            }
            #[cfg(not(feature = "backend"))]
            fail(
                codes::NOT_IMPLEMENTED,
                "`zirk --list-targets` is not available in this build",
                "this build of the compiler was compiled without the backend",
                Some("build with the `backend` feature enabled"),
            )
        }
        Some("--help" | "-h") | None => {
            print!("{}", help_text());
            0
        }

        Some("new") => new_project(&args[1..]),
        Some("lint") => lint(&args[1..]),
        Some("add") => add(&args[1..]),
        Some("remove") => remove(&args[1..]),
        Some("test") => test(&args[1..]),
        Some("bench") => bench(&args[1..]),

        Some("doc") => doc(&args[1..]),

        Some(other) => fail(
            codes::INVALID_USAGE,
            &format!("unknown subcommand: `{other}`"),
            "the subcommand is not part of the language CLI",
            Some("run `zirk --help` to see what is available"),
        ),
    }
}

fn new_project(args: &[String]) -> i32 {
    let [name] = args else {
        return fail(
            codes::INVALID_USAGE,
            "invalid `zirk new` arguments",
            "it takes the name of the project",
            Some("write `zirk new <name>`"),
        );
    };
    match zirk_cli::scaffold::create(std::path::Path::new("."), name) {
        Ok(_) => {
            println!("Created {}", escape_display(name));
            0
        }
        Err(error) => fail(
            codes::INVALID_PROJECT,
            "could not create the project",
            &escape_display(&error),
            None,
        ),
    }
}

const ADD_USAGE: &str = "write `zirk add <package>[@REQ] [--dev] [--version REQ] [--path DIR | --git URL --rev REV | --registry NAME | --vendored PATH]`";

fn add(args: &[String]) -> i32 {
    use zirk_cli::dependencies::{Added, Change, Source};
    let usage = |why: &str| {
        fail(
            codes::INVALID_USAGE,
            "invalid `zirk add` arguments",
            &escape_display(why),
            Some(ADD_USAGE),
        )
    };
    let mut name = None;
    let mut source = None;
    let (mut version, mut revision, mut development) = (None, None, false);
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        if argument == "--dev" {
            development = true;
            continue;
        }
        if !argument.starts_with('-') {
            if name.replace(argument.clone()).is_some() {
                return usage("it adds one package at a time");
            }
            continue;
        }
        let Some(value) = args.next().cloned() else {
            return usage(&format!("`{argument}` needs a value"));
        };
        let repeated = match argument.as_str() {
            "--version" => version.replace(value).is_some(),
            "--rev" => revision.replace(value).is_some(),
            "--registry" => source.replace(Source::Registry(value)).is_some(),
            "--path" => source.replace(Source::Path(value)).is_some(),
            "--git" => source.replace(Source::Git(value)).is_some(),
            "--vendored" => source.replace(Source::Vendored(value)).is_some(),
            _ => return usage(&format!("unknown argument `{argument}`")),
        };
        if repeated {
            return usage(&format!("`{argument}` or another source is already given"));
        }
    }
    let Some(mut name) = name else {
        return usage("it needs the name of a package");
    };
    if let Some((package, requirement)) = name.split_once('@') {
        if version.replace(requirement.to_string()).is_some() {
            return usage("the version is given twice");
        }
        name = package.to_string();
    }
    change(&Change::Add(Added {
        name,
        version,
        revision,
        source: source.unwrap_or_else(|| Source::Registry("default".into())),
        development,
    }))
}

fn remove(args: &[String]) -> i32 {
    use zirk_cli::dependencies::Change;
    let development = args.iter().any(|argument| argument == "--dev");
    let names = args
        .iter()
        .filter(|argument| *argument != "--dev")
        .collect::<Vec<_>>();
    match names[..] {
        [name] if !name.starts_with('-') => change(&Change::Remove {
            name: name.clone(),
            development,
        }),
        _ => fail(
            codes::INVALID_USAGE,
            "invalid `zirk remove` arguments",
            "it takes the name of one package",
            Some("write `zirk remove <package> [--dev]`"),
        ),
    }
}

/// Carries out `zirk add` or `zirk remove` on the project of the current
/// directory and says what it brought.
fn change(change: &zirk_cli::dependencies::Change) -> i32 {
    use zirk_cli::dependencies::Change;
    match zirk_cli::dependencies::apply(std::path::Path::new("."), change) {
        Ok(applied) => {
            let (done, name) = match change {
                Change::Add(added) => ("Added", &added.name),
                Change::Remove { name, .. } => ("Removed", name),
            };
            println!(
                "{done} {}; {} locked dependencies.",
                escape_display(name),
                applied.locked
            );
            for warning in &applied.warnings {
                eprintln!("warning: {warning}");
            }
            if !applied.introduced.is_empty() {
                println!("The dependencies now require new capabilities:");
                for (capability, packages) in &applied.introduced {
                    let packages = packages.iter().cloned().collect::<Vec<_>>().join(", ");
                    println!("  {capability} ({})", escape_display(&packages));
                }
                println!(
                    "Nothing was granted: access is still asked for where it is used. See `zirk permissions diff .`."
                );
            }
            0
        }
        Err(error) => fail(
            codes::INVALID_PROJECT,
            "could not change the dependencies",
            &escape_display(&error),
            Some("`.zkinit` and `zirk.lock` are unchanged"),
        ),
    }
}

fn format(args: &[String]) -> i32 {
    let _json = args.iter().any(|arg| arg == "--json");
    let check = args.iter().any(|arg| arg == "--check");
    let diff = args.iter().any(|arg| arg == "--diff");
    let files: Vec<&String> = args.iter().filter(|arg| !arg.starts_with("--")).collect();
    if files.is_empty() {
        return fail(
            codes::INVALID_USAGE,
            "`zirk format` needs at least one source file or directory",
            "formatting works independently for every target",
            Some("write `zirk format [--check] [--diff] program.zrk src/`"),
        );
    }
    let mut paths = Vec::new();
    for file in files {
        let raw = std::path::Path::new(file);
        let path = if raw.exists() {
            raw.to_path_buf()
        } else {
            frontend::resolve_source_path(file)
        };
        collect_format_targets(&path, &mut paths);
    }
    let mut failed = false;
    let mut drift = false;
    for path in paths {
        match zirk_cli::format::format_path_with_diff(&path, check, diff) {
            Ok(zirk_cli::format::Outcome::Unchanged) => {}
            Ok(zirk_cli::format::Outcome::Changed) if check => {
                eprintln!("{} needs formatting", path.display());
                drift = true;
            }
            Ok(zirk_cli::format::Outcome::Changed) => {}
            Ok(zirk_cli::format::Outcome::Invalid(diagnostic)) | Err(diagnostic) => {
                eprint!("{diagnostic}");
                failed = true;
            }
        }
    }
    i32::from(failed || drift)
}

fn migrate(args: &[String]) -> i32 {
    let apply = args.iter().any(|arg| arg == "--apply");
    let check = args.iter().any(|arg| arg == "--check");
    let paths: Vec<_> = args.iter().filter(|arg| !arg.starts_with("--")).collect();
    if (apply && check)
        || paths.len() > 1
        || args
            .iter()
            .any(|arg| arg.starts_with("--") && arg != "--apply" && arg != "--check")
    {
        return fail(
            codes::INVALID_USAGE,
            "invalid `zirk migrate` arguments",
            "migration accepts one manifest path and either `--check` or `--apply`",
            Some("run `zirk migrate --check [project-or-.zkinit]` before `zirk migrate --apply`"),
        );
    }

    let provided = paths
        .first()
        .map(|value| std::path::Path::new(value.as_str()));
    let manifest = match provided {
        Some(path) if path.is_dir() => path.join(".zkinit"),
        Some(path) => path.to_path_buf(),
        None => std::path::PathBuf::from(".zkinit"),
    };
    match zirk_cli::project::migrate_manifest_file(&manifest, apply) {
        Ok((original, _converted)) if apply => {
            println!("Migrated {}", manifest.display());
            println!("Recoverable original: {}.pre-migrate", manifest.display());
            if legacy_entry_defines_main(&manifest, &original) {
                println!(
                    "Source note: the legacy entry defines `fn main`; migration did not rewrite or invoke it. Review the new top-level entry behavior separately."
                );
            }
            0
        }
        Ok((original, converted)) => {
            print_manifest_diff(&original, &converted);
            println!(
                "Preview only. Run `zirk migrate --apply {}` to write this conversion.",
                manifest.display()
            );
            if legacy_entry_defines_main(&manifest, &original) {
                println!(
                    "Source note: the legacy entry defines `fn main`; migration will not rewrite or invoke it."
                );
            }
            0
        }
        Err(error) => fail(
            codes::INVALID_USAGE,
            "could not migrate `.zkinit`",
            &error.to_string(),
            Some("run `zirk migrate --check` and resolve the reported legacy fields"),
        ),
    }
}

fn print_manifest_diff(original: &str, converted: &str) {
    println!("--- .zkinit (legacy)");
    println!("+++ .zkinit (canonical preview)");
    for line in original.lines() {
        println!("-{line}");
    }
    for line in converted.lines() {
        println!("+{line}");
    }
}

fn legacy_entry_defines_main(manifest_path: &std::path::Path, source: &str) -> bool {
    let Some(parent) = manifest_path.parent() else {
        return false;
    };
    let Ok(manifest) = zirk_cli::project::parse_legacy_manifest(source) else {
        return false;
    };
    if manifest.kind != zirk_cli::project::ProjectKind::Application {
        return false;
    }
    let Ok(entry) = std::fs::read_to_string(parent.join(manifest.entry)) else {
        return false;
    };
    let entry_path = manifest_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("<legacy-entry>");
    let source_file = zirk_diagnostics::SourceFile::new(entry_path.to_string_lossy(), &entry);
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let tokens = zirk_lexer::tokenize(&source_file, &mut sink);
    let program = zirk_parser::parse(&source_file, &tokens, &mut sink);
    program
        .functions
        .iter()
        .any(|function| function.name.name == "main")
}

fn init(args: &[String]) -> i32 {
    if args.iter().any(|argument| argument != "-y") || args.len() > 1 {
        return fail(
            codes::INVALID_USAGE,
            "invalid `zirk init` arguments",
            "the initializer accepts no arguments or `-y`",
            Some("run `zirk init` for prompts or `zirk init -y` for canonical defaults"),
        );
    }
    let mode = if args.first().is_some_and(|argument| argument == "-y") {
        zirk_cli::initializer::InitMode::Yes
    } else {
        if !std::io::stdin().is_terminal() {
            return fail(
                codes::INVALID_USAGE,
                "interactive `zirk init` needs a terminal",
                "stdin is not attached to a terminal, so no answers can be collected",
                Some("run `zirk init -y` to create a manifest with the documented defaults"),
            );
        }
        zirk_cli::initializer::InitMode::Interactive
    };
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => {
            return fail(
                codes::INVALID_USAGE,
                "could not locate the current directory",
                &error.to_string(),
                None,
            );
        }
    };
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    match zirk_cli::initializer::initialize(&root, mode, &mut stdin.lock(), &mut stdout.lock()) {
        Ok(path) => {
            println!("Created {}", path.display());
            0
        }
        Err(error) => fail(
            codes::INVALID_PROJECT,
            "could not initialize the project",
            &error,
            Some("review the answers and run `zirk init` again; no existing manifest was changed"),
        ),
    }
}

fn install(update: bool) -> i32 {
    match zirk_cli::packages::install_current_project(update) {
        Ok(lock) => {
            let action = if update { "Updated" } else { "Installed" };
            println!("{action} {} locked dependencies.", lock.packages.len());
            0
        }
        Err(error) => fail(
            codes::INVALID_PROJECT,
            if update {
                "could not update project dependencies"
            } else {
                "could not install project dependencies"
            },
            &error.to_string(),
            Some("check `.zkinit`, the configured registry, and the requested source revisions"),
        ),
    }
}

#[cfg(feature = "backend")]
fn package(args: &[String]) -> i32 {
    let Some(action) = args.first().map(String::as_str) else {
        return fail(
            codes::INVALID_USAGE,
            "`zirk package` requires `create` or `verify`",
            "package operations need an explicit artifact action",
            Some(
                "run `zirk package create [project] [--output FILE]` or `zirk package verify FILE.zpkg`",
            ),
        );
    };
    match action {
        "create" => {
            let mut project = std::path::PathBuf::from(".");
            let mut output = None;
            let mut positional_seen = false;
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "--output" if index + 1 < args.len() && output.is_none() => {
                        output = Some(std::path::PathBuf::from(&args[index + 1]));
                        index += 2;
                    }
                    value if value.starts_with('-') => {
                        return fail(
                            codes::INVALID_USAGE,
                            "invalid `zirk package create` option",
                            &format!("unsupported option `{value}`"),
                            Some("use `--output FILE` to choose the artifact path"),
                        );
                    }
                    value if !positional_seen => {
                        project = std::path::PathBuf::from(value);
                        positional_seen = true;
                        index += 1;
                    }
                    _ => {
                        return fail(
                            codes::INVALID_USAGE,
                            "invalid `zirk package create` arguments",
                            "create accepts at most one project path",
                            Some("run `zirk package create [project] [--output FILE]`"),
                        );
                    }
                }
            }
            let output = output.unwrap_or_else(|| {
                let manifest = zirk_cli::project::discover(&project)
                    .and_then(|path| zirk_cli::project::read_manifest(&path).ok());
                match manifest {
                    Some(manifest) => std::path::PathBuf::from("build")
                        .join(format!("{}-{}.zpkg", manifest.name, manifest.version)),
                    None => std::path::PathBuf::from("build/package.zpkg"),
                }
            });
            match zirk_cli::zpkg::create_from_project(&project, &output) {
                Ok(artifact) => {
                    println!("{}", output.display());
                    println!(
                        "{} {} {}",
                        artifact.index.package, artifact.index.version, artifact.integrity
                    );
                    0
                }
                Err(error) => fail(
                    codes::INVALID_PROJECT,
                    "could not create `.zpkg` artifact",
                    &error.to_string(),
                    Some("check the package manifest, sources, and output directory"),
                ),
            }
        }
        "verify" if args.len() == 2 => {
            let path = std::path::Path::new(&args[1]);
            match zirk_cli::zpkg::read(path).and_then(|artifact| {
                zirk_cli::zpkg::verify_payload(&artifact)?;
                Ok(artifact)
            }) {
                Ok(artifact) => {
                    println!(
                        "Verified {} {} {}",
                        artifact.index.package, artifact.index.version, artifact.integrity
                    );
                    0
                }
                Err(error) => fail(
                    codes::INVALID_PROJECT,
                    "could not verify `.zpkg` artifact",
                    &error.to_string(),
                    Some(
                        "rebuild the artifact with a compatible compiler if its schema is unsupported",
                    ),
                ),
            }
        }
        "verify" => fail(
            codes::INVALID_USAGE,
            "`zirk package verify` requires one artifact path",
            "verification accepts exactly one `.zpkg` file",
            Some("run `zirk package verify FILE.zpkg`"),
        ),
        _ => fail(
            codes::INVALID_USAGE,
            "unknown `zirk package` action",
            &format!("unsupported action `{action}`"),
            Some("run `zirk package create` or `zirk package verify`"),
        ),
    }
}

#[cfg(feature = "backend")]
fn publish(args: &[String]) -> i32 {
    let mut registry = "default".to_owned();
    let mut registry_seen = false;
    let mut key_id = None;
    let mut signing_key = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--registry" if index + 1 < args.len() && !registry_seen => {
                registry = args[index + 1].clone();
                registry_seen = true;
                index += 2;
            }
            "--key-id" if index + 1 < args.len() && key_id.is_none() => {
                key_id = Some(args[index + 1].clone());
                index += 2;
            }
            "--signing-key" if index + 1 < args.len() && signing_key.is_none() => {
                signing_key = Some(PathBuf::from(&args[index + 1]));
                index += 2;
            }
            option => {
                return fail(
                    codes::INVALID_USAGE,
                    "invalid `zirk publish` arguments",
                    &format!("unsupported, duplicate, or incomplete option `{option}`"),
                    Some("run `zirk publish [--registry NAME] --key-id ID --signing-key FILE`"),
                );
            }
        }
    }
    let Some(key_id) = key_id else {
        return fail(
            codes::INVALID_USAGE,
            "`zirk publish` requires `--key-id`",
            "the trusted signing identity must be selected explicitly",
            Some("run `zirk publish [--registry NAME] --key-id ID --signing-key FILE`"),
        );
    };
    let Some(signing_key) = signing_key else {
        return fail(
            codes::INVALID_USAGE,
            "`zirk publish` requires `--signing-key`",
            "provide a path to an owner-only Ed25519 PKCS#8 credential file",
            Some("private key bytes are never accepted as command-line arguments"),
        );
    };
    match zirk_cli::packages::publish_current_project(&registry, &key_id, &signing_key) {
        Ok(published) => {
            println!("Published {}@{}", published.package, published.version);
            println!("digest: {}", published.artifact_digest);
            println!("registry: {}", published.registry_identity);
            println!("signing key: {}", published.signing_key_id);
            0
        }
        Err(error) => fail(
            codes::INVALID_PROJECT,
            "could not publish package",
            &error.to_string(),
            Some(
                "check the package, signing credential, registry endpoint, and trust configuration",
            ),
        ),
    }
}

#[cfg(feature = "backend")]
fn set_yank_state(args: &[String], yanked: bool) -> i32 {
    let action = if yanked { "yank" } else { "unyank" };
    let mut registry = "default".to_owned();
    let mut registry_seen = false;
    let mut package_version = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--registry" if index + 1 < args.len() && !registry_seen => {
                registry = args[index + 1].clone();
                registry_seen = true;
                index += 2;
            }
            value if !value.starts_with('-') && package_version.is_none() => {
                package_version = Some(value.to_owned());
                index += 1;
            }
            option => {
                return fail(
                    codes::INVALID_USAGE,
                    &format!("invalid `zirk {action}` arguments"),
                    &format!("unsupported, duplicate, or incomplete option `{option}`"),
                    Some(&format!(
                        "run `zirk {action} [--registry NAME] PACKAGE@VERSION`"
                    )),
                );
            }
        }
    }
    let Some(package_version) = package_version else {
        return fail(
            codes::INVALID_USAGE,
            &format!("`zirk {action}` requires PACKAGE@VERSION"),
            "the immutable package release must be identified explicitly",
            Some(&format!(
                "run `zirk {action} [--registry NAME] PACKAGE@VERSION`"
            )),
        );
    };
    let Some((package, version)) = package_version.rsplit_once('@') else {
        return fail(
            codes::INVALID_USAGE,
            &format!("`zirk {action}` requires PACKAGE@VERSION"),
            "the release must use the form `package.name@1.2.3`",
            Some(&format!(
                "run `zirk {action} [--registry NAME] PACKAGE@VERSION`"
            )),
        );
    };
    match zirk_cli::packages::set_registry_yanked(&registry, package, version, yanked) {
        Ok(release) => {
            println!(
                "{} {}@{} in registry `{}`",
                if release.yanked { "Yanked" } else { "Unyanked" },
                package,
                version,
                registry
            );
            println!("artifact digest: {}", release.signature.artifact_digest);
            0
        }
        Err(error) => fail(
            codes::INVALID_PROJECT,
            &format!("could not {action} package release"),
            &error.to_string(),
            Some(
                "check the registry trust policy, publisher credential provider, package, and version",
            ),
        ),
    }
}

fn collect_format_targets(path: &std::path::Path, output: &mut Vec<std::path::PathBuf>) {
    if path.is_file() {
        output.push(path.to_path_buf());
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        output.push(path.to_path_buf());
        return;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        if child.is_dir() {
            collect_format_targets(&child, output);
        } else if child
            .extension()
            .is_some_and(|extension| extension == "zrk")
        {
            output.push(child);
        }
    }
}

fn doc(args: &[String]) -> i32 {
    let usage = "write `zirk doc [--all] [--out <directory>] [project]`";
    let mut all = false;
    let mut out = None;
    let mut project = None;
    let mut args_left = args.iter();
    while let Some(arg) = args_left.next() {
        match arg.as_str() {
            "--all" => all = true,
            "--out" => match args_left.next() {
                Some(directory) => out = Some(std::path::PathBuf::from(directory)),
                None => {
                    return fail(
                        codes::INVALID_USAGE,
                        "`--out` needs a directory",
                        "no directory follows it",
                        Some(usage),
                    );
                }
            },
            other if !other.starts_with('-') && project.is_none() => {
                project = Some(std::path::PathBuf::from(other));
            }
            other => {
                return fail(
                    codes::INVALID_USAGE,
                    "unexpected argument",
                    &format!("`zirk doc` does not take `{}`", escape_display(other)),
                    Some(usage),
                );
            }
        }
    }
    let root = project.unwrap_or_else(|| {
        zirk_cli::project::discover(std::path::Path::new("."))
            .and_then(|manifest| manifest.parent().map(std::path::Path::to_path_buf))
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| ".".into())
    });
    let out = out.unwrap_or_else(|| root.join("build").join("doc"));
    let failed = |cause: String| {
        fail(
            codes::UNREADABLE_FILE,
            "could not generate the documentation",
            &escape_display(&cause),
            None,
        )
    };
    let html = match zirk_cli::doc::render(&zirk_cli::doc::Options { root, all }) {
        Ok(html) => html,
        Err(zirk_cli::doc::Failure::Syntax(sink)) => {
            let color = frontend::resolve_color(color_choice(args).as_deref());
            eprint!("{}", frontend::render(&sink, false, color));
            return 1;
        }
        Err(zirk_cli::doc::Failure::Message(cause)) => return failed(cause),
    };
    let page = out.join("index.html");
    // Renamed into place, so a link already at that name is not written
    // through and a page is never left half written.
    let aside = out.join(format!(".index.html.{}", std::process::id()));
    let written = std::fs::create_dir_all(&out)
        .and_then(|()| std::fs::write(&aside, html))
        .and_then(|()| std::fs::rename(&aside, &page));
    if let Err(error) = written {
        return failed(format!("{}: {error}", page.display()));
    }
    println!("Wrote {}", escape_display(&page.display().to_string()));
    0
}

fn lint(args: &[String]) -> i32 {
    let mut json = false;
    let mut fail_on_warning = true;
    let mut targets = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "--fail-on=warning" => fail_on_warning = true,
            "--fail-on=error" => fail_on_warning = false,
            other if other.starts_with("--color=") => {}
            other if other.starts_with('-') => {
                return fail(
                    codes::INVALID_USAGE,
                    "unknown option",
                    &format!("`zirk lint` has no option `{}`", escape_display(other)),
                    Some("write `zirk lint [--json] [--fail-on=warning|error] [path]...`"),
                );
            }
            other => targets.push(std::path::PathBuf::from(other)),
        }
    }
    if targets.is_empty() {
        targets.push(".".into());
    }
    let color = frontend::resolve_color(color_choice(args).as_deref());
    let mut paths = Vec::new();
    for target in &targets {
        if let Err(error) = zirk_cli::lint::sources_of(target, &mut paths) {
            return fail(
                codes::UNREADABLE_FILE,
                "could not list the sources",
                &escape_display(&format!("{}: {error}", target.display())),
                None,
            );
        }
    }
    let mut sources = zirk_diagnostics::SourceMap::new();
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    for path in paths {
        let name = path
            .strip_prefix(".")
            .unwrap_or(&path)
            .display()
            .to_string();
        let name = escape_display(&name).into_owned();
        match std::fs::read_to_string(&path) {
            Ok(text) => zirk_cli::lint::lint(&mut sources, name, &path, text, &mut sink),
            Err(error) => {
                return fail(
                    codes::UNREADABLE_FILE,
                    "could not read a source file",
                    &format!("{name}: {error}"),
                    None,
                );
            }
        }
    }
    if !sink.is_empty() {
        eprint!("{}", frontend::render(&sink, json, color));
    }
    i32::from(sink.has_errors() || (fail_on_warning && sink.has_warnings()))
}

fn check(args: &[String]) -> i32 {
    let json = args.iter().any(|a| a == "--json");
    let types = args.iter().any(|a| a == "--types");
    let color = frontend::resolve_color(color_choice(args).as_deref());
    let files: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();

    if files.len() > 1 {
        return fail(
            codes::NOT_IMPLEMENTED,
            "several source files were given",
            "this version of the compiler checks a single file",
            Some("multi-file projects with `.zkinit` arrive in Phase 6"),
        );
    }

    let path = match files.first() {
        Some(file) => {
            let raw = std::path::Path::new(file);
            if raw.is_dir() || raw.file_name().is_some_and(|name| name == ".zkinit") {
                raw.to_path_buf()
            } else {
                frontend::resolve_source_path(file.as_str())
            }
        }
        // A package has no entry: its root, and what that reaches, is checked.
        None => match frontend::project_manifest("zirk check", std::path::Path::new(".")) {
            Ok((manifest, _)) => manifest,
            Err(diagnostic) => {
                eprint!("{}", diagnostic.render_colored(color));
                return 1;
            }
        },
    };
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let result = if types {
        // `--types` keeps the checked program even on errors: the map
        // reports what the checker managed to resolve.
        frontend::run_frontend_lenient(&path, &mut sink)
    } else {
        frontend::run_frontend(&path, &mut sink)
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

fn openapi(args: &[String]) -> i32 {
    let json = args.iter().any(|arg| arg == "--json");
    let color = frontend::resolve_color(color_choice(args).as_deref());
    let mut input = None;
    let mut output = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" | "--color=auto" | "--color=always" | "--color=never" => index += 1,
            "--output" if index + 1 < args.len() => {
                output = Some(std::path::PathBuf::from(&args[index + 1]));
                index += 2;
            }
            arg if arg.starts_with("--output=") => {
                output = Some(std::path::PathBuf::from(&arg[9..]));
                index += 1;
            }
            arg if arg.starts_with('-') => {
                return fail(
                    codes::INVALID_USAGE,
                    "invalid `zirk openapi` option",
                    &format!("unsupported option `{arg}`"),
                    Some("run `zirk openapi [project-or-source] [--output FILE]`"),
                );
            }
            _ if input.is_none() => {
                input = Some(args[index].clone());
                index += 1;
            }
            _ => {
                return fail(
                    codes::INVALID_USAGE,
                    "too many `zirk openapi` inputs",
                    "the command accepts one project or source path",
                    Some("run `zirk openapi [project-or-source] [--output FILE]`"),
                );
            }
        }
    }
    let path = input.map_or_else(
        || std::path::PathBuf::from("."),
        |input| {
            let raw = std::path::Path::new(&input);
            if raw.is_dir() || raw.file_name().is_some_and(|name| name == ".zkinit") {
                raw.to_path_buf()
            } else {
                frontend::resolve_source_path(&input)
            }
        },
    );
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let Some(result) = frontend::run_frontend(&path, &mut sink) else {
        if !sink.is_empty() {
            eprint!("{}", frontend::render(&sink, json, color));
        }
        return 1;
    };
    if !sink.is_empty() {
        eprint!("{}", frontend::render(&sink, json, color));
    }
    let (title, version) = result.project.as_ref().map_or(
        ("Zirk API", zirk_cli::framework_openapi::DEFAULT_API_VERSION),
        |project| {
            (
                project.manifest.name.as_str(),
                project.manifest.version.as_str(),
            )
        },
    );
    let document = match zirk_cli::framework_openapi::generate_for_program(
        &result.framework_metadata_graph,
        &result.route_parameter_bindings,
        title,
        version,
        &result.program,
        &result.checked,
        &result.sources,
    ) {
        Ok(document) => document,
        Err(error) => {
            let file = zirk_cli::zpkg::find_portable_source(
                &result.sources,
                &error.package,
                &error.source.file,
            );
            let location = file.map(|file| {
                result.sources.location(zirk_diagnostics::Span::in_file(
                    file,
                    error.source.start,
                    error.source.end,
                ))
            });
            let diagnostic = zirk_diagnostics::Diagnostic::error(
                zirk_diagnostics::Code::new("E0497"),
                format!("cannot generate API schema for route `{}`", error.route),
            )
            .with_cause(format!(
                "type `{}` is outside the supported OpenAPI subset",
                error.type_name
            ))
            .with_help("add an explicit generated schema codec for this request or response type");
            let diagnostic =
                location.map_or(diagnostic.clone(), |location| diagnostic.at(location));
            let mut diagnostics = zirk_diagnostics::DiagnosticSink::new();
            diagnostics.emit(diagnostic);
            eprint!("{}", frontend::render(&diagnostics, json, color));
            return 1;
        }
    };
    if let Some(output) = output {
        match std::fs::write(&output, format!("{document}\n")) {
            Ok(()) => println!("{}", output.display()),
            Err(error) => {
                return fail(
                    codes::INVALID_PROJECT,
                    "could not write the OpenAPI document",
                    &error.to_string(),
                    Some("choose a writable output path or omit `--output` to print to stdout"),
                );
            }
        }
    } else {
        println!("{document}");
    }
    0
}

#[cfg(feature = "backend")]
fn compile(args: &[String], action: Action) -> i32 {
    let json = args.iter().any(|a| a == "--json");
    let debug_info = args.iter().any(|a| a == "--debug-info");
    let allow_all = args.iter().any(|a| a == "--allow-all");
    if allow_all && action != Action::Run {
        return fail(
            codes::INVALID_USAGE,
            "`--allow-all` is only for `zirk run`",
            "a program is not built with permissions; they are given when it starts",
            Some("to start a compiled program this way, set `ZIRK_ALLOW_ALL=1`"),
        );
    }
    let optimization = if args.iter().any(|a| a == "--release") {
        driver::CodegenOptimizationLevel::Default
    } else {
        driver::CodegenOptimizationLevel::None
    };
    let color = frontend::resolve_color(color_choice(args).as_deref());
    let mut files = Vec::new();
    let mut explicit_target = None;
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_str();
        if argument == "--target" {
            if explicit_target.is_some() || index + 1 >= args.len() {
                return fail(
                    codes::INVALID_USAGE,
                    "invalid `--target` option",
                    "the option requires one target name and may appear only once",
                    Some("run `zirk --list-targets` to see supported targets"),
                );
            }
            index += 1;
            explicit_target = Some(args[index].clone());
        } else if let Some(target) = argument.strip_prefix("--target=") {
            if explicit_target.replace(target.to_string()).is_some() || target.is_empty() {
                return fail(
                    codes::INVALID_USAGE,
                    "invalid `--target` option",
                    "the option requires one target name and may appear only once",
                    Some("run `zirk --list-targets` to see supported targets"),
                );
            }
        } else if !argument.starts_with("--") {
            files.push(&args[index]);
        }
        index += 1;
    }

    if action == Action::Run && explicit_target.is_some() {
        return fail(
            codes::INVALID_USAGE,
            "`zirk run` does not accept `--target`",
            "run always uses the compiler host target",
            Some("remove `--target` or use `zirk build --target <target>`"),
        );
    }

    let path = match source_path(&files, action == Action::Run, action_name(action), color) {
        Ok(path) => path,
        Err(code) => return code,
    };

    if action == Action::Build {
        let manifest = zirk_cli::project::discover(&path)
            .map(|manifest_path| zirk_cli::project::read_manifest(&manifest_path))
            .transpose();
        let manifest = match manifest {
            Ok(manifest) => manifest,
            Err(error) => {
                return fail(
                    codes::INVALID_PROJECT,
                    "could not read the project manifest",
                    &error.to_string(),
                    Some("repair `.zkinit` or run `zirk migrate --check`"),
                );
            }
        };
        if let Some(manifest) = &manifest
            && manifest.kind == zirk_cli::project::ProjectKind::Package
            && !manifest.build_targets.is_empty()
        {
            return fail(
                codes::INVALID_PROJECT,
                "a package cannot select application build targets",
                "`build_targets` is an application-only manifest field",
                Some("remove `build_targets` from the package `.zkinit`"),
            );
        }
        let host_target = host_target_name();
        let selected = select_build_targets(
            explicit_target.as_deref(),
            manifest
                .as_ref()
                .map(|manifest| manifest.build_targets.as_slice())
                .unwrap_or_default(),
            host_target,
        );
        let selected = match selected {
            Ok(selected) => selected,
            Err(error) => {
                return fail(
                    codes::INVALID_USAGE,
                    "unsupported build target selection",
                    &error,
                    Some("run `zirk --list-targets` to see supported targets"),
                );
            }
        };
        let others = selected
            .iter()
            .filter(|target| target.as_str() != host_target)
            .collect::<Vec<_>>();
        if let Some(target) = others
            .iter()
            .find(|target| !["x86_64-linux", "aarch64-linux"].contains(&target.as_str()))
        {
            return fail(
                codes::NOT_IMPLEMENTED,
                &format!("native linking for `{target}` is not available in this installation"),
                "from another system, programs can be built for `x86_64-linux` and `aarch64-linux`",
                Some("build on that system, with `zirk build`"),
            );
        }
        if debug_info && !others.is_empty() {
            return fail(
                codes::NOT_IMPLEMENTED,
                "`--debug-info` is only for the system of the compiler",
                "a program for another system cannot be debugged here",
                Some("remove `--debug-info` or `--target`"),
            );
        }
        for target in &others {
            let target = zirk_codegen_llvm::target_by_name(target).expect("a selected target");
            let output_dir = PathBuf::from(OUTPUT_DIR).join(target.name);
            let compilation = driver::compile_for_target(&path, &output_dir, optimization, target);
            if !compilation.sink.is_empty() {
                eprint!("{}", frontend::render(&compilation.sink, json, color));
            }
            let Some(executable) = compilation.executable else {
                return 1;
            };
            println!("{}", executable.display());
        }
        if others.len() == selected.len() {
            return 0;
        }
    }

    let output_dir = PathBuf::from(OUTPUT_DIR);
    // A build with debug information leaves more than the program behind.
    let launch = (action == Action::Run && !debug_info)
        .then(|| {
            let optimization = format!("{optimization:?}");
            let format = format!("json={json} color={color:?}");
            zirk_cli::reuse::Launch::new(&path, &[&optimization, &format])
        })
        .flatten();
    if let Some(reused) = launch.as_ref().and_then(zirk_cli::reuse::Launch::reuse) {
        eprint!("{}", reused.diagnostics);
        return start(&path, &reused.executable, allow_all, json, color);
    }
    let compilation = if debug_info {
        driver::compile_with_debug_info(&path, &output_dir, optimization)
    } else {
        driver::compile_with_optimization(&path, &output_dir, optimization)
    };

    let diagnostics = if compilation.sink.is_empty() {
        String::new()
    } else {
        frontend::render(&compilation.sink, json, color)
    };
    eprint!("{diagnostics}");

    let Some(executable) = compilation.executable else {
        return 1;
    };
    if let Some(launch) = launch {
        launch.remember(&compilation.inputs, &executable, diagnostics);
    }

    match action {
        Action::Build => {
            println!("{}", executable.display());
            0
        }
        Action::Run => start(&path, &executable, allow_all, json, color),
    }
}

#[cfg(feature = "backend")]
fn action_name(action: Action) -> &'static str {
    match action {
        Action::Build => "zirk build",
        Action::Run => "zirk run",
    }
}

/// The source or manifest that `files` name for `command`, which `starts` a
/// program or only builds it. The error is the exit code, already explained.
#[cfg(feature = "backend")]
fn source_path(
    files: &[&String],
    starts: bool,
    command: &str,
    color: zirk_diagnostics::Color,
) -> Result<PathBuf, i32> {
    let directory_argument = files.first().is_some_and(|file| {
        let path = std::path::Path::new(file);
        path.is_dir() || path.file_name().is_some_and(|name| name == ".zkinit")
    });
    let pathless = files.is_empty() || (starts && directory_argument);

    if files.len() > 1 {
        return Err(fail(
            codes::NOT_IMPLEMENTED,
            "several source files were given",
            "this version of the compiler processes a single file",
            Some("multi-file projects with `.zkinit` arrive in Phase 6"),
        ));
    }

    let project_start = if let Some(file) = files.first() {
        let path = std::path::Path::new(file);
        if path.is_dir() || path.file_name().is_some_and(|name| name == ".zkinit") {
            path
        } else {
            std::path::Path::new(".")
        }
    } else {
        std::path::Path::new(".")
    };
    Ok(if pathless {
        match frontend::project_manifest(command, project_start) {
            Ok((manifest_path, zirk_cli::project::ProjectKind::Application)) => manifest_path,
            Ok(_) => {
                let verb = if starts { "start" } else { "build" };
                return Err(fail(
                    codes::INVALID_PROJECT,
                    &format!("pathless `{command}` cannot {verb} a package project"),
                    "a package has a reusable root, not an application entry",
                    Some("provide an explicit source file to run within the package context"),
                ));
            }
            Err(diagnostic) => {
                eprint!("{}", diagnostic.render_colored(color));
                return Err(1);
            }
        }
    } else {
        let raw = std::path::Path::new(files[0]);
        if raw.is_dir() || raw.file_name().is_some_and(|name| name == ".zkinit") {
            raw.to_path_buf()
        } else {
            frontend::resolve_source_path(files[0].as_str())
        }
    })
}

/// Builds a program again on every change, and runs the last one that built.
#[cfg(all(feature = "backend", unix))]
fn watch(args: &[String]) -> i32 {
    let color = frontend::resolve_color(color_choice(args).as_deref());
    let mut files = Vec::new();
    for argument in args {
        if !argument.starts_with("--") {
            files.push(argument);
        } else if !["--json", "--restart"].contains(&argument.as_str())
            && !argument.starts_with("--color=")
        {
            return fail(
                codes::INVALID_USAGE,
                &format!(
                    "unknown option for `zirk watch`: `{}`",
                    escape_display(argument)
                ),
                "it takes the project or a source file, `--restart`, `--json` and `--color=<choice>`",
                Some("use `zirk run` for a release build or one with debug information"),
            );
        }
    }
    let path = match source_path(&files, true, "zirk watch", color) {
        Ok(path) => path,
        Err(code) => return code,
    };
    let has = |option: &str| args.iter().any(|argument| argument == option);
    let options = zirk_cli::watch::Options {
        json: has("--json"),
        restart: has("--restart"),
        color,
    };
    zirk_cli::watch::run(&path, std::path::Path::new(OUTPUT_DIR), options)
}

fn watch_help() {
    println!("Usage: zirk watch [file] [--restart] [--json] [--color=<auto|always|never>]");
    println!();
    println!("Runs the project, or the source file, and builds it again on every change.");
    println!("A server receives the change while it runs when only functions that answer");
    println!("requests changed. Otherwise the program starts again, and the reason is shown.");
    println!("A change of `.env`, or of another `*.env` file of the project, starts it again.");
    println!();
    println!("  --restart          start the program again on every change");
    println!("  --json             write diagnostics as JSON");
    println!("  --color=<choice>   when to color diagnostics");
}

/// A program is replaced with Unix signals.
#[cfg(not(all(feature = "backend", unix)))]
fn watch(_args: &[String]) -> i32 {
    fail(
        codes::NOT_IMPLEMENTED,
        "`zirk watch` is not available in this build",
        "it needs the compiler backend and a Unix host",
        None,
    )
}

/// Starts the program built from `path` with the permissions it has now.
#[cfg(feature = "backend")]
fn start(
    path: &std::path::Path,
    executable: &std::path::Path,
    allow_all: bool,
    json: bool,
    color: zirk_diagnostics::Color,
) -> i32 {
    let grant = match zirk_cli::approvals::runtime_token_for_path(path) {
        Ok(grant) => grant,
        Err(error) => {
            eprintln!("ERROR: {error}");
            return 1;
        }
    };
    let runtime_environment = match zirk_cli::approvals::runtime_environment_for_path(path) {
        Ok(environment) => environment,
        Err(error) => {
            eprintln!("ERROR: {error}");
            return 1;
        }
    };
    match driver::run_with_runtime_permissions(
        executable,
        grant.as_deref(),
        allow_all,
        json,
        runtime_environment.as_ref(),
    ) {
        Ok(code) => code,
        Err(diagnostic) => {
            eprint!("{}", diagnostic.render_colored(color));
            1
        }
    }
}

#[cfg(feature = "backend")]
fn select_build_targets(
    explicit: Option<&str>,
    manifest_targets: &[String],
    host: &str,
) -> Result<Vec<String>, String> {
    if let Some(target) = explicit {
        if zirk_codegen_llvm::target_by_name(target).is_none() {
            return Err(format!("`{target}` is not a supported Zirk target"));
        }
        return Ok(vec![target.to_string()]);
    }
    if !manifest_targets.is_empty() {
        return Ok(manifest_targets.to_vec());
    }
    if zirk_codegen_llvm::target_by_name(host).is_none() {
        return Err(format!("host target `{host}` is not supported by Zirk"));
    }
    Ok(vec![host.to_string()])
}

#[cfg(feature = "backend")]
fn host_target_name() -> &'static str {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86", "windows") => "x86-windows",
        ("x86_64", "windows") => "x86_64-windows",
        ("aarch64", "windows") => "aarch64-windows",
        ("x86", "linux") => "x86-linux",
        ("x86_64", "linux") => "x86_64-linux",
        ("arm", "linux") => "armv7-linux",
        ("aarch64", "linux") => "aarch64-linux",
        ("x86_64", "macos") => "x86_64-macos",
        ("aarch64", "macos") => "aarch64-macos",
        _ => "unsupported-host",
    }
}

#[cfg(not(feature = "backend"))]
#[allow(dead_code)]
fn compile(_args: &[String], _action: &str) -> i32 {
    fail(
        codes::NOT_IMPLEMENTED,
        "`zirk build` and `zirk run` are not available in this build",
        "this build of the compiler was compiled without the backend",
        Some("build with the `backend` feature enabled"),
    )
}

/// Reads `--color=<choice>` from the arguments.
fn color_choice(args: &[String]) -> Option<String> {
    args.iter()
        .find_map(|a| a.strip_prefix("--color=").map(|c| c.to_string()))
}

#[cfg(all(feature = "backend", unix))]
fn bench(args: &[String]) -> i32 {
    zirk_cli::bench_command::run(args)
}

#[cfg(not(all(feature = "backend", unix)))]
fn bench(_args: &[String]) -> i32 {
    fail(
        codes::NOT_IMPLEMENTED,
        "`zirk bench` is not available in this build",
        "benchmarks need the compiler backend and a Unix host",
        None,
    )
}

#[cfg(all(feature = "backend", unix))]
fn test(args: &[String]) -> i32 {
    zirk_cli::test_command::run(args)
}

/// The runner isolates tests with Unix process groups and descriptors.
#[cfg(not(all(feature = "backend", unix)))]
fn test(_args: &[String]) -> i32 {
    fail(
        codes::NOT_IMPLEMENTED,
        "`zirk test` is not available in this build",
        "the test runner needs the compiler backend and a Unix host",
        None,
    )
}

/// Emits a diagnostic of the CLI itself and returns the exit code.
fn fail(code: zirk_diagnostics::Code, message: &str, cause: &str, help: Option<&str>) -> i32 {
    let mut diagnostic = zirk_diagnostics::Diagnostic::error(code, message).with_cause(cause);
    if let Some(help) = help {
        diagnostic = diagnostic.with_help(help);
    }
    eprint!(
        "{}",
        diagnostic.render_colored(frontend::resolve_color(None))
    );
    1
}

#[cfg(not(target_arch = "wasm32"))]
fn permissions(args: &[String]) -> i32 {
    use zirk_cli::program_approvals as programs;

    if let [command, program] = args
        && programs::is_program(std::path::Path::new(program))
    {
        let program = std::path::Path::new(program);
        let result = match command.as_str() {
            "approve" => Some(programs::approve(program)),
            "inspect" => Some(programs::inspect(program)),
            "history" => Some(programs::history(program)),
            "revoke" => Some(programs::revoke(program)),
            "export" => Some(programs::export(program)),
            _ => None,
        };
        if let Some(result) = result {
            return match result {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("ERROR: {error}");
                    1
                }
            };
        }
    }
    match args {
        [command, project] if command == "inspect" => {
            match zirk_cli::approvals::inspect(std::path::Path::new(project)) {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("ERROR: {error}");
                    1
                }
            }
        }
        [command, project] if command == "diff" => {
            match zirk_cli::approvals::diff(std::path::Path::new(project)) {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("ERROR: {error}");
                    1
                }
            }
        }
        [command, project] if command == "history" => {
            match zirk_cli::approvals::history(std::path::Path::new(project)) {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("ERROR: {error}");
                    1
                }
            }
        }
        [command, project] if command == "approve" || command == "revoke" => {
            let project = std::path::Path::new(project);
            let result = if command == "approve" {
                zirk_cli::approvals::approve(project)
            } else {
                zirk_cli::approvals::revoke(project)
            };
            match result {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("ERROR: {error}");
                    1
                }
            }
        }
        [command, project, option, name] if command == "revoke" && option == "--only" => {
            match zirk_cli::approvals::revoke_only(std::path::Path::new(project), name) {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("ERROR: {error}");
                    1
                }
            }
        }
        _ => fail(
            codes::INVALID_USAGE,
            "invalid permissions command",
            "requirements and exact consent can be inspected or diffed; approval is requested at protected operations and recorded in history",
            Some(
                "write `zirk permissions inspect|diff|history|revoke <project-directory, .zkinit, or script.zrk>`; `revoke <project> --only <name>` is for the project alone or one of its packages; `approve`, `inspect`, `history`, `revoke` and `export` take a compiled program",
            ),
        ),
    }
}

fn uninstall(args: &[String]) -> i32 {
    if !args.is_empty() {
        return fail(
            codes::INVALID_USAGE,
            "`zirk uninstall` does not accept arguments",
            "uninstallation removes the current user's managed Zirk toolchain",
            Some("run `zirk uninstall` without arguments"),
        );
    }

    #[cfg(not(target_os = "macos"))]
    {
        fail(
            codes::NOT_IMPLEMENTED,
            "`zirk uninstall` is currently available only for macOS user installations",
            "this release manages the macOS `~/.local` installation layout",
            Some("remove this installation using its platform-specific package instructions"),
        )
    }

    #[cfg(target_os = "macos")]
    {
        match uninstall_macos_user_installation() {
            Ok(()) => 0,
            Err(message) => {
                eprintln!("ERROR: {message}");
                1
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn uninstall_macos_user_installation() -> Result<(), String> {
    use std::fs;
    use std::path::{Path, PathBuf};

    fn is_zirk_version(path: &Path) -> bool {
        let manifest = path.join("manifest.json");
        let Ok(contents) = fs::read_to_string(manifest) else {
            return false;
        };
        contents.contains("\"name\": \"Zirk\"")
            && contents.contains("\"compiler\": \"bin/zirk\"")
            && path.join("bin/zirk").is_file()
    }

    let home =
        std::env::var_os("HOME").ok_or("HOME is not set; cannot locate the user installation")?;
    let home = PathBuf::from(home);
    let data_root = home.join(".local/share/zirk");
    let versions_root = data_root.join("versions");
    let current_link = data_root.join("current");
    let command_link = home.join(".local/bin/zirk");
    let expected_command_target = Path::new("../share/zirk/current/bin/zirk");

    println!("[1/3] Checking the active per-user Zirk installation...");
    let executable = std::env::current_exe()
        .map_err(|error| format!("could not locate the running compiler: {error}"))?
        .canonicalize()
        .map_err(|error| format!("could not resolve the running compiler path: {error}"))?;
    let versions_root_canonical = versions_root.canonicalize().map_err(|_| {
        "no managed Zirk installation was found under ~/.local/share/zirk/versions".to_string()
    })?;
    if !executable.starts_with(&versions_root_canonical) {
        return Err(
            "this compiler is not running from the managed ~/.local Zirk installation".into(),
        );
    }

    let current_target = current_link
        .canonicalize()
        .map_err(|_| "the active Zirk version link is missing or invalid".to_string())?;
    if !current_target.starts_with(&versions_root_canonical) || !is_zirk_version(&current_target) {
        return Err("the active version link does not point to a managed Zirk installation".into());
    }
    if !fs::read_link(&command_link)
        .map(|target| target == expected_command_target)
        .unwrap_or(false)
    {
        return Err("~/.local/bin/zirk is not the managed Zirk command link; refusing to remove an unrelated command".into());
    }

    let versions = fs::read_dir(&versions_root)
        .map_err(|error| format!("could not list installed Zirk versions: {error}"))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && is_zirk_version(path))
        .collect::<Vec<_>>();
    if versions.is_empty() {
        return Err("no managed Zirk version directories were found; nothing was removed".into());
    }

    println!("      Found {} managed version(s).", versions.len());
    println!("[2/3] Removing the active command and version links...");
    fs::remove_file(&command_link)
        .map_err(|error| format!("could not remove ~/.local/bin/zirk: {error}"))?;
    println!("      Removed ~/.local/bin/zirk");
    fs::remove_file(&current_link)
        .map_err(|error| format!("could not remove ~/.local/share/zirk/current: {error}"))?;
    println!("      Removed ~/.local/share/zirk/current");

    println!("[3/3] Removing managed compiler and runtime versions...");
    for version in versions {
        fs::remove_dir_all(&version)
            .map_err(|error| format!("could not remove {}: {error}", version.display()))?;
        println!("      Removed {}", version.display());
    }
    if fs::read_dir(&versions_root)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false)
    {
        fs::remove_dir(&versions_root)
            .map_err(|error| format!("could not remove the empty versions directory: {error}"))?;
    }
    let security_root = data_root.join("security");
    if let Ok(metadata) = fs::symlink_metadata(&security_root) {
        if metadata.file_type().is_dir() {
            fs::remove_dir_all(&security_root).map_err(|error| {
                format!("could not remove the Zirk permission approvals: {error}")
            })?;
        } else {
            fs::remove_file(&security_root).map_err(|error| {
                format!("could not remove the Zirk permission approval link: {error}")
            })?;
        }
        println!("      Removed ~/.local/share/zirk/security (approval key and grants)");
    }

    println!("Zirk has been uninstalled from this user's ~/.local directory.");
    println!("Release files in the Zirk repository were left untouched.");
    Ok(())
}

/// Whether a subcommand is asked for its own help.
fn asks_for_help(args: &[String]) -> bool {
    args.iter()
        .take_while(|argument| *argument != "--")
        .any(|argument| matches!(argument.as_str(), "--help" | "-h"))
}

/// The lines of the help about `command`, or `None` when it is not one.
fn help_of(command: &str) -> Option<String> {
    let text = help_text();
    let mut lines = Vec::new();
    let mut inside = false;
    for line in text.lines().skip_while(|line| *line != "Subcommands:") {
        if line.is_empty() {
            break;
        }
        if !line.starts_with("      ") {
            inside = line.split_whitespace().next() == Some(command);
        }
        if inside {
            lines.push(line);
        }
    }
    (!lines.is_empty()).then(|| format!("Usage: zirk {command}\n\n{}\n", lines.join("\n")))
}

fn help_text() -> String {
    use std::fmt::Write;
    let mut text = String::new();
    macro_rules! line {
        ($($part:tt)*) => { let _ = writeln!(text, $($part)*); };
    }
    line!("zirk {VERSION}");
    line!();
    line!("Usage: zirk <subcommand> [file]");
    line!();
    line!("Subcommands:");
    line!("  check [file]       validate the frontend only (the project without a file)");
    line!("  info FILE:LINE:COLUMN [--references]  describe the symbol at a source position");
    line!(
        "  info FILE --routes  tell which HTTP routes may run on several threads, and why the others may not"
    );
    line!("  api <target> [name]  list the public API of a file, project, or std package");
    line!("  lint [path]...     report likely mistakes (--json, --fail-on=error)");
    line!("  doc [project]      write the API page to build/doc (--all, --out)");
    line!("  openapi [project-or-source] [--output FILE]  emit checked route API metadata");
    line!("  format [--check] [--diff] <target>...  canonicalize Zirk source files");
    line!(
        "  migrate --check|--apply [project-or-.zkinit]  preview or apply legacy manifest migration"
    );
    line!("  init [-y]          create a canonical `.zkinit` manifest");
    line!("  install            resolve dependencies and write `zirk.lock`");
    line!("  update             refresh locked dependency selections");
    #[cfg(feature = "backend")]
    {
        line!("  package create [project] [--output FILE]  create a portable `.zpkg`");
        line!("  package verify <FILE.zpkg>  verify artifact integrity and schemas");
        line!(
            "  publish [--registry NAME] --key-id ID --signing-key FILE  publish a signed package"
        );
        line!("  yank [--registry NAME] PACKAGE@VERSION  exclude a release from new resolution");
        line!("  unyank [--registry NAME] PACKAGE@VERSION  restore a release to new resolution");
    }
    #[cfg(not(target_arch = "wasm32"))]
    line!(
        "  permissions inspect|diff|history|revoke <project>  review requirements and saved consent"
    );
    #[cfg(not(target_arch = "wasm32"))]
    line!(
        "  permissions approve|inspect|history|revoke|export <program>  the same for a compiled program"
    );
    line!("  uninstall          remove the managed per-user Zirk installation");
    #[cfg(feature = "backend")]
    {
        line!("  build [file]       compile to a native executable (the project without a file)");
        line!("      --debug-info   include source-level DWARF for native debugging");
        line!("      --target NAME  select one supported build target");
        line!("      --release      optimize the generated code");
        line!("  run [file]         compile and run");
        line!("      --release      optimize the generated code");
        line!("      --allow-all    allow everything in this run, without questions");
        line!("  watch [file]       run, and apply every change");
    }
    line!("  new <name>         create an application with a test");
    line!("  add <package>      add a dependency and lock it (--dev)");
    line!("      --version REQ  accept these versions, as `<package>@REQ` does");
    line!("      --registry NAME, --path DIR, --vendored PATH  take it from there");
    line!("      --git URL --rev REV  take it from a Git revision");
    line!("  remove <package>   remove a dependency and lock the rest (--dev)");
    #[cfg(all(feature = "backend", unix))]
    line!("  test               run the project's `.spec.zrk` and `test/*.e2e.zrk` files");
    #[cfg(all(feature = "backend", unix))]
    line!("  bench              measure the project's `.bench.zrk` files, optimized");
    line!();
    line!("Options:");
    line!("      --json         emit diagnostics in structured form");
    line!("      --color=<when> always, never or auto (default: auto)");
    line!("  -V, --version      show the version");
    line!("      --list-targets list the supported targets");
    line!("  -h, --help         show this help");
    line!();
    line!("The `.zrk` extension is optional: `main` and `main.zrk` are equivalent.");
    line!();
    line!("Artifacts are written to `{OUTPUT_DIR}/`.");
    text
}

#[cfg(feature = "backend")]
fn list_targets() {
    println!("host: {}", zirk_codegen_llvm::host_triple());
    println!();
    for target in zirk_codegen_llvm::TARGETS {
        println!("  {:<16} {}", target.name, target.triple);
    }
}

#[cfg(test)]
mod tests {
    use super::dispatch;

    #[cfg(feature = "backend")]
    #[test]
    fn build_target_selection_obeys_cli_manifest_host_precedence() {
        let manifest = vec!["x86_64-macos".to_string(), "aarch64-macos".to_string()];
        assert_eq!(
            super::select_build_targets(None, &manifest, "aarch64-macos").unwrap(),
            manifest
        );
        assert_eq!(
            super::select_build_targets(Some("aarch64-macos"), &manifest, "x86_64-macos").unwrap(),
            ["aarch64-macos"]
        );
        assert_eq!(
            super::select_build_targets(None, &[], "x86_64-macos").unwrap(),
            ["x86_64-macos"]
        );
    }

    #[test]
    fn migrate_check_and_apply_have_explicit_write_boundary() {
        let root = std::env::temp_dir().join(format!("zirk-cli-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let manifest = root.join(".zkinit");
        let legacy = "project \"cli.migrate\"\nkind application\n";
        std::fs::write(&manifest, legacy).unwrap();
        let path = manifest.to_string_lossy().to_string();

        assert_eq!(
            dispatch(&["migrate".into(), "--check".into(), path.clone()]),
            0
        );
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), legacy);
        assert_eq!(dispatch(&["migrate".into(), "--apply".into(), path]), 0);
        let converted = std::fs::read_to_string(&manifest).unwrap();
        assert!(converted.contains("type: application"));
        assert_eq!(
            std::fs::read_to_string(root.join(".zkinit.pre-migrate")).unwrap(),
            legacy
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
